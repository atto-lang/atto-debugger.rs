"""Independent synthetic retention-ledger design exercise; not product migration."""
import itertools
import sqlite3

MAX = 2**63 - 1

def require(condition, message):
    if not condition:
        raise RuntimeError(message)

def snapshot(c):
    return tuple(tuple(c.execute(q)) for q in (
        'SELECT * FROM streams ORDER BY id',
        'SELECT * FROM events ORDER BY stream,seq',
        'SELECT * FROM ledger ORDER BY stream'))

def verify(c):
    for stream, baseline, added, removed in c.execute('SELECT * FROM ledger'):
        count = c.execute('SELECT count(*) FROM events WHERE stream=?', (stream,)).fetchone()[0]
        require(baseline + added == count + removed, 'conservation')
    require(c.execute('PRAGMA integrity_check').fetchone() == ('ok',), 'integrity')
    require(not list(c.execute('PRAGMA foreign_key_check')), 'foreign keys')

def fixture():
    c = sqlite3.connect(':memory:', isolation_level=None)
    c.execute('PRAGMA foreign_keys=ON')
    c.executescript('''CREATE TABLE streams(id TEXT PRIMARY KEY, high INTEGER NOT NULL) STRICT;
CREATE TABLE events(stream TEXT REFERENCES streams(id), seq INTEGER, PRIMARY KEY(stream,seq)) STRICT;
INSERT INTO streams VALUES ('a',5),('b',5);
INSERT INTO events VALUES ('a',1),('a',5),('b',5);''')
    # Old sequence gaps cannot establish historic deletion counts.
    c.execute('BEGIN IMMEDIATE')
    c.execute('''CREATE TABLE ledger(stream TEXT PRIMARY KEY REFERENCES streams(id),
 baseline INTEGER NOT NULL CHECK(baseline>=0), added INTEGER NOT NULL CHECK(added>=0),
 removed INTEGER NOT NULL CHECK(removed>=0),
 CHECK(baseline<=9223372036854775807-added), CHECK(removed<=baseline+added)) STRICT''')
    c.execute('INSERT INTO ledger SELECT id,(SELECT count(*) FROM events WHERE stream=id),0,0 FROM streams')
    c.execute('COMMIT')
    verify(c)
    return c

def append(c, stream, n):
    changed = c.execute('UPDATE ledger SET added=added+1 WHERE stream=? AND added<9223372036854775807-baseline', (stream,)).rowcount
    require(changed == 1, 'count capacity')
    changed = c.execute('UPDATE streams SET high=? WHERE id=? AND high<?', (n,stream,n)).rowcount
    require(changed == 1, 'sequence fence')
    c.execute('INSERT INTO events VALUES (?,?)',(stream,n))

def prune(c,stream,cutoff,limit):
    rows = list(c.execute('DELETE FROM events WHERE stream=? AND seq IN (SELECT seq FROM events WHERE stream=? AND seq<=? ORDER BY seq LIMIT ?) RETURNING seq',(stream,stream,cutoff,limit)))
    changed = c.execute('UPDATE ledger SET removed=removed+? WHERE stream=? AND removed<=9223372036854775807-?',(len(rows),stream,len(rows))).rowcount
    require(changed == 1, 'count capacity')
    return sorted(r[0] for r in rows)

def main():
    cases = 0
    for stream, cutoff, limit, action, commit in itertools.product(('a','b'),(0,1,5,6),(1,2),('append','prune','both'),(False,True)):
        c=fixture()
        before=snapshot(c)
        oracle={s:[v for k,v in before[1] if k==s] for s in ('a','b')}
        c.execute('BEGIN IMMEDIATE')
        added=0; removed=0
        if action in ('append','both'):
            append(c,stream,6);oracle[stream].append(6);added=1
        if action in ('prune','both'):
            expected=[v for v in oracle[stream] if v<=cutoff][:limit]
            require(prune(c,stream,cutoff,limit)==expected,'prune selection')
            oracle[stream]=oracle[stream][len(expected):];removed=len(expected)
        verify(c)
        c.execute('COMMIT' if commit else 'ROLLBACK')
        if commit:
            require(snapshot(c)[1]==tuple((s,v) for s in ('a','b') for v in oracle[s]),'committed rows')
            require(c.execute('SELECT added,removed FROM ledger WHERE stream=?',(stream,)).fetchone()==(added,removed),'committed counts')
            require(c.execute('SELECT high FROM streams WHERE id=?',(stream,)).fetchone()==(5+added,),'high watermark')
        else:
            require(snapshot(c)==before,'atomic rollback')
        verify(c);c.close();cases+=1
    # Direct synthetic counter boundary, not a claim that this many rows exist.
    c=fixture(); c.execute('BEGIN IMMEDIATE')
    c.execute('UPDATE ledger SET added=?,removed=? WHERE stream=?',(MAX-2,MAX-2,'a'))
    verify(c);before=snapshot(c)
    try:
        append(c,'a',6)
    except RuntimeError as e:
        require(str(e)=='count capacity','wrong failure')
    else:
        raise RuntimeError('overflow accepted')
    require(snapshot(c)==before,'overflow modified state');c.execute('ROLLBACK');c.close()
    require(cases==96,'case count')
    print(f'SQLite {sqlite3.sqlite_version}: {cases} transaction cases + 1 counter boundary passed')

if __name__=='__main__':
    main()
