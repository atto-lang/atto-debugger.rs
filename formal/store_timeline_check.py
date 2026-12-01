"""Exercise the actual schema and Rust query constants via Python SQLite.
This is SQL-layer evidence only, not execution of the Rust adapter.
"""
import itertools
import pathlib
import re
import sqlite3

ROOT = pathlib.Path(__file__).resolve().parents[1]
schema = (ROOT / "src/schema.sql").read_text()
source = (ROOT / "src/store.rs").read_text()
def query(name):
    match = re.search(r'const ' + name + r': &str = "([^"]+)";', source)
    if not match:
        raise AssertionError("missing query: " + name)
    return match.group(1)
first = query("TIMELINE_FIRST")
after = query("TIMELINE_AFTER")
old = 'SELECT sequence,kind,site FROM events WHERE instance=?1 AND boot=?2 AND actor=?3 AND incarnation=?4 AND (?5 IS NULL OR sequence>?5) ORDER BY sequence LIMIT ?6'
def b(n):
    return n.to_bytes(8, 'big')

values = [0, 1, 255, 256, 2**63-1, 2**63, 2**64-2, 2**64-1]
c = sqlite3.connect(':memory:')
c.execute('PRAGMA foreign_keys=ON')
c.executescript(schema)
c.execute('INSERT INTO builds VALUES (?,?,?,?)', ('build','artifact','manifest','map'))
expected = {}
for instance, boot in itertools.product(('i','j'), ('b','c')):
    c.execute('INSERT INTO streams VALUES (?,?,?,?)',(instance,boot,'build',b(values[-1])))
    for idx,seq in enumerate(values):
        actor = 'a' if idx % 2 == 0 else 'z'
        inc = idx % 3
        site = None if idx % 2 else b(seq)
        c.execute('INSERT INTO events VALUES (?,?,?,?,?,?,?)',(instance,boot,b(seq),actor,b(inc),'spawn',site))
        expected.setdefault((instance,boot,actor,inc),[]).append((b(seq),'spawn',site))
checks = 0
for i,boot,actor,inc,cursor,limit in itertools.product(('i','j','absent'),('b','c'),('a','z','missing'),range(4),[None,*values],(1,2,1000)):
    prefix = (i,boot,actor,b(inc))
    actual = c.execute(first,(*prefix,limit)).fetchall() if cursor is None else c.execute(after,(*prefix,b(cursor),limit)).fetchall()
    want = [v for v in expected.get((i,boot,actor,inc),[]) if cursor is None or v[0]>b(cursor)][:limit]
    if actual != want:
        raise AssertionError((prefix,cursor,limit,actual,want))
    checks += 1
if checks != 1944:
    raise AssertionError("unexpected comparison count")
c.execute('INSERT INTO streams VALUES (?,?,?,?)',('stress','b','build',b(100000)))
c.executemany('INSERT INTO events VALUES (?,?,?,?,?,?,?)',(('stress','b',b(n),'a' if n%1000==0 else 'other',b(0),'spawn',None) for n in range(100001)))
args = ('stress','b','a',b(0),b(99000),1)
counts = []
for sql in (old,after):
    ticks = [0]
    def count():
        ticks[0] += 1
        return 0
    c.set_progress_handler(count,1)
    rows = c.execute(sql,args).fetchall()
    c.set_progress_handler(None,0)
    if rows != [(b(100000),'spawn',None)]:
        raise AssertionError(rows)
    counts.append(ticks[0])
# Broad work bound, not an exact optimizer-specific instruction count.
if counts[1] > 1000:
    raise AssertionError(("cursor work bound exceeded", counts))
print(f'SQLite {sqlite3.sqlite_version}; {checks} timeline comparisons; VM instructions old={counts[0]} new={counts[1]}')
for sql in (old,after):
    print(c.execute('EXPLAIN QUERY PLAN '+sql,args).fetchall())
