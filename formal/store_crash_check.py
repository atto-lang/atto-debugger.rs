"""SQL-layer abrupt process termination test; not Rust adapter execution."""
import hashlib
import os
import pathlib
import sqlite3
import subprocess
import sys
import tempfile

SCHEMA = pathlib.Path(__file__).resolve().parents[1] / 'src/schema.sql'

def check(condition, message):
    if not condition:
        raise RuntimeError(message)

def u(n):
    return n.to_bytes(8, 'big')

def connect(path):
    c = sqlite3.connect(path, isolation_level=None)
    c.execute('PRAGMA foreign_keys=ON')
    c.execute('PRAGMA synchronous=FULL')
    return c

def child(path, stage):
    c = connect(path)
    c.execute('BEGIN IMMEDIATE')
    c.execute('INSERT INTO builds VALUES (?,?,?,?)', ('new','a','m','p'))
    if stage == 0:
        os._exit(73)
    c.execute('INSERT INTO streams VALUES (?,?,?,?)', ('i','new','new',u(0)))
    if stage == 1:
        os._exit(73)
    c.execute('UPDATE streams SET last_sequence=? WHERE instance=? AND boot=?', (u(1),'i','old'))
    if stage == 2:
        os._exit(73)
    c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)', ('i','old',u(1),'a',u(0),'spawn',None))
    if stage == 3:
        os._exit(73)
    c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)', ('i','new',u(0),'a',u(0),'spawn',None))
    if stage == 4:
        os._exit(73)
    c.execute('COMMIT')
    os._exit(73)

def snapshot(c):
    return tuple(c.execute('SELECT * FROM '+table+' ORDER BY 1,2,3').fetchall() for table in ('builds','streams','events'))

def run():
    schema = SCHEMA.read_bytes()
    blob = hashlib.sha1(b'blob '+str(len(schema)).encode()+b'\0'+schema).hexdigest()
    cases = 0
    for journal in ('DELETE','WAL'):
        for stage in range(6):
            with tempfile.TemporaryDirectory() as tmp:
                path = pathlib.Path(tmp)/'store.sqlite'
                c = connect(path)
                check(c.execute('PRAGMA journal_mode='+journal).fetchone()[0].upper()==journal,'journal mode')
                c.executescript(schema.decode())
                c.execute('BEGIN IMMEDIATE')
                c.execute('INSERT INTO builds VALUES (?,?,?,?)', ('old','a','m','p'))
                c.execute('INSERT INTO streams VALUES (?,?,?,?)', ('i','old','old',u(0)))
                c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)', ('i','old',u(0),'a',u(0),'spawn',None))
                c.execute('COMMIT')
                before = snapshot(c)
                c.close()
                result = subprocess.run([sys.executable, __file__, 'child', str(path), str(stage)], timeout=10)
                check(result.returncode==73, 'child did not reach selected stage')
                c = connect(path)
                actual = snapshot(c)
                if stage < 5:
                    check(actual==before, 'partial transaction survived')
                else:
                    check(len(actual[0])==2 and len(actual[1])==2 and len(actual[2])==3, 'committed rows missing')
                    check(c.execute('SELECT last_sequence FROM streams WHERE instance=? AND boot=?', ('i','old')).fetchone()[0]==u(1), 'committed watermark missing')
                    check(c.execute('SELECT last_sequence FROM streams WHERE instance=? AND boot=?', ('i','new')).fetchone()[0]==u(0), 'new stream watermark missing')
                check(c.execute('PRAGMA integrity_check').fetchone()[0]=='ok','integrity')
                check(not c.execute('PRAGMA foreign_key_check').fetchall(),'foreign keys')
                c.close()
                cases += 1
    print(f'sqlite={sqlite3.sqlite_version} schema_blob={blob} crash_cases={cases}')

if __name__ == '__main__':
    if len(sys.argv)>1 and sys.argv[1]=='child':
        child(sys.argv[2],int(sys.argv[3]))
    else:
        run()
