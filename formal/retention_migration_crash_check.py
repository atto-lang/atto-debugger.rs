"""Exact v1 and ledger SQL: abrupt migration exit on disposable databases."""
import hashlib
import itertools
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1] / 'src'
V1 = (ROOT / 'schema.sql').read_bytes()
V2 = (ROOT / 'retention_ledger.sql').read_bytes()

def require(ok, message):
    if not ok:
        raise RuntimeError(message)

def blob(data):
    return hashlib.sha1(b'blob ' + str(len(data)).encode() + b'\0' + data).hexdigest()

def u(n):
    return n.to_bytes(8, 'big')

def connect(path):
    c = sqlite3.connect(path, isolation_level=None)
    c.execute('PRAGMA foreign_keys=ON')
    c.execute('PRAGMA synchronous=FULL')
    return c

def schema(c):
    return list(c.execute('SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name'))

def old_rows(c):
    return tuple(tuple(c.execute('SELECT * FROM ' + t + ' ORDER BY 1,2,3'))
                 for t in ('builds','streams','events'))

def statements():
    pending = ''
    for line in V2.decode().splitlines(keepends=True):
        pending += line
        if sqlite3.complete_statement(pending):
            yield pending
            pending = ''
    require(not pending.strip(), 'incomplete SQL')

def migrate(path, stop):
    c = connect(path)
    c.execute('BEGIN IMMEDIATE')
    for i, stmt in enumerate(statements(), 1):
        c.execute(stmt)
        if i == stop:
            os._exit(73)
    c.execute('COMMIT')
    if stop == 7:
        os._exit(73)
    raise RuntimeError('missing interruption')

def fixture(path, mode):
    c = connect(path)
    require(c.execute('PRAGMA journal_mode='+mode).fetchone()[0].upper()==mode, 'journal')
    c.executescript(V1.decode())
    c.execute("INSERT INTO builds VALUES ('b','a','s','p')")
    for boot, high, events in [('a',2**64-1,[0,2,2**64-1]),('empty',17,[])]:
        c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i',boot,'b',u(high)))
        for n in events:
            c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i',boot,u(n),'x',u(0),'spawn',None))
    before = (schema(c),old_rows(c))
    c.close()
    return before

def main():
    require(blob(V1)=='186432decf17d4198ac01e8ad2c9224d23e9e144','v1 bytes')
    require(blob(V2)=='03345da3ab2bfe58c70da0a4e71a103c6b2c007b','v2 bytes')
    require(len(list(statements()))==6,'statement count')
    ref = connect(':memory:')
    ref.executescript(V1.decode())
    ref.executescript(V2.decode())
    expected_v2 = schema(ref)
    ref.close()
    checks=0
    for mode, stop in itertools.product(('DELETE','WAL'), range(1,8)):
        with tempfile.TemporaryDirectory() as td:
            path=pathlib.Path(td)/'store.db'
            old_schema, old_data = fixture(path,mode)
            p=subprocess.run([sys.executable,*(['-O'] if not __debug__ else []),__file__,'child',str(path),str(stop)],timeout=10,check=False)
            require(p.returncode==73,'child exit')
            c=connect(path)
            require(old_rows(c)==old_data,'old data changed')
            require(c.execute('PRAGMA integrity_check').fetchone()==('ok',),'integrity')
            require(not list(c.execute('PRAGMA foreign_key_check')),'foreign keys')
            if stop<7:
                require(c.execute('PRAGMA user_version').fetchone()==(1,),'v1 version')
                require(schema(c)==old_schema,'v1 schema')
            else:
                require(c.execute('PRAGMA user_version').fetchone()==(2,),'v2 version')
                require(schema(c)==expected_v2,'v2 schema')
                require(list(c.execute('SELECT * FROM retention_ledger ORDER BY 1,2'))==[('i','a',3,0,0),('i','empty',0,0,0)],'baseline')
            c.close()
            checks+=1
    require(checks==14,'coverage')
    print(f'SQLite {sqlite3.sqlite_version}: {checks} migration abrupt-exit cases passed')

if __name__=='__main__':
    if len(sys.argv)==4 and sys.argv[1]=='child':
        migrate(sys.argv[2],int(sys.argv[3]))
    else:
        main()
