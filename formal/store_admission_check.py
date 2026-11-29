"""Independent SQLite descriptor and competing-writer checks; not Rust execution."""
import sqlite3, tempfile, pathlib, itertools, re
root = pathlib.Path(__file__).resolve().parents[1]
schema = (root / 'src/schema.sql').read_text()
source = (root / 'src/store.rs').read_text()
def query(name):
    match = re.search(r'const ' + name + r': &str = "([^"]+)";', source)
    if not match:
        raise RuntimeError('missing SQL constant: ' + name)
    return match.group(1)
SQL = query('SCHEMA_MANIFEST')
COUNT = query('COUNT_EVENTS')
def check(v,msg):
    if not v: raise RuntimeError(msg)
def new():
    c=sqlite3.connect(':memory:'); c.executescript(schema); return c
def manifest(c): return c.execute(SQL).fetchall()
c=new();ref=manifest(c);c.close()
for ddl in ['DROP INDEX events_actor','CREATE INDEX extra ON events(actor)','CREATE VIEW extra AS SELECT actor FROM events','CREATE TABLE extra(x INTEGER)','CREATE TRIGGER extra AFTER INSERT ON events BEGIN SELECT 1; END','DROP INDEX events_actor; CREATE INDEX events_actor ON events(actor,sequence)']:
    c=new(); c.executescript(ddl); check(manifest(c)!=ref,'mutation accepted'); c.close()
c=new();check(manifest(c)==ref,'valid rejected');c.close()
print('schema comparisons=7, negative controls=6')
def u(n): return n.to_bytes(8,'big')
cases=0
for mode,commit_first,first_boot in itertools.product(('DELETE','WAL'),(False,True),('b','c')):
    second_boot='c' if first_boot=='b' else 'b'
    with tempfile.TemporaryDirectory() as d:
        p=pathlib.Path(d)/'test.sqlite'
        a=sqlite3.connect(p,isolation_level=None,timeout=0)
        check(a.execute('PRAGMA journal_mode='+mode).fetchone()[0].upper()==mode,'mode')
        a.execute('PRAGMA foreign_keys=ON');a.executescript(schema)
        a.execute("INSERT INTO builds VALUES ('a','b','c','d')")
        b=sqlite3.connect(p,isolation_level=None,timeout=0);b.execute('PRAGMA foreign_keys=ON')
        def insert(c,boot):
            c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i',boot,'a',u(0)))
            c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i',boot,u(0),'a',u(0),'spawn',None))
        a.execute('BEGIN IMMEDIATE');insert(a,first_boot)
        try: b.execute('BEGIN IMMEDIATE')
        except sqlite3.OperationalError as e: check(e.sqlite_errorcode==sqlite3.SQLITE_BUSY,'unexpected error')
        else: raise RuntimeError('second writer admitted')
        a.execute('COMMIT' if commit_first else 'ROLLBACK')
        b.execute('BEGIN IMMEDIATE');insert(b,second_boot)
        over=b.execute(COUNT,(2,)).fetchone()[0]>1
        check(over==commit_first,'quota result');b.execute('ROLLBACK' if over else 'COMMIT')
        expected=first_boot if commit_first else second_boot
        check(a.execute('SELECT boot FROM streams').fetchall()==[(expected,)],'watermark state')
        check(a.execute('SELECT boot FROM events').fetchall()==[(expected,)],'event state')
        check(a.execute('PRAGMA integrity_check').fetchone()[0]=='ok','integrity')
        b.close();a.close();cases+=1
print('sqlite',sqlite3.sqlite_version,'admission scenarios',cases)
