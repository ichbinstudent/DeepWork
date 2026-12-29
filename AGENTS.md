# AGENTS.md

Guidance for contributors and coding agents working in the DeepWork repository.

## Workspace & Toolchain

- **Workspace members** (`Cargo.toml`):
  - `crates/core` (`deepwork-core`): data model, locking/weakening rules, schedules, wire protocol, and the sync between computers (used by the app and `deepworkctl`, not by the service).
  - `crates/daemon` (`deepwork-daemon`, `deepworkctl`): privileged service and CLI.
  - `crates/semantic` (`deepwork-semantic`): unprivileged program that rates window titles for Focus Coach with a language model; started by the app while a session runs.
  - `crates/gui` (`deepwork`): GTK4 / libadwaita desktop app and tray indicator (requires GTK `>= 4.14` and libadwaita `>= 1.7`).
  - `crates/vulkan-layer` (`deepwork-vulkan-layer`): a DLL between GTK and the graphics driver on Windows on ARM; keeps windows from flickering while they are resized, and helper windows out of Alt+Tab.
- **Rust edition / MSRV** (`Cargo.toml`): edition `2024`, `rust-version = "1.94"`.
- **Pinned Rust toolchain** (`rust-toolchain.toml`):
  - `channel = "1.99.1"`
  - `components = ["rustfmt", "clippy"]`
  - `profile = "minimal"`
  - `rustup` automatically selects this toolchain inside the repository (or run `rustup toolchain install`).

## One-Time Git Hook Setup

Enable the repository-tracked pre-commit hook once per clone (requires only POSIX `sh`, Git, and Rust—no Python or `pre-commit` framework):

```sh
git config core.hooksPath .githooks
```

On every commit, `.githooks/pre-commit` runs:

1. `cargo fmt --all --check`
2. Strict Clippy (`-D warnings`): full workspace when `pkg-config --exists 'gtk4 >= 4.14' 'libadwaita-1 >= 1.7'` succeeds, or portable crates (`deepwork-core`, `deepwork-daemon`, `deepwork-semantic`) with a warning when GTK4/libadwaita dev libraries are absent.
3. ASCII-only check on staged `.github/scripts/*.ps1` files (plus PowerShell AST parsing, and `.github/scripts/test-windows-e2e-defender.ps1` when `.github/scripts/windows-e2e.ps1` or `.github/scripts/test-windows-e2e-defender.ps1` is staged, when `pwsh` is installed).
4. Optional validators when relevant files are staged (`desktop-file-validate` for `data/*.desktop`, `appstreamcli` for `data/*.metainfo.xml`, `cargo-deny` for `Cargo.toml`/`Cargo.lock`/`deny.toml`, `shellcheck` for `.githooks/pre-commit`, `install.sh`, `uninstall.sh`, `.github/scripts/*.sh`, `packaging/arch/*.sh`, and `packaging/linux/*.sh`, `actionlint` for `.github/workflows/*.yml`, `python3 -m py_compile` for `.github/scripts/*.py`, `python3 .github/scripts/validate_branch_ruleset.py` requiring `python3` + `PyYAML`/`python-yaml` when `.github/rulesets/main.json`, `.github/workflows/ci.yml`, `.github/workflows/codeql.yml`, or `.github/scripts/validate_branch_ruleset.py` is staged, `python3 .github/scripts/check_workflow_containers.py` when `.github/workflows/*.yml` or `.github/scripts/check_workflow_containers.py` is staged, and `namcap` via `.github/scripts/lint-arch-package.sh` when `packaging/arch/PKGBUILD`, `packaging/arch/deepwork.install`, or `.github/scripts/lint-arch-package.sh` is staged), printing a clear warning if a tool or dependency is absent.

## Local CI Checks (Raw Commands)

Run the exact checks enforced by `.github/workflows/ci.yml` before pushing or opening a pull request.

### Full Linux Workspace (requires GTK4 >= 4.14 and libadwaita >= 1.7)

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The tests of the windows need a display. Without one they pass without testing anything, so CI runs them on GTK's Broadway display, which nobody sees (needs `gtk4-broadwayd`, `dbus-run-session`, a font, and `adwaita-icon-theme`). There, they fail if the display is missing:

```sh
.github/scripts/with-display.sh cargo test --workspace --locked
```

CI then uses the whole app at random, together with a sandboxed service, to find what makes it crash (`crates/gui/src/tests/monkey.rs`). It prints each step before it does it. The same seed does about the same things again (the clock and the service have a say, too):

```sh
.github/scripts/with-display.sh .github/scripts/gui-monkey.sh 60 1 2 3    # seconds, then a seed for each run
```

### Portable Crates (Windows or Linux without GTK4/libadwaita dev libraries)

