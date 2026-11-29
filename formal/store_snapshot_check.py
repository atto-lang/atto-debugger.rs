"""Exercise SQLite read snapshot consistency during synthetic local retention.
This is SQL-layer evidence only; it does not execute the Rust adapter.
"""
import hashlib
import itertools
import pathlib
import sqlite3
import tempfile

SCHEMA = pathlib.Path(__file__).resolve().parents[1] / 'src/schema.sql'
IDENTITY = 'SELECT b.build,b.artifact,b.static_manifest,b.probe_map FROM streams s JOIN builds b ON b.build=s.build WHERE s.instance=?1 AND s.boot=?2'
PAGE = 'SELECT sequence,kind,site FROM events INDEXED BY events_actor WHERE instance=?1 AND boot=?2 AND actor=?3 AND incarnation=?4 AND sequence>?5 ORDER BY sequence LIMIT ?6'
PRUNE = 'DELETE FROM events WHERE instance=?1 AND boot=?2 AND sequence IN (SELECT sequence FROM events WHERE instance=?1 AND boot=?2 AND sequence<=?3 ORDER BY sequence LIMIT ?4)'

def check(value, message):
    if not value:
        raise RuntimeError(message)

def u(n):
    return n.to_bytes(8, 'big')

def page(c):
    return [int.from_bytes(r[0], 'big') for r in c.execute(PAGE, ('i','b','a',u(0),u(0),10))]

def run():
    schema = SCHEMA.read_bytes()
    blob = hashlib.sha1(b'blob '+str(len(schema)).encode()+b'\0'+schema).hexdigest()
    cases = 0
    for mode, boot, cutoff, commit in itertools.product(('DELETE','WAL'), ('b','other'), (2,2**64-1), (False,True)):
        with tempfile.TemporaryDirectory() as tmp:
            path = pathlib.Path(tmp)/'events.sqlite'
            writer = sqlite3.connect(path, isolation_level=None, timeout=0)
            writer.execute('PRAGMA foreign_keys=ON')
            check(writer.execute('PRAGMA journal_mode='+mode).fetchone()[0].upper()==mode,'journal mode')
            writer.executescript(schema.decode())
            writer.execute('BEGIN IMMEDIATE')
            writer.execute("INSERT INTO builds VALUES ('a','b','c','d')")
            for stream in ('b','other'):
                writer.execute('INSERT INTO streams VALUES (?,?,?,?)', ('i',stream,'a',u(2**64-1)))
                writer.executemany('INSERT INTO events VALUES (?,?,?,?,?,?,?)', [('i',stream,u(n),'a',u(0),'spawn',None) for n in (0,2,2**64-1)])
            writer.execute('COMMIT')
            reader = sqlite3.connect(path.as_uri()+'?mode=ro', uri=True, isolation_level=None, timeout=0)
            reader.execute('BEGIN')
            check(reader.execute(IDENTITY,('i','b')).fetchone()==('a','b','c','d'),'identity')
            writer.execute('BEGIN IMMEDIATE')
            removed = writer.execute(PRUNE,('i',boot,u(cutoff),10)).rowcount
            check(removed==(2 if cutoff==2 else 3),'prune count')
            if commit and mode=='WAL':
                writer.execute('COMMIT')
            elif commit:
                try:
                    writer.execute('COMMIT')
                except sqlite3.OperationalError as e:
                    check(e.sqlite_errorcode==sqlite3.SQLITE_BUSY,'unexpected error')
                else:
                    raise RuntimeError('rollback-journal writer committed during read snapshot')
            else:
                writer.execute('ROLLBACK')
            check(page(reader)==[2,2**64-1],'pinned page changed')
            reader.execute('COMMIT')
            if commit and mode=='DELETE':
                writer.execute('COMMIT')
            reader.execute('BEGIN')
            expected = [n for n in (2,2**64-1) if not (commit and boot=='b' and n<=cutoff)]
            check(page(reader)==expected,'fresh page mismatch')
            check(reader.execute(IDENTITY,('i','b')).fetchone()==('a','b','c','d'),'identity changed')
            reader.execute('COMMIT')
            check(writer.execute('SELECT last_sequence FROM streams WHERE instance=? AND boot=?',('i','b')).fetchone()==(u(2**64-1),),'watermark')
            check(writer.execute('PRAGMA integrity_check').fetchone()==('ok',),'integrity')
            reader.close();writer.close()
            cases+=1
    check(cases==16,'case count')
    print(f'sqlite={sqlite3.sqlite_version} schema_blob={blob} snapshot_cases={cases}')

if __name__=='__main__':
    run()
