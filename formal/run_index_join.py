"""Run the offline two-crate fixture on explicitly selected clean local checkouts.

No cloning, credentials, private source transfer, or network dependency fetch.
The operator must supply both checkouts and an existing Rust dependency cache.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

def check_checkout(path, expected):
    root = Path(path).resolve(strict=True)
    if not re.fullmatch(r"[0-9a-f]{40}", expected):
        raise ValueError("expected full lowercase commit SHA")
    def git(*args):
        return subprocess.check_output(["git", "-C", str(root), *args], text=True).strip()
    if git("rev-parse", "--show-toplevel") != str(root):
        raise ValueError("expected repository root")
    if git("rev-parse", "HEAD") != expected or git("status", "--porcelain", "--untracked-files=all"):
        raise ValueError("checkout must be clean and match its supplied commit")
    if not (root / "Cargo.toml").is_file():
        raise ValueError("missing Cargo.toml")
    return root

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--index", required=True)
    parser.add_argument("--index-sha", required=True)
    parser.add_argument("--debugger", required=True)
    parser.add_argument("--debugger-sha", required=True)
    args = parser.parse_args()
    index = check_checkout(args.index, args.index_sha)
    debugger = check_checkout(args.debugger, args.debugger_sha)
    cargo = shutil.which("cargo")
    if not cargo:
        raise RuntimeError("cargo unavailable; fixture NOT_EXECUTED")
    fixture = debugger / "formal/index_join_fixture.rs"
    with tempfile.TemporaryDirectory(prefix="atto-index-join-") as tmp:
        root = Path(tmp)
        (root / "tests").mkdir()
        shutil.copyfile(fixture, root / "tests/index_join.rs")
        (root / "Cargo.toml").write_text(
            '[package]\nname = "atto-index-join-fixture"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n'
            '[dependencies]\n'
            'atto-index = { path = ' + json.dumps(str(index), ensure_ascii=False) + ' }\n'
            'atto-debugger = { path = ' + json.dumps(str(debugger), ensure_ascii=False) + ', features = ["artifact-binding"] }\n'
            '[workspace]\n', encoding="utf-8")
        env = dict(os.environ, CARGO_NET_OFFLINE="true", ATTO_INDEX_CHECKOUT=str(index),
                   CARGO_TARGET_DIR=str(root / "target"))
        print(f"index={args.index_sha} debugger={args.debugger_sha}", flush=True)
        subprocess.run([cargo, "test", "--offline", "--test", "index_join"], cwd=root, env=env, check=True)
        subprocess.run([cargo, "test", "--offline", "--release", "--test", "index_join"], cwd=root, env=env, check=True)
        check_checkout(index, args.index_sha)
        check_checkout(debugger, args.debugger_sha)
    print("local two-crate synthetic integration passed; not compiler or guest qualification")

if __name__ == "__main__":
    main()