```sh
cargo fmt --all --check
cargo clippy -p deepwork-core -p deepwork-daemon -p deepwork-semantic --all-targets --locked -- -D warnings
cargo test -p deepwork-core -p deepwork-daemon -p deepwork-semantic --locked
```

### Windows GUI (MSYS2 `UCRT64`)

Run from an MSYS2 `UCRT64` shell (with `cc:p pkgconf:p rust:p gtk4:p libadwaita:p librsvg:p adwaita-icon-theme:p` installed via `pacboy`). CI sets `CARGO_TARGET_DIR=target-gnu` to keep MSYS2 GNU build artifacts separate from MSVC `target/`:

```sh
cargo clippy --locked -p deepwork --all-targets -- -D warnings
cargo test --locked -p deepwork
.github/scripts/gui-monkey.sh 60 1 2 3    # uses the app at random, with its windows on the screen
```

### Dependency Policy (`deny.toml`)

Checks security advisories, GPL-3.0-or-later compatible licenses, banned crates/wildcards, and dependency sources:

```sh
cargo deny check advisories licenses sources bans
```

### PowerShell Script Validation (`.github/scripts/*.ps1`)

Windows PowerShell 5.1 reads UTF-8 files without a BOM as ANSI, so all `.github/scripts/*.ps1` files must be ASCII-only and free of syntax errors.

With PowerShell (`pwsh`, matches `.github/workflows/ci.yml` AST + ASCII check):

```powershell
$bad = $false
foreach ($f in Get-ChildItem .github/scripts/*.ps1) {
  $errors = $null
  [System.Management.Automation.Language.Parser]::ParseFile($f.FullName, [ref]$null, [ref]$errors) | Out-Null
  foreach ($e in $errors) { Write-Host "$($f.Name):$($e.Extent.StartLineNumber): $($e.Message)"; $bad = $true }
  # Windows PowerShell 5.1 reads scripts without a BOM as ANSI.
  if ((Get-Content $f -Raw -Encoding UTF8) -match '[^\x00-\x7F]') {
    Write-Host "$($f.Name): use ASCII only (Windows PowerShell misreads other characters)"; $bad = $true
  }
}
if ($bad) { exit 1 }
```

POSIX `sh` ASCII-only check (works without `pwsh`):

```sh
for f in .github/scripts/*.ps1; do
  [ -e "$f" ] || continue
  if [ "$(LC_ALL=C tr -d '\000-\177' < "$f" | wc -c)" -gt 0 ]; then
    echo "$f: use ASCII only (Windows PowerShell misreads other characters)" >&2
    exit 1
  fi
done
```

Run the Windows E2E Defender fallback and stop-block unit tests (cross-platform with `pwsh` on Windows, Linux, and macOS; matches `.github/workflows/ci.yml` `portable` job):

```sh
pwsh -NoProfile -File .github/scripts/test-windows-e2e-defender.ps1
pwsh -NoProfile -File .github/scripts/test-windows-e2e-stop-block.ps1
```

### Browser Extension (`extension/`)

Requires Node.js (matches the `.github/workflows/ci.yml` `portable` job):

```sh
node --test extension/tests/*.test.mjs
```

### Linux Desktop Metadata (`data/`)

```sh
desktop-file-validate data/*.desktop
appstreamcli validate --no-net data/*.metainfo.xml
```

### Shell, Workflow, Python, and Branch Ruleset Lints

Run the script, workflow, and branch ruleset checks enforced by the `check` job in `.github/workflows/ci.yml` (installing `shellcheck` alongside `actionlint` also lints inline `run:` blocks inside `.github/workflows/*.yml`; `validate_branch_ruleset.py` requires `python3` and `PyYAML` / `python-yaml`):

```sh
shellcheck .githooks/pre-commit install.sh uninstall.sh .github/scripts/*.sh packaging/arch/*.sh packaging/linux/*.sh
actionlint .github/workflows/*.yml
python3 -m py_compile .github/scripts/*.py
python3 .github/scripts/validate_branch_ruleset.py
python3 .github/scripts/check_workflow_containers.py
```

## Optional `justfile` Wrapper

