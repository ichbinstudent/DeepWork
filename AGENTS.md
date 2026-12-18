# Agent Guidelines

## Local Validation Commands

### Rust checks

Run these from the repository root:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

### Linux packaging and lint checks

Both `.github/workflows/ci.yml` and `.github/workflows/release.yml` validate Linux desktop metadata and generated packages before publishing.

Build the Linux packages locally (produces `.tar.gz`, `.deb`, `.rpm`, and debug symbols in `dist/`):

```bash
cargo build --release --locked
.github/scripts/package-linux.sh target/release dist
```

Validate desktop entries and AppStream metadata (requires `desktop-file-utils` and `appstream`):

```bash
desktop-file-validate data/*.desktop
appstreamcli validate --no-net data/*.metainfo.xml
```

Validate the Debian package (requires `lintian`):

```bash
# bogus-mail-host: needed when PACKAGE_MAINTAINER is unset.
lintian --fail-on error --suppress-tags bogus-mail-host,mail-address-loops-or-bounces --info dist/*.deb
```

Validate the Fedora RPM package (requires `rpmlint`, e.g., on Fedora):

```bash
rpmlint dist/*.rpm
```

## Workflow Guardrails

- Keep all third-party GitHub Actions pinned to full commit SHAs.
- Keep `.github/workflows/release.yml` concurrency set to `cancel-in-progress: false` so an in-flight tag release is never cancelled mid-publish.
- Keep full release optimization settings in `.github/workflows/release.yml` (do not copy CI's `CARGO_PROFILE_RELEASE_LTO: "off"` / `CARGO_PROFILE_RELEASE_OPT_LEVEL: "1"` overrides).
- Keep workflow-level `permissions: { contents: read }` and scope write permissions only to the specific job that requires them.
