# Build, check and package rttx. Run `just` to list the recipes.

set shell := ["bash", "-euo", "pipefail", "-c"]

musl := "x86_64-unknown-linux-musl"
app_id := "io.github.IllyaYalovyy.rttx"

# Where `just install` puts things: `just prefix=/usr destdir=/tmp/root install`.
prefix := "/usr/local"
destdir := ""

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

# Build what a package ships: the application, and the server as deployed.
dist: server
    cargo build --package rttx --release --locked

# Run the application from the build tree, with the server built here.
run: dist
    RTTX_SERVER="{{ justfile_directory() }}/target/{{ musl }}/server/rttx-server" target/release/rttx

# Install what `just dist` built, with the desktop entry and the icon.
install:
    install -Dm755 target/release/rttx "{{ destdir }}{{ prefix }}/bin/rttx"
    install -Dm755 target/{{ musl }}/server/rttx-server "{{ destdir }}{{ prefix }}/bin/rttx-server"
    install -Dm644 resources/{{ app_id }}.desktop "{{ destdir }}{{ prefix }}/share/applications/{{ app_id }}.desktop"
    install -Dm644 resources/{{ app_id }}.metainfo.xml "{{ destdir }}{{ prefix }}/share/metainfo/{{ app_id }}.metainfo.xml"
    install -Dm644 resources/{{ app_id }}.svg "{{ destdir }}{{ prefix }}/share/icons/hicolor/scalable/apps/{{ app_id }}.svg"

# Source RPM of the committed tree, as COPR builds it.
srpm outdir="dist":
    mkdir -p "{{ outdir }}"
    git archive --format=tar.gz --prefix="rttx-iced-$(rpmspec -q --srpm --qf '%{version}' packaging/rttx.spec)/" --output="{{ outdir }}/rttx-iced-$(rpmspec -q --srpm --qf '%{version}' packaging/rttx.spec).tar.gz" HEAD
    rpmbuild -bs packaging/rttx.spec --define "_sourcedir $(realpath "{{ outdir }}")" --define "_srcrpmdir $(realpath "{{ outdir }}")"

# RPM, in dist/. Needs the spec's build requirements: `sudo dnf builddep packaging/rttx.spec`.
rpm: srpm
    rpmbuild --rebuild dist/rttx-iced-*.src.rpm --define "_topdir $(realpath dist)/rpmbuild" --define "_rpmdir $(realpath dist)"

# DEB, in dist/.
deb: dist
    cargo deb --package rttx --no-build --no-strip --output dist/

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

# Draw the pictures the screen tests compare with anew, after a change that is meant to be seen.
screens:
    RTTX_SCREENS=update cargo nextest run --package rttx screens::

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
    cargo install --locked cargo-nextest cargo-deny cargo-llvm-cov cargo-machete cargo-deb typos-cli
