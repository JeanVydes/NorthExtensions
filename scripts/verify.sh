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
from collections import Counter
import json
import re
import subprocess
import tomllib

for path in sorted(Path("crates").rglob("*.rs")):
    count = len(path.read_bytes().splitlines())
    if count > 300:
        raise SystemExit(f"{path}: {count} lines; source limit is 300")
expected = {
    "norte", "norte-core", "norte-http", "norte-macros", "norte-openai",
    "norte-testing", "norte-tools", "norte-types",
}
url = "https://github.com/JeanVydes/Norte"
workspace = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["dependencies"]
rev = workspace["norte"]["rev"]
if not re.fullmatch(r"[0-9a-f]{40}", rev):
    raise SystemExit("Norte SDK must be pinned to a full Git revision")
for name in ("norte", "norte-core", "norte-tools", "norte-testing"):
    dep = workspace[name]
    if (dep.get("git"), dep.get("rev"), dep.get("version")) != (url, rev, "=0.1.0"):
        raise SystemExit(f"{name} must declare the same canonical Norte SDK pin")

def is_sdk(name):
    return name == "norte" or name.startswith("norte-")

source = f"git+{url}?rev={rev}"
for mode in ((), ("--all-features",), ("--no-default-features",)):
    info = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--locked", *mode], text=True
    ))
    packages = info["packages"]
    sdk = [pkg for pkg in packages if is_sdk(pkg["name"])]
    if Counter(pkg["name"] for pkg in sdk) != Counter(expected):
        raise SystemExit(f"Norte SDK package names must each resolve once: {mode}")
    for pkg in sdk:
        if (pkg["version"], pkg["source"]) != ("0.1.0", f"{source}#{rev}"):
            raise SystemExit(f"{pkg['name']} must resolve from the exact Norte SDK pin: {mode}")
    for pkg in packages:
        if pkg["id"] not in info["workspace_members"]:
            continue
        for dep in pkg["dependencies"]:
            if is_sdk(dep["name"]) and (dep["source"], dep["req"]) != (source, "=0.1.0"):
                raise SystemExit(f"{pkg['name']} declares another Norte SDK source: {mode}")
PY
