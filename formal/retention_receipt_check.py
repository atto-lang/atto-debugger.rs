"""SQL-layer receipt checks, not execution of the Rust adapter."""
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
        raise RuntimeError('missing query ' + name)
    return match.group(1)
def check(value, message):
    if not value:
        raise RuntimeError(message)
def u(n):
    return n.to_bytes(8, 'big')
prune = query('PRUNE_PREFIX') + ' RETURNING sequence'
watermark = query('RETENTION_WATERMARK')
values = [0, 2, 2**63-1, 2**63, 2**64-1]
cases = 0
for boot, cutoff, limit, commit in itertools.product(('b','missing'), values, (1,2,5), (False,True)):
    c = sqlite3.connect(':memory:')
    c.execute('PRAGMA foreign_keys=ON')
    c.executescript(schema)
    c.execute("INSERT INTO builds VALUES ('a','b','c','d')")
    for stream in ('b','other'):
        c.execute('INSERT INTO streams VALUES (?,?,?,?)', ('i',stream,'a',u(values[-1])))
        c.executemany('INSERT INTO events VALUES (?,?,?,?,?,?,?)', [('i',stream,u(v),'a',u(0),'spawn',None) for v in values])
    c.commit()
    c.execute('BEGIN IMMEDIATE')
    removed = [int.from_bytes(r[0], 'big') for r in c.execute(prune, ('i',boot,u(cutoff),limit))]
    expected = [v for v in values if v<=cutoff][:limit] if boot=='b' else []
    check(sorted(removed)==expected, 'receipt rows')
    check((len(removed),min(removed,default=None),max(removed,default=None)) == (len(expected),min(expected,default=None),max(expected,default=None)), 'receipt bounds')
    check(c.execute(watermark,('i',boot)).fetchone()==((u(values[-1]),) if boot=='b' else None), 'watermark')
    c.commit() if commit else c.rollback()
    check(c.execute('SELECT count(*) FROM events').fetchone()[0]==10-(len(expected) if commit else 0), 'transaction')
    check(c.execute("SELECT count(*) FROM events WHERE boot='other'").fetchone()[0]==5, 'stream scope')
    check(c.execute('PRAGMA integrity_check').fetchone()[0]=='ok', 'integrity')
    c.close()
    cases+=1
check(cases==60, 'case count')
print('sqlite',sqlite3.sqlite_version,'receipt cases',cases)
