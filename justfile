# Build, check and package rttx. Run `just` to list the recipes.

set shell := ["bash", "-euo", "pipefail", "-c"]

musl := "x86_64-unknown-linux-musl"

# List the recipes.
default:
    @just --list

# Everything CI checks.
ci: fmt-check lint typos unused deny test doc

# Checks cheap enough to gate every build.
check: fmt-check lint typos

# Build the workspace after checking it.
build: check
    cargo build --workspace

# Build with full optimisation.
release: check
    cargo build --workspace --release

# Build the server as one static executable, as deployed to remote hosts.
server:
    cargo build --package rttx-server --profile server --target {{ musl }} --locked

# Format the code.
fmt:
    cargo fmt --all

# Fail if the code is not formatted.
fmt-check:
    cargo fmt --all --check

# Lint; warnings are errors.
lint:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Run the tests, doctests included.
test:
    cargo nextest run --workspace --locked
    cargo test --workspace --doc --locked

# Test coverage, as a summary and an HTML report in target/llvm-cov/html.
coverage:
    cargo llvm-cov nextest --workspace --locked --html
    cargo llvm-cov report

# Build the API documentation; broken links are errors.
doc:
    RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --locked

# Check dependencies for advisories, licences and duplicate sources.
deny:
    cargo deny check

# Check spelling.
typos:
    typos

# Find dependencies that nothing uses.
unused:
    cargo machete

# Install the tools the recipes use.
tools:
    rustup target add {{ musl }}
    cargo install --locked cargo-nextest cargo-deny cargo-llvm-cov cargo-machete typos-cli
