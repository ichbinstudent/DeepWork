# Repository Agent Instructions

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
