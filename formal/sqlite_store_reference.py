"""Execute SQLite schema semantics independently; not Rust adapter qualification."""
import hashlib
import pathlib
import random
import sqlite3
import tempfile

def check(condition, message):
    if not condition:
        raise RuntimeError(message)

def run():
    schema = (pathlib.Path(__file__).resolve().parents[1] / "src/schema.sql").read_bytes()
    blob = hashlib.sha1(b"blob " + str(len(schema)).encode() + b"\0" + schema).hexdigest()
    def u(n):
        return n.to_bytes(8, "big")
    with tempfile.TemporaryDirectory() as tmp:
        path = pathlib.Path(tmp) / "events.sqlite"
        c = sqlite3.connect(path)
        c.execute("PRAGMA foreign_keys=ON")
        c.executescript(schema.decode())
        c.execute("INSERT INTO builds VALUES (?,?,?,?)", ("a","b","c","d"))
        c.execute("INSERT INTO streams VALUES (?,?,?,?)", ("i","b","a",u(2**64-1)))
        rng = random.Random(17)
        values = sorted({0,1,2**63-1,2**63,2**64-1,*[rng.getrandbits(64) for _ in range(4096)]})
        shuffled = values.copy()
        rng.shuffle(shuffled)
        c.executemany("INSERT INTO events VALUES (?,?,?,?,?,?,?)",
            [("i","b",u(v),"a",u(0),"spawn",None) for v in shuffled])
        c.commit()
        c.close()
        c = sqlite3.connect(path)
        c.execute("PRAGMA foreign_keys=ON")
        seen = []
        cursor = 0
        pages = 0
        while cursor <= 2**64-1:
            batch = [int.from_bytes(r[0],"big") for r in c.execute(
                "SELECT sequence FROM events WHERE instance=? AND boot=? AND actor=? AND incarnation=? AND sequence>=? ORDER BY sequence LIMIT ?",
                ("i","b","a",u(0),u(cursor),17))]
            if not batch:
                break
            seen.extend(batch)
            cursor = batch[-1]+1
            pages += 1
        check(seen == values, "pagination mismatch")
        bad = [
            ("i","b",u(0),"a",u(0),"spawn",None),
            ("i","missing",u(1),"a",u(0),"spawn",None),
            ("i","b",b"bad","a",u(0),"spawn",None),
            ("i","b",u(12),"a",b"bad","spawn",None),
            ("i","b",u(13),"a",u(0),"unknown",None),
            ("i","b",u(14),"a",u(0),"spawn",b"bad"),
            ("i","b",12,"a",u(0),"spawn",None)]
        for row in bad:
            try:
                with c:
                    c.execute("INSERT INTO streams VALUES (?,?,?,?)", ("i","rollback","a",u(0)))
                    c.execute("INSERT INTO events VALUES (?,?,?,?,?,?,?)", row)
            except sqlite3.IntegrityError:
                pass
            else:
                raise RuntimeError("constraint accepted invalid row")
            check(c.execute("SELECT COUNT(*) FROM streams WHERE boot=?", ("rollback",)).fetchone()[0]==0,
                "rollback left a row")
        check(c.execute("PRAGMA integrity_check").fetchone()[0]=="ok", "integrity check")
        c.close()
    print(f"sqlite={sqlite3.sqlite_version} schema_blob={blob} values={len(values)} pages={pages} negative_controls={len(bad)}")

if __name__ == "__main__":
    run()
