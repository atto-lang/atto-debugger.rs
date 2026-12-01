"""SQLite writer reservation reference: direct DB exercise, not Rust execution."""
import sqlite3, tempfile, pathlib, hashlib

def check(ok):
    if not ok: raise RuntimeError('check failed')

schema=(pathlib.Path(__file__).resolve().parents[1]/'src/schema.sql').read_bytes()
blob=hashlib.sha1(b'blob '+str(len(schema)).encode()+b'\0'+schema).hexdigest()
checks=0
for mode in ['delete','wal']:
    for cap in range(1,9):
        with tempfile.TemporaryDirectory() as d:
            path=pathlib.Path(d)/'db.sqlite'
            a=sqlite3.connect(path,timeout=0)
            check(a.execute('PRAGMA journal_mode='+mode).fetchone()[0]==mode)
            a.execute('PRAGMA foreign_keys=ON')
            a.executescript(schema.decode())
            a.execute('INSERT INTO builds VALUES (?,?,?,?)',('a','b','c','d'))
            a.execute('INSERT INTO streams VALUES (?,?,?,?)',('i','b','a',bytes(8)))
            a.commit()
            b=sqlite3.connect(path,timeout=0)
            b.execute('PRAGMA foreign_keys=ON')
            def count(c):
                return c.execute('SELECT count(*) FROM (SELECT 1 FROM events LIMIT ?)',(cap+1,)).fetchone()[0]
            for n in range(cap):
                a.execute('BEGIN IMMEDIATE')
                check(count(a)==n)
                try:
                    b.execute('BEGIN IMMEDIATE')
                except sqlite3.OperationalError as e:
                    check('locked' in str(e))
                else:
                    raise RuntimeError('second writer entered')
                a.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i','b',n.to_bytes(8,'big'),'a',bytes(8),'spawn',None))
                a.commit()
                b.execute('BEGIN IMMEDIATE')
                check(count(b)==n+1)
                b.rollback()
                checks+=1
            a.execute('BEGIN IMMEDIATE')
            check(count(a)==cap)
            a.rollback()
            check(count(b)==cap)
            check(b.execute('PRAGMA integrity_check').fetchone()[0]=='ok')
            a.close()
            b.close()
check(checks==72)
print('sqlite',sqlite3.sqlite_version,'schema',blob,'writer exclusion and fresh count rounds',checks,'modes',2,'caps',8)
