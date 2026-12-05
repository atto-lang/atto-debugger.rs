"""Independent SQL quota preflight comparison using synthetic integer rows.
This executes the actual event count SQL constant, not the Rust adapter.
"""
import itertools
import pathlib
import re
import sqlite3

source = (pathlib.Path(__file__).resolve().parents[1] / 'src/store.rs').read_text()
match = re.search(r'const COUNT_EVENTS: &str = "([^"]+)";', source)
if not match:
    raise RuntimeError('missing event quota query')
SQL = match.group(1)
c = sqlite3.connect(':memory:')
c.execute('CREATE TABLE events(sequence INTEGER PRIMARY KEY)')
checks = 0
for existing in range(17):
    c.execute('DELETE FROM events')
    c.executemany('INSERT INTO events VALUES (?)', [(i,) for i in range(existing)])
    c.commit()
    for incoming, limit in itertools.product(range(9), range(1,17)):
        remaining = limit-incoming
        actual = remaining >= 0 and c.execute(SQL,(remaining+1,)).fetchone()[0] <= remaining
        expected = existing+incoming <= limit
        if actual != expected:
            raise RuntimeError((existing,incoming,limit))
        checks += 1
if checks != 2448:
    raise RuntimeError('comparison count')
print('sqlite',sqlite3.sqlite_version,'admission comparisons',checks)
c.execute('DELETE FROM events')
c.executemany('INSERT INTO events VALUES (?)',[(i,) for i in range(10000)])
c.commit()
for early in (False,True):
    before = c.total_changes
    c.execute('BEGIN IMMEDIATE')
    incoming=1000
    limit=10000
    if early:
        if c.execute(SQL,(limit-incoming+1,)).fetchone()[0] <= limit-incoming:
            raise RuntimeError('expected rejection')
    else:
        c.executemany('INSERT INTO events VALUES (?)',[(i,) for i in range(10000,11000)])
        if c.execute(SQL,(limit+1,)).fetchone()[0] <= limit:
            raise RuntimeError('expected rejection')
    c.rollback()
    if c.execute('SELECT count(*) FROM events').fetchone()[0] != 10000:
        raise RuntimeError('rollback')
    attempted=c.total_changes-before
    if attempted != (0 if early else incoming):
        raise RuntimeError('unexpected write count')
    print('early',early,'event row writes attempted',attempted)
c.close()
