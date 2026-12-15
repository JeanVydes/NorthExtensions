#!/bin/sh
set -eu
cd "$(dirname "$0")/.."

python3 scripts/architecture.py
cargo fmt --all -- --check
cargo +1.94.0 check --workspace --all-features --all-targets --locked
cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
cargo test --workspace --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
cargo deny --all-features --locked check
cargo machete

(
    cd fixtures/savant
    cargo fmt --all -- --check
    cargo +1.94.0 check --workspace --all-features --all-targets --locked
    cargo clippy --workspace --all-features --all-targets --locked -- -D warnings
    cargo test --workspace --all-features --locked
    cargo deny --all-features --locked --config ../../deny.toml check
    cargo machete
)
