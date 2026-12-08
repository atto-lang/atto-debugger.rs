"""Disposable SQLite crash/reopen test of exact v1 + v2 schema; no Rust execution."""
import hashlib
import itertools
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1] / 'src'
SCHEMA = (ROOT / 'schema.sql').read_bytes()
LEDGER = (ROOT / 'retention_ledger.sql').read_bytes()

def require(ok, message):
    if not ok:
        raise RuntimeError(message)

def blob(b):
    return hashlib.sha1(b'blob ' + str(len(b)).encode() + b'\0' + b).hexdigest()

def u(n):
    return n.to_bytes(8, 'big')

def connect(path):
    c = sqlite3.connect(path, isolation_level=None)
    c.execute('PRAGMA foreign_keys=ON')
    c.execute('PRAGMA synchronous=FULL')
    return c

def state(c):
    return tuple(tuple(c.execute('SELECT * FROM ' + table + ' ORDER BY 1,2,3'))
                 for table in ('builds','streams','events','retention_ledger'))

def check(c):
    require(c.execute('PRAGMA user_version').fetchone() == (2,), 'version')
    require(c.execute('PRAGMA integrity_check').fetchone() == ('ok',), 'integrity')
    require(not list(c.execute('PRAGMA foreign_key_check')), 'foreign keys')
    require(c.execute('SELECT count(*) FROM streams').fetchone() == c.execute('SELECT count(*) FROM retention_ledger').fetchone(), 'ledger coverage')
    for instance, boot, b, a, d in c.execute('SELECT * FROM retention_ledger'):
        r = c.execute('SELECT count(*) FROM events WHERE instance=? AND boot=?',(instance,boot)).fetchone()[0]
        require(b+a == r+d, 'conservation')
    require(not c.execute('SELECT 1 FROM events e JOIN streams s USING(instance,boot) WHERE e.sequence>s.last_sequence LIMIT 1').fetchone(), 'watermark')

def fixture(path, mode):
    c = connect(path)
    require(c.execute('PRAGMA journal_mode='+mode).fetchone()[0].upper() == mode, 'journal')
    c.executescript(SCHEMA.decode())
    c.execute("INSERT INTO builds VALUES ('b','a','s','p')")
    c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i','a','b',u(2)))
    for n in (0,2):
        c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i','a',u(n),'x',u(0),'spawn',None))
    c.executescript('BEGIN IMMEDIATE;\n'+LEDGER.decode()+'\nCOMMIT;')
    check(c)
    before = state(c)
    c.close()
    return before

def mutate(c, stage, stop):
    c.execute('BEGIN IMMEDIATE')
    c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i','new','b',u(0)))
    stop(1,stage)
    c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i','new',u(0),'x',u(0),'spawn',None))
    stop(2,stage)
    c.execute('UPDATE streams SET last_sequence=? WHERE instance=? AND boot=?',(u(2**64-1),'i','a'))
    stop(3,stage)
    c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i','a',u(2**64-1),'x',u(0),'spawn',None))
    stop(4,stage)
    rows = c.execute('DELETE FROM events WHERE instance=? AND boot=? AND sequence<=? RETURNING sequence',('i','a',u(2))).fetchall()
    require(sorted(r[0] for r in rows) == [u(0),u(2)], 'delete set')
    stop(5,stage)
    c.execute('COMMIT')
    stop(6,stage)

def die(n, stage):
    if n == stage:
        os._exit(73)

def main():
    require(blob(SCHEMA)=='186432decf17d4198ac01e8ad2c9224d23e9e144','schema bytes')
    require(blob(LEDGER)=='03345da3ab2bfe58c70da0a4e71a103c6b2c007b','ledger bytes')
    count=0
    for mode, stage in itertools.product(('DELETE','WAL'),range(1,7)):
        with tempfile.TemporaryDirectory() as tmp:
            path=pathlib.Path(tmp)/'store.db'
            before=fixture(path,mode)
            p=subprocess.run([sys.executable,*(['-O'] if not __debug__ else []),__file__,'child',str(path),str(stage)],timeout=10,check=False)
            require(p.returncode==73,'expected abrupt exit')
            c=connect(path)
            check(c)
            if stage<6:
                require(state(c)==before,'precommit state changed')
            else:
                require(list(c.execute('SELECT * FROM retention_ledger ORDER BY 1,2'))==[('i','a',2,1,2),('i','new',0,1,0)],'committed ledger')
                require(list(c.execute('SELECT boot,sequence FROM events ORDER BY 1,2'))==[('a',u(2**64-1)),('new',u(0))],'committed rows')
                require(list(c.execute('SELECT boot,last_sequence FROM streams ORDER BY 1'))==[('a',u(2**64-1)),('new',u(0))],'committed watermarks')
            c.close()
            count+=1
    require(count==12,'case count')
    print(f'SQLite {sqlite3.sqlite_version}: {count} abrupt-exit recovery cases passed')

if __name__=='__main__':
    if len(sys.argv)==4 and sys.argv[1]=='child':
        mutate(connect(sys.argv[2]),int(sys.argv[3]),die)
        raise RuntimeError('missing exit')
    main()