If [`just`](https://github.com/casey/just) is installed, the root `justfile` provides recipes matching the commands above:

- `just fmt` — format check
- `just clippy` / `just clippy-portable` — strict Clippy (full workspace / portable crates)
- `just test` / `just test-portable` — tests (full workspace / portable crates)
- `just test-gui` / `just monkey` — all tests on a display that nobody sees / use the app at random for a minute (Linux)
- `just deny` — `cargo-deny` check
- `just check-ps1` — `.github/scripts/*.ps1` ASCII and AST check
- `just test-ps1` — Windows E2E Defender fallback unit test and stop-block helper test (`.github/scripts/test-windows-e2e-defender.ps1` and `.github/scripts/test-windows-e2e-stop-block.ps1`, cross-platform with `pwsh`)
- `just test-extension` — browser extension tests (`node --test extension/tests/*.test.mjs`, when `node` is installed)
- `just check-linux-meta` — `desktop-file-validate` and `appstreamcli`
- `just shellcheck` — `shellcheck` across `.githooks/pre-commit` and repository shell scripts
- `just actionlint` — `actionlint` across `.github/workflows/*.yml`
- `just check-py` — `python3 -m py_compile` across `.github/scripts/*.py` (using a temporary `PYTHONPYCACHEPREFIX`)
- `just check-ruleset` — validate `.github/rulesets/main.json` against `.github/workflows/ci.yml` and `.github/workflows/codeql.yml` (requires `python3` and `PyYAML` / `python-yaml`)
- `just check-containers` — verify all `.github/workflows/*.yml` `container:` images are pinned to `@sha256:` digests
- `just namcap` — optional `namcap` lint of `packaging/arch/PKGBUILD` when `namcap` is installed
- `just lint-scripts` — `shellcheck`, `actionlint`, `check-py`, `check-ruleset`, `check-containers`, `namcap`
- `just check-portable` — `fmt`, `clippy-portable`, `test-portable`, `check-ps1`, `test-ps1`, `test-extension`
- `just check-all` — full local CI suite (`fmt`, `clippy`, `test`, `deny`, `check-ps1`, `test-ps1`, `test-extension`, `check-linux-meta`, `lint-scripts`)

## Linux Packaging and Package Lints

`.github/workflows/ci.yml`, `.github/workflows/release.yml`, and `.github/workflows/pacman.yml` validate generated Linux packages before publishing.

Build the Linux packages locally (produces `.tar.gz`, `.deb`, `.rpm`, and debug symbols in `dist/`):

```bash
cargo build --release --locked
.github/scripts/package-linux.sh target/release dist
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

Validate the Arch Linux `PKGBUILD` template (requires `namcap`):

```bash
.github/scripts/lint-arch-package.sh packaging/arch/PKGBUILD
```

Build and validate the Arch Linux package (requires an unprivileged user on Arch Linux with `base-devel` and `namcap`):

```bash
.github/scripts/package-arch.sh dist/deepwork-*-linux-x86_64.tar.gz dist/arch
.github/scripts/lint-arch-package.sh dist/arch/*.pkg.tar.zst
```

## Workflow Guardrails

- Keep all third-party GitHub Actions pinned to full commit SHAs.
- Pin every `container:` image across `.github/workflows/*.yml` to an immutable `@sha256:` digest (`<image>:<tag>@sha256:<digest>` for standalone jobs, or separate `image` and `digest` matrix keys with `container: ${{ matrix.image }}@${{ matrix.digest }}` and an explicit job `name:` when required status check names must stay stable). Verify locally with `python3 .github/scripts/check_workflow_containers.py` (or `just check-containers`); digests are refreshed weekly and on demand by `.github/workflows/refresh-containers.yml` (`.github/scripts/refresh_workflow_containers.py`).
- `.github/workflows/refresh-containers.yml` authenticates pushes under `.github/workflows/` and pull request creation with a repository-scoped GitHub App installation token (via `actions/create-github-app-token`) rather than `GITHUB_TOKEN`, so workflow edits are permitted and opened PRs trigger `.github/workflows/ci.yml` and `.github/workflows/codeql.yml`. Install a GitHub App on the repository with repository permissions `Contents: Read and write`, `Pull requests: Read and write`, and `Workflows: Read and write`, then configure repository variable `CONTAINER_REFRESH_APP_ID` (App ID or Client ID) and repository secret `CONTAINER_REFRESH_APP_PRIVATE_KEY` (PEM private key). To refresh digests manually without the workflow, run `python3 .github/scripts/refresh_workflow_containers.py` followed by `python3 .github/scripts/check_workflow_containers.py`.
- Keep `.github/workflows/release.yml` concurrency set to `cancel-in-progress: false` so an in-flight tag release is never cancelled mid-publish.
- Keep full release optimization settings in `.github/workflows/release.yml` (do not copy CI's `CARGO_PROFILE_RELEASE_LTO: "off"` / `CARGO_PROFILE_RELEASE_OPT_LEVEL: "1"` overrides).
- Keep workflow-level `permissions: { contents: read }` and scope write permissions only to the specific job that requires them.
- Set `persist-credentials: false` on `actions/checkout` steps unless a job explicitly pushes to Git.
- Protect `main` via the GitHub branch ruleset in `.github/rulesets/main.json` (`deletion`, `non_fast_forward`, and `required_status_checks` with `strict_required_status_checks_policy: true`) and repository setting `allow_update_branch: true`. Apply changes manually as a repository administrator with `.github/scripts/configure-branch-ruleset.sh` (which runs `python3 .github/scripts/validate_branch_ruleset.py` before `--dry-run` output or GitHub API calls). Verify live branch rules read-only at any time with `.github/scripts/configure-branch-ruleset.sh --verify`; `.github/workflows/verify-branch-ruleset.yml` runs this drift check weekly and via `workflow_dispatch` using the default read-only `GITHUB_TOKEN`. Pull requests must include the latest `main` commit and pass all required CI and CodeQL checks before merging; stale branches can be updated from the GitHub pull request page.
- Required status checks on `main` must match the exact GitHub Actions check run names reported by `.github/workflows/ci.yml` and `.github/workflows/codeql.yml`: `check`, `dependencies`, `portable (windows-latest)`, `windows-gui-check`, `windows-app (x64, windows-latest, UCRT64)`, `windows-app (arm64, windows-11-arm, CLANGARM64)`, `linux-packages`, `linux-package-test (debian:trixie, *.deb)`, `linux-package-test (fedora:42, *.rpm)`, `linux-package-test (archlinux:latest, *.pkg.tar.zst)`, `linux-newest`, `Analyze (actions)`, and `Analyze (rust)`. Parity is enforced automatically by `python3 .github/scripts/validate_branch_ruleset.py` (in the CI `check` job, `just check-ruleset`, `.githooks/pre-commit`, and `.github/scripts/configure-branch-ruleset.sh`). If a job or matrix entry in `.github/workflows/ci.yml` or `.github/workflows/codeql.yml` is renamed, update `.github/rulesets/main.json` and re-run `.github/scripts/configure-branch-ruleset.sh` in tandem so pull requests never hang waiting for missing statuses.

## Windows End-to-End Tests

`.github/scripts/windows-e2e.ps1` exercises the Windows installer, service, CLI, app blocking, Defender scan, GUI screenshots, update flow, uninstall flow, and the update from the latest published release (downloaded from GitHub). It must be run from an **elevated (Administrator) PowerShell** session on Windows against a built installer (`*-setup.exe` produced by `.github/scripts/package-windows.ps1`).

### Fast mode (matches normal pull request CI)

Skips slow checks (Microsoft Defender custom scan and informational FPS logging) on pull requests that do not modify `.github/scripts/windows-e2e.ps1` or `.github/workflows/ci.yml`:

```powershell
./.github/scripts/windows-e2e.ps1 -Setup dist\deepwork-windows-x64-setup.exe -Fast
```

### Full mode (matches `main` push, release CI, and CI/E2E script pull requests)

Runs the full suite including the Microsoft Defender custom scan (falling back to `MpCmdRun.exe` if `Start-MpScan` fails, e.g. on `windows-11-arm`) and FPS logging. Pull requests that modify `.github/scripts/windows-e2e.ps1` or `.github/workflows/ci.yml` automatically run in full mode so Defender scan changes are exercised before merge:

```powershell
./.github/scripts/windows-e2e.ps1 -Setup dist\deepwork-windows-x64-setup.exe
```

If you have a pre-built Win32 window helper (`windowed.exe` compiled from `.github/scripts/windowed.c`), pass `-WindowedExe <path>` to skip compiling the temporary `.NET` helper.

### Local GUI screenshot capture

To capture multiple pages from a single `deepwork` launch (matching `windows-e2e.ps1`), set `DEEPWORK_DEBUG_PAGES` to a comma-separated list of page names and `DEEPWORK_DEBUG_SHOT` to the output directory (`DEEPWORK_DEBUG_PAGE` with a file path in `DEEPWORK_DEBUG_SHOT` remains supported for single-page captures):

```powershell
$env:DEEPWORK_DEBUG_PAGES = 'focus,coach,freeze,stats,settings'
$env:DEEPWORK_DEBUG_SHOT = "$env:TEMP\deepwork-shots"
$env:DEEPWORK_DEBUG_SIZE = '1000x760'
& "$env:ProgramFiles\DeepWork\deepwork.exe"
```

### Defender fallback unit test (matches `portable` CI job)

Verifies `Wait-DefenderReady`, `Start-MpScan` fallback, transient RPC retries, and immediate threat failure handling without requiring Administrator elevation:

```powershell
./.github/scripts/test-windows-e2e-defender.ps1
```

## Repository Conventions

- Put unit tests in a sibling `tests.rs` file or `tests/` directory (`#[cfg(test)] mod tests;`), not inline. CodeQL (`.github/workflows/codeql.yml`) skips `tests.rs` files and `tests/` directories.
- Never weaken or disable Clippy lints, `deny.toml` policies, or CI checks to make local checks pass.
