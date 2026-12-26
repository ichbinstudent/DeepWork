# Run the MSYS2 GTK app build/bundle/helper track and the MSVC deepwork-daemon
# and deepwork-semantic build track concurrently on the same Windows runner with isolated Cargo homes
# and target directories.
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch,
    [int]$CargoBuildJobs = 2
)
$ErrorActionPreference = 'Stop'

$tempDir = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }
$runId = [guid]::NewGuid().ToString('N')
$msysScript = Join-Path $tempDir "msys2-build-$runId.sh"
$msvcScript = Join-Path $tempDir "msvc-build-$runId.ps1"
$msysOut = Join-Path $tempDir "msys2-build-$runId.stdout.log"
$msysErr = Join-Path $tempDir "msys2-build-$runId.stderr.log"
$msvcOut = Join-Path $tempDir "msvc-build-$runId.stdout.log"
$msvcErr = Join-Path $tempDir "msvc-build-$runId.stderr.log"

function Write-SectionLog([string]$Title, [string]$OutPath, [string]$ErrPath) {
    Write-Host "========================================================================"
    Write-Host $Title
    Write-Host "========================================================================"
    if (Test-Path -Path $OutPath -PathType Leaf) {
        $stdout = Get-Content -Path $OutPath -Raw -ErrorAction SilentlyContinue
        if ($stdout) {
            Write-Host "--- stdout ---"
            Write-Host $stdout.TrimEnd("`r", "`n")
        }
    }
    if (Test-Path -Path $ErrPath -PathType Leaf) {
        $stderr = Get-Content -Path $ErrPath -Raw -ErrorAction SilentlyContinue
        if ($stderr) {
            Write-Host "--- stderr ---"
            Write-Host $stderr.TrimEnd("`r", "`n")
        }
    }
}

$msysContent = @"
#!/usr/bin/env bash
set -euo pipefail
export CARGO_TARGET_DIR=target-gnu
export CARGO_HOME="`${GITHUB_WORKSPACE:-`$(cygpath -w "`$(pwd)")}/.cargo-gnu"
export CARGO_BUILD_JOBS=$CargoBuildJobs

echo "[msys2] Building deepwork (CARGO_BUILD_JOBS=`$CARGO_BUILD_JOBS)..."
cargo build --release --locked -p deepwork

echo "[msys2] Bundling deepwork into app-bundle..."
.github/scripts/bundle-windows-app.sh app-bundle

echo "[msys2] Building windowed.exe helper..."
# Native Win32 helper for windows-e2e.ps1 (avoids 30s emulated .NET compile on ARM64).
cc -O2 -mwindows .github/scripts/windowed.c -o "`$(cygpath -u "`$RUNNER_TEMP")/windowed.exe" -luser32 -lshell32 -lkernel32
echo "[msys2] Done."
"@ -replace "`r`n", "`n"

$msvcContent = @"
`$ErrorActionPreference = 'Stop'
Remove-Item Env:CARGO_TARGET_DIR, Env:CARGO_HOME -ErrorAction SilentlyContinue
`$env:CARGO_BUILD_JOBS = '$CargoBuildJobs'

if (-not (Get-Command rustup -ErrorAction SilentlyContinue)) {
    `$rustupVersion = '1.29.3'
    `$rustupChecksums = @{
        x86_64  = '38027d51d69a5d05493627a0634dbea52d6cd793c8f072d2373d3f4163eec7db'
        aarch64 = '407e0d72f81d26a01f9d032b8317908cbb2917ba22765474b682b41390792ad9'
    }
    `$rustArch = if ('$Arch' -eq 'arm64') { 'aarch64' } else { 'x86_64' }
    `$url = "https://static.rust-lang.org/rustup/archive/`$rustupVersion/`$rustArch-pc-windows-msvc/rustup-init.exe"
    `$installer = Join-Path `$env:RUNNER_TEMP 'rustup-init.exe'
    try {
        `$maxAttempts = 3
        `$delaySeconds = 2
        for (`$attempt = 1; `$attempt -le `$maxAttempts; `$attempt++) {
            try {
                Invoke-WebRequest -Uri `$url -OutFile `$installer -TimeoutSec 120
                break
            } catch {
                Remove-Item -Force `$installer -ErrorAction SilentlyContinue
                if (`$attempt -eq `$maxAttempts) { throw }
                Write-Warning "Download attempt `$attempt/`$maxAttempts failed for `${url}: `$(`$_.Exception.Message). Retrying in `${delaySeconds}s..."
                Start-Sleep -Seconds `$delaySeconds
                `$delaySeconds *= 2
            }
        }
        `$hash = (Get-FileHash `$installer -Algorithm SHA256).Hash
        if (`$hash -ne `$rustupChecksums[`$rustArch]) {
            throw "`$url has the wrong checksum: `$hash"
        }
        & `$installer -y --profile minimal --default-toolchain none
        if (`$LASTEXITCODE -ne 0) { throw "rustup-init.exe failed (`$LASTEXITCODE)" }
    } finally {
        Remove-Item -Force `$installer -ErrorAction SilentlyContinue
    }
    `$env:PATH = "`$env:USERPROFILE\.cargo\bin;`$env:PATH"
    if (`$env:GITHUB_PATH) {
        "`$env:USERPROFILE\.cargo\bin" >> `$env:GITHUB_PATH
    }
}

