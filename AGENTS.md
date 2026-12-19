# Repository Agent Instructions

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

## Windows End-to-End Tests

`.github/scripts/windows-e2e.ps1` exercises the Windows installer, service, CLI, app blocking, Defender scan, GUI screenshots, update flow, and uninstall flow. It must be run from an **elevated (Administrator) PowerShell** session on Windows against a built installer (`*-setup.exe` produced by `.github/scripts/package-windows.ps1`).

### Fast mode (matches pull request CI)

Skips slow checks (Microsoft Defender custom scan and informational FPS logging):

```powershell
./.github/scripts/windows-e2e.ps1 -Setup dist\deepwork-windows-x64-setup.exe -Fast
```

### Full mode (matches `main` push and release CI)

Runs the full suite including the Microsoft Defender custom scan (falling back to `MpCmdRun.exe` if the `Start-MpScan` WMI provider fails, e.g. on `windows-11-arm`) and FPS logging:

```powershell
./.github/scripts/windows-e2e.ps1 -Setup dist\deepwork-windows-x64-setup.exe
```

If you have a pre-built Win32 window helper (`windowed.exe` compiled from `.github/scripts/windowed.c`), pass `-WindowedExe <path>` to skip compiling the temporary `.NET` helper.

## PowerShell Script Verification

Before pushing edits to any `.github/scripts/*.ps1` file, run the same PowerShell AST parser and ASCII-only check enforced by `.github/workflows/ci.yml`:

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
