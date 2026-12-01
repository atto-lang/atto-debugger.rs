"""Synthetic exact-v1-schema migration reference, not an application migration API."""
import hashlib
import pathlib
import sqlite3
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[1]
SCHEMA = (ROOT / 'src/schema.sql').read_bytes()
MAX = 2**63 - 1
LEDGER = '''CREATE TABLE retention_ledger (
 instance TEXT NOT NULL, boot TEXT NOT NULL,
 baseline INTEGER NOT NULL CHECK(baseline>=0),
 added INTEGER NOT NULL CHECK(added>=0),
 removed INTEGER NOT NULL CHECK(removed>=0),
 CHECK(baseline<=9223372036854775807-added),
 CHECK(removed<=baseline+added),
 PRIMARY KEY(instance,boot), FOREIGN KEY(instance,boot) REFERENCES streams(instance,boot)
) STRICT, WITHOUT ROWID'''
BASELINE = '''INSERT INTO retention_ledger SELECT s.instance,s.boot,
 (SELECT count(*) FROM events e WHERE e.instance=s.instance AND e.boot=s.boot),0,0
 FROM streams s'''

def require(ok, msg):
    if not ok:
        raise RuntimeError(msg)

def u(n):
    return n.to_bytes(8, 'big')

def open_db(path):
    c = sqlite3.connect(path, isolation_level=None)
    c.execute('PRAGMA foreign_keys=ON')
    return c

def descriptors(c):
    return list(c.execute('SELECT type,name,tbl_name,sql FROM sqlite_schema ORDER BY type,name'))

def original(c):
    return tuple(tuple(c.execute(f'SELECT * FROM {t} ORDER BY 1,2,3')) for t in ('builds','streams','events'))

def version(c):
    return c.execute('PRAGMA user_version').fetchone()[0]

def fixture(c):
    c.executescript(SCHEMA.decode())
    c.execute('BEGIN IMMEDIATE')
    c.execute("INSERT INTO builds VALUES ('a','b','c','d')")
    for instance, boot, seqs in [('i','b',[0,2,2**64-1]),('i','empty',[]),('j','b',[2**63])]:
        high = max(seqs, default=17)
        c.execute('INSERT INTO streams VALUES (?,?,?,?)',(instance,boot,'a',u(high)))
        c.executemany('INSERT INTO events VALUES (?,?,?,?,?,?,?)',[(instance,boot,u(n),'a',u(0),'spawn',None) for n in seqs])
    c.execute('COMMIT')

def migrate(c, expected_schema, interrupt=None):
    c.execute('BEGIN IMMEDIATE')
    try:
        require(version(c)==1,'version')
        require(descriptors(c)==expected_schema,'schema')
        c.execute(LEDGER)
        if interrupt==1: raise RuntimeError('interrupt')
        c.execute(BASELINE)
        if interrupt==2: raise RuntimeError('interrupt')
        c.execute('PRAGMA user_version=2')
        if interrupt==3: raise RuntimeError('interrupt')
        require(not list(c.execute('PRAGMA foreign_key_check')),'foreign keys')
        c.execute('COMMIT')
    except Exception:
        c.execute('ROLLBACK')
        raise

def check_ledger(c):
    require(version(c)==2,'v2 version')
    rows=list(c.execute('SELECT instance,boot,baseline,added,removed FROM retention_ledger ORDER BY 1,2'))
    require(len(rows)==c.execute('SELECT count(*) FROM streams').fetchone()[0],'one ledger per stream')
    for instance,boot,b,i,d in rows:
        r=c.execute('SELECT count(*) FROM events WHERE instance=? AND boot=?',(instance,boot)).fetchone()[0]
        require(0<=b+i<=MAX and b+i==r+d,'conservation')
    require(c.execute('PRAGMA integrity_check').fetchone()==('ok',),'integrity')
    require(not list(c.execute('PRAGMA foreign_key_check')),'foreign keys')

def expected_failure(fn, message):
    try: fn()
    except RuntimeError as e: require(str(e)==message,'wrong error '+str(e))
    else: raise RuntimeError('unexpected success')

def main():
    blob=hashlib.sha1(b'blob '+str(len(SCHEMA)).encode()+b'\0'+SCHEMA).hexdigest()
    require(blob=='186432decf17d4198ac01e8ad2c9224d23e9e144','v1 schema blob changed')
    ref=open_db(':memory:');ref.executescript(SCHEMA.decode());expected=descriptors(ref);ref.close()
    checks=0
    for journal in ('DELETE','WAL'):
        for interrupt in (1,2,3,None):
            with tempfile.TemporaryDirectory() as td:
                path=pathlib.Path(td)/'store.db';c=open_db(path)
                require(c.execute('PRAGMA journal_mode='+journal).fetchone()[0].upper()==journal,'journal')
                fixture(c);before=original(c)
                if interrupt is not None:
                    expected_failure(lambda:migrate(c,expected,interrupt),'interrupt')
                    c.close();c=open_db(path)
                    require(version(c)==1 and descriptors(c)==expected and original(c)==before,'migration rollback')
                else:
                    migrate(c,expected);c.close();c=open_db(path)
                    require(original(c)==before,'old rows changed')
                    require(list(c.execute('SELECT instance,boot,baseline,added,removed FROM retention_ledger ORDER BY 1,2'))==[('i','b',3,0,0),('i','empty',0,0,0),('j','b',1,0,0)],'baseline')
                    check_ledger(c)
                    expected_failure(lambda:migrate(c,expected),'version')
                    check_ledger(c)
                c.close();checks+=1
        # Wrong schema at correct version must be rejected before mutation.
        c=open_db(':memory:');fixture(c);c.execute('CREATE TABLE extra(x INTEGER)');before=descriptors(c)
        expected_failure(lambda:migrate(c,expected),'schema')
        require(version(c)==1 and descriptors(c)==before,'unexpected schema modification');c.close();checks+=1
    require(checks==10,'coverage');print('SQLite',sqlite3.sqlite_version,'exact v1 schema',blob,'migration cases',checks)

if __name__=='__main__':
    main()
