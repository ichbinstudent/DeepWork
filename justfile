# Local task runner mirroring .github/workflows/ci.yml.
# Every recipe runs under POSIX sh with strict mode (`set -eu`).
# `just` is optional: AGENTS.md lists the exact underlying commands directly.

set shell := ["sh", "-eu", "-c"]

# List available recipes
default:
    @just --list

# Check Rust formatting across the workspace (ci.yml: check -> Format)
fmt:
    cargo fmt --all --check

# Run strict Clippy across all workspace crates including GUI (ci.yml: check -> Clippy)
clippy:
    cargo clippy --workspace --all-targets --locked -- -D warnings

# Run strict Clippy on portable crates without GTK4/libadwaita (ci.yml: portable -> Clippy)
clippy-portable:
    cargo clippy -p deepwork-core -p deepwork-daemon -p deepwork-semantic --all-targets --locked -- -D warnings

# Run all workspace tests including GUI (ci.yml: check -> Test)
test:
    cargo test --workspace --locked

# Run all tests, those of the windows on a display that nobody sees (ci.yml: check -> Test)
test-gui:
    .github/scripts/with-display.sh cargo test --workspace --locked

# Use the app at random for a minute, to find what makes it crash (ci.yml: check -> Use the app at random)
monkey *seeds="1 2 3":
    .github/scripts/with-display.sh .github/scripts/gui-monkey.sh 60 {{seeds}}

# Run portable crate tests without GTK4/libadwaita (ci.yml: portable -> Test)
test-portable:
    cargo test -p deepwork-core -p deepwork-daemon -p deepwork-semantic --locked

# Check dependency advisories, licenses, sources, and bans (ci.yml: dependencies)
deny:
    cargo deny check advisories licenses sources bans

# Validate .github/scripts/*.ps1 for ASCII-only bytes and PowerShell AST syntax (ci.yml: portable)
check-ps1:
    #!/bin/sh
    set -eu
    bad=0
    for f in .github/scripts/*.ps1; do
        [ -e "$f" ] || continue
        non_ascii=$(LC_ALL=C tr -d '\000-\177' < "$f" | wc -c)
        if [ "$non_ascii" -gt 0 ]; then
            echo "$f: use ASCII only (Windows PowerShell misreads other characters)" >&2
            bad=1
        fi
    done
    if [ "$bad" -ne 0 ]; then
        exit 1
    fi
    if command -v pwsh >/dev/null 2>&1; then
        pwsh -NoProfile -Command '
            $bad = $false
            foreach ($f in Get-ChildItem .github/scripts/*.ps1) {
                $errors = $null
                [System.Management.Automation.Language.Parser]::ParseFile($f.FullName, [ref]$null, [ref]$errors) | Out-Null
                foreach ($e in $errors) { Write-Host "$($f.Name):$($e.Extent.StartLineNumber): $($e.Message)"; $bad = $true }
                if ((Get-Content $f -Raw -Encoding UTF8) -match "[^\x00-\x7F]") {
                    Write-Host "$($f.Name): use ASCII only (Windows PowerShell misreads other characters)"; $bad = $true
                }
            }
            if ($bad) { exit 1 }
        '
    else
        echo "warning: 'pwsh' not installed; skipping PowerShell AST syntax check (ASCII check passed)." >&2
    fi

# Run the Windows E2E PowerShell unit tests (ci.yml: portable; works on Windows, Linux, and macOS with pwsh)
test-ps1:
    #!/bin/sh
    set -eu
    if command -v pwsh >/dev/null 2>&1; then
        pwsh -NoProfile -File .github/scripts/test-windows-e2e-defender.ps1
        pwsh -NoProfile -File .github/scripts/test-windows-e2e-stop-block.ps1
    else
        echo "warning: 'pwsh' not installed; skipping Windows E2E PowerShell unit tests." >&2
    fi

# Run the browser extension tests when Node.js is installed (ci.yml: portable -> Test the browser extension)
test-extension:
    #!/bin/sh
    set -eu
    if command -v node >/dev/null 2>&1; then
        node --test extension/tests/*.test.mjs
    else
        echo "warning: 'node' not installed; skipping browser extension tests." >&2
    fi

# Validate Linux desktop entry and AppStream metadata (ci.yml: linux-packages -> Lint)
check-linux-meta:
    desktop-file-validate data/*.desktop
    appstreamcli validate --no-net data/*.metainfo.xml

# Lint repository shell scripts (ci.yml: check -> Lint shell scripts)
shellcheck:
    shellcheck .githooks/pre-commit install.sh uninstall.sh .github/scripts/*.sh packaging/arch/*.sh packaging/linux/*.sh

# Lint GitHub Actions workflows (ci.yml: check -> Lint workflows)
actionlint:
    actionlint .github/workflows/*.yml

# Syntax-check Python helper scripts without leaving __pycache__ in the working tree (ci.yml: check -> Check Python scripts)
check-py:
    #!/bin/sh
    set -eu
    tmp_cache=$(mktemp -d)
    trap 'rm -rf "$tmp_cache"' EXIT HUP INT TERM
    PYTHONPYCACHEPREFIX="$tmp_cache" python3 -m py_compile .github/scripts/*.py

# Validate .github/rulesets/main.json against .github/workflows/ci.yml and .github/workflows/codeql.yml (ci.yml: check -> Validate branch ruleset)
check-ruleset:
    python3 .github/scripts/validate_branch_ruleset.py

# Verify all workflow container images are pinned by @sha256 digest (ci.yml: check -> Check workflow container pins)
check-containers:
    python3 .github/scripts/check_workflow_containers.py

# Lint Arch Linux PKGBUILD template with namcap when installed (ci.yml: check -> Lint Arch PKGBUILD)
namcap:
    #!/bin/sh
    set -eu
    if command -v namcap >/dev/null 2>&1; then
        .github/scripts/lint-arch-package.sh packaging/arch/PKGBUILD
    else
        echo "warning: 'namcap' not installed; skipping Arch PKGBUILD lint." >&2
    fi

# Run all shell, workflow, Python, branch ruleset, container pin, and Arch PKGBUILD lints (ci.yml: check)
lint-scripts: shellcheck actionlint check-py check-ruleset check-containers namcap

# Run the portable check suite (no GTK4/libadwaita, cargo-deny, or Linux metadata tools required)
check-portable: fmt clippy-portable test-portable check-ps1 test-ps1 test-extension

# Run the full local CI suite
check-all: fmt clippy test deny check-ps1 test-ps1 test-extension check-linux-meta lint-scripts
