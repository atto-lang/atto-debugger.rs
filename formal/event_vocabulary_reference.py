"""Offline cross-layer vocabulary consistency; not compiler/runtime qualification."""
import json
import pathlib
import re
import sqlite3

ROOT = pathlib.Path(__file__).resolve().parents[1]

def require(ok, message):
    if not ok:
        raise RuntimeError(message)

def run():
    descriptor = json.loads((ROOT / "schema/event-v1.json").read_text(encoding="utf-8"))
    rust = (ROOT / "src/event_v1.rs").read_text(encoding="utf-8")
    schema = (ROOT / "src/schema.sql").read_text(encoding="utf-8")
    kinds = descriptor["event_kinds"]
    match = re.search(r'const KINDS:\s*&\[&str\]\s*=\s*&\[([\s\S]*?)\];', rust)
    require(match is not None, "missing Rust event vocabulary")
    require(kinds == re.findall(r'"([a-z_]+)"', match.group(1)), "Rust vocabulary drift")
    require(len(kinds) == len(set(kinds)) and len(kinds) > 0, "duplicate or empty vocabulary")
    connection = sqlite3.connect(":memory:")
    try:
        connection.execute("PRAGMA foreign_keys=ON")
        connection.executescript(schema)
        connection.execute("INSERT INTO builds VALUES (?,?,?,?)", ("a","b","c","d"))
        connection.execute("INSERT INTO streams VALUES (?,?,?,?)", ("i","b","a",bytes(8)))
        for index, kind in enumerate(kinds):
            connection.execute("INSERT INTO events VALUES (?,?,?,?,?,?,?)",
                ("i","b",index.to_bytes(8,"big"),"a",bytes(8),kind,None))
        connection.commit()
        observed = [row[0] for row in connection.execute("SELECT kind FROM events ORDER BY sequence")]
        require(observed == kinds, "SQL event vocabulary drift")
        invalid = sorted(({"", "unknown", "SPAWN", "spawn ", " spawn", "spawn\\n", "spawn\\x00", "spawn-send"} |
            {kind.upper() for kind in kinds}) - set(kinds))
        for kind in invalid:
            try:
                with connection:
                    connection.execute("INSERT INTO events VALUES (?,?,?,?,?,?,?)",
                        ("i","b",len(kinds).to_bytes(8,"big"),"a",bytes(8),kind,None))
            except sqlite3.IntegrityError:
                continue
            raise RuntimeError("SQL accepted an invalid event kind")
        require(connection.execute("SELECT count(*) FROM events").fetchone()[0] == len(kinds),
            "invalid test changed stored observations")
        print(f"event_kinds={len(kinds)} invalid_kinds_rejected={len(invalid)} sqlite={sqlite3.sqlite_version}")
    finally:
        connection.close()

if __name__ == "__main__":
    run()