Write-Host "[msvc] Installing pinned Rust toolchain..."
rustup toolchain install
if (`$LASTEXITCODE -ne 0) { throw "rustup toolchain install failed (`$LASTEXITCODE)" }

Write-Host "[msvc] Building deepwork-daemon and deepwork-semantic (CARGO_BUILD_JOBS=`$env:CARGO_BUILD_JOBS)..."
cargo build --release --locked -p deepwork-daemon -p deepwork-semantic
if (`$LASTEXITCODE -ne 0) { throw "cargo build --release --locked -p deepwork-daemon -p deepwork-semantic failed (`$LASTEXITCODE)" }
Write-Host "[msvc] Done."
"@

$msysProc = $null
$msvcProc = $null

try {
    $utf8NoBom = [Text.UTF8Encoding]::new($false)
    [IO.File]::WriteAllText($msysScript, $msysContent, $utf8NoBom)
    [IO.File]::WriteAllText($msvcScript, $msvcContent, $utf8NoBom)

    $msys2Cmd = (Get-Command msys2.cmd -ErrorAction Stop).Source
    $pwshExe = (Get-Process -Id $PID).Path

    $msysArgs = "/d /c `"`"$msys2Cmd`" `"$msysScript`"`""
    $msvcArgs = @('-NoProfile', '-NonInteractive', '-File', $msvcScript)

    $sw = [Diagnostics.Stopwatch]::StartNew()
    $msysProc = Start-Process -FilePath 'cmd.exe' -ArgumentList $msysArgs `
        -NoNewWindow -PassThru -RedirectStandardOutput $msysOut -RedirectStandardError $msysErr
    $null = $msysProc.Handle

    $msvcProc = Start-Process -FilePath $pwshExe -ArgumentList $msvcArgs `
        -NoNewWindow -PassThru -RedirectStandardOutput $msvcOut -RedirectStandardError $msvcErr
    $null = $msvcProc.Handle

    $msysProc.WaitForExit()
    $msvcProc.WaitForExit()
    $sw.Stop()

    $msysExit = $msysProc.ExitCode
    $msvcExit = $msvcProc.ExitCode

    Write-SectionLog "MSYS2 track (app build, bundle, windowed.exe) [exit=$msysExit]" $msysOut $msysErr
    Write-SectionLog "MSVC track (Install Rust, deepwork-daemon build) [exit=$msvcExit]" $msvcOut $msvcErr
    Write-Host "Concurrent Windows build finished in $([Math]::Round($sw.Elapsed.TotalSeconds, 1))s (MSYS2 exit=$msysExit, MSVC exit=$msvcExit)."

    if ($msysExit -ne 0 -or $msvcExit -ne 0) {
        throw "Concurrent Windows build failed (MSYS2 exit=$msysExit, MSVC exit=$msvcExit)"
    }
} finally {
    foreach ($proc in @($msysProc, $msvcProc)) {
        if ($proc -and -not $proc.HasExited) {
            try { $proc.Kill($true) } catch { }
            try { $proc.WaitForExit() } catch { }
        }
    }
    Remove-Item -Force $msysScript, $msvcScript, $msysOut, $msysErr, $msvcOut, $msvcErr -ErrorAction SilentlyContinue
}
