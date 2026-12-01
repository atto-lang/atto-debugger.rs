import sqlite3, pathlib, itertools
ROOT=pathlib.Path(__file__).resolve().parents[1] / "src"
SCHEMA=(ROOT/'schema.sql').read_text()
LEDGER=(ROOT/'retention_ledger.sql').read_text()
MAX=2**63-1
def req(x):
    if not x: raise RuntimeError('invariant')
def u(n): return n.to_bytes(8,'big')
def state(c):
    return [list(c.execute('SELECT * FROM '+t+' ORDER BY 1,2,3')) for t in ('streams','events','retention_ledger')]
def fixture():
    c=sqlite3.connect(':memory:',isolation_level=None);c.execute('PRAGMA foreign_keys=ON');c.executescript(SCHEMA)
    c.execute("INSERT INTO builds VALUES ('b','a','s','p')")
    c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i','a','b',u(2)))
    for n in (0,2): c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i','a',u(n),'x',u(0),'spawn',None))
    c.executescript('BEGIN IMMEDIATE;\n'+LEDGER+'\nCOMMIT;'); return c
def check(c):
    for i,b,base,added,removed in c.execute('SELECT * FROM retention_ledger'):
        n=c.execute('SELECT count(*) FROM events WHERE instance=? AND boot=?',(i,b)).fetchone()[0];req(base+added==removed+n)
    req(c.execute('PRAGMA integrity_check').fetchone()==('ok',));req(not list(c.execute('PRAGMA foreign_key_check')))
def append(c,b,n):
    c.execute('INSERT INTO streams VALUES (?,?,?,?) ON CONFLICT(instance,boot) DO UPDATE SET last_sequence=excluded.last_sequence',('i',b,'b',u(n)))
    c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',('i',b,u(n),'x',u(0),'spawn',None))
count=0
for b,cut,commit in itertools.product(('a','new'),(0,2,3,2**64-1),(False,True)):
    c=fixture();before=state(c);c.execute('BEGIN IMMEDIATE');append(c,b,3)
    removed=c.execute('DELETE FROM events WHERE instance=? AND boot=? AND sequence<=? RETURNING sequence',('i',b,u(cut))).fetchall()
    check(c); c.execute('COMMIT' if commit else 'ROLLBACK');check(c)
    if not commit: req(state(c)==before)
    else:
        req(c.execute('SELECT added,removed FROM retention_ledger WHERE instance=? AND boot=?',('i',b)).fetchone()==(1,len(removed)))
        req(c.execute('SELECT last_sequence FROM streams WHERE instance=? AND boot=?',('i',b)).fetchone()==(u(3),))
    c.close();count+=1
c=fixture();c.execute('UPDATE retention_ledger SET added=?,removed=?',(MAX-2,MAX-2));check(c);before=state(c);c.execute('BEGIN IMMEDIATE')
try: append(c,'a',3)
except sqlite3.IntegrityError: c.execute('ROLLBACK')
else: raise RuntimeError('overflow accepted')
req(state(c)==before);check(c);c.close();count+=1
print('SQLite',sqlite3.sqlite_version,'transaction cases',count)
