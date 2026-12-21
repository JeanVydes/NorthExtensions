#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

cargo fmt --all -- --check
cargo +1.94.0 check --workspace --all-features --all-targets --locked
cargo +1.94.0 check -p north-conversations --no-default-features --locked
cargo +1.94.0 check -p north-agents --no-default-features --locked
cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
cargo test --workspace --all-features --locked
cargo test -p north-agents --no-default-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo deny --all-features --locked check
cargo machete

python3 scripts/architecture.py

(
    cd fixtures/savant
    cargo fmt --all -- --check
    cargo +1.94.0 check --workspace --all-features --all-targets --locked
    cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
    cargo test --workspace --all-features --locked
    cargo deny --all-features --locked --config deny.toml check
    cargo machete
)
