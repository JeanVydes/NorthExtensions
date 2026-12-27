#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo +1.94.0 check --workspace --all-features --all-targets --locked
cargo +1.94.0 check -p north-conversations-jsonl --no-default-features --locked
cargo +1.94.0 check -p north-agent-loop --no-default-features --locked
cargo +1.94.0 check -p north-agent-loop --no-default-features --features wire-contract --locked
cargo +1.94.0 check -p north-agent-loop --no-default-features --features contract --locked
cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo test -p north-agent-loop --no-default-features --features contract --locked
cargo test -p north-agent-loop --no-default-features --features wire-contract --test wire_contract --locked
python3 -m unittest discover -s scripts -p 'test_*.py'
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo deny --all-features --locked check
cargo machete

python3 scripts/architecture.py

