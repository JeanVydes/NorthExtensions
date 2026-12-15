#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo +1.94.0 check --workspace --all-features --all-targets --locked
cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo deny --all-features --locked check
cargo machete

python3 - <<'PY'
from pathlib import Path
import json
import subprocess

for path in sorted(Path("crates").rglob("*.rs")):
    count = len(path.read_bytes().splitlines())
    if count > 300:
        raise SystemExit(f"{path}: {count} lines; source limit is 300")
info = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--format-version", "1", "--locked"], text=True
))
sdk = [pkg for pkg in info["packages"] if pkg["name"].split("-")[0] == "norte"]
if not sdk or any(pkg["version"] != "0.1.0" or pkg["source"] !=
                  "registry+https://github.com/rust-lang/crates.io-index" for pkg in sdk):
    raise SystemExit("Norte SDK must be the exact published crate version")
PY
