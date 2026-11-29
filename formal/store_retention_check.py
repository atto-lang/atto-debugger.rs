"""Independent SQL-layer retention/quota checks; not Rust adapter execution."""
import itertools
import pathlib
import re
import sqlite3

root = pathlib.Path(__file__).resolve().parents[1]
schema = (root / 'src/schema.sql').read_text()
source = (root / 'src/store.rs').read_text()
def query(name):
    match = re.search(r'const ' + name + r': &str = "([^"]+)";', source)
    if not match:
        raise RuntimeError('missing SQL constant: ' + name)
    return match.group(1)

prune = query('PRUNE_PREFIX')
counts = [query(name) for name in ('COUNT_BUILDS', 'COUNT_STREAMS', 'COUNT_EVENTS')]
def check(condition, message):
    if not condition:
        raise RuntimeError(message)
def u(n):
    return n.to_bytes(8, 'big')

values = [0,1,2**63-1,2**63,2**64-1]
checks = 0
for cutoff,limit,cap in itertools.product(values,(1,2,5),range(0,11)):
    c = sqlite3.connect(':memory:')
    c.execute('PRAGMA foreign_keys=ON')
    c.executescript(schema)
    c.execute('INSERT INTO builds VALUES (?,?,?,?)',('a','b','c','d'))
    for boot in ('b','other'):
        c.execute('INSERT INTO streams VALUES (?,?,?,?)',('i',boot,'a',u(values[-1])))
        c.executemany('INSERT INTO events VALUES (?,?,?,?,?,?,?)',[('i',boot,u(v),'a',u(0),'spawn',None) for v in values])
    c.commit()
    c.execute('BEGIN IMMEDIATE')
    deleted = c.execute(prune,('i','b',u(cutoff),limit)).rowcount
    gone = [v for v in values if v<=cutoff][:limit]
    check(deleted==len(gone),'delete count')
    check([int.from_bytes(r[0],'big') for r in c.execute("SELECT sequence FROM events WHERE instance='i' AND boot='b' ORDER BY sequence")]==[v for v in values if v not in gone],'retention')
    check(c.execute("SELECT count(*) FROM events WHERE boot='other'").fetchone()[0]==5,'scope')
    check(c.execute("SELECT last_sequence FROM streams WHERE boot='b'").fetchone()[0]==u(values[-1]),'watermark')
    for sql,n in zip(counts,(1,2,10-len(gone))):
        check(c.execute(sql,(cap+1,)).fetchone()[0]==min(n,cap+1),'quota bounded count')
    c.rollback()
    check(c.execute('SELECT count(*) FROM events').fetchone()[0]==10,'rollback')
    c.close()
    checks+=1
check(checks==165,'case count')
print('sqlite',sqlite3.sqlite_version,'retention/quota combinations',checks)
