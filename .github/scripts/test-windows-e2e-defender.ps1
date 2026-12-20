# Lightweight unit check for Invoke-DefenderScan in .github/scripts/windows-e2e.ps1.
# Verifies that PowerShell 7 WinPSCompatSession errors (RemoteException and
# ActionPreferenceStopException) trigger the MpCmdRun.exe fallback and that
# non-zero MpCmdRun.exe exit codes still fail the scan check.
$ErrorActionPreference = 'Stop'

$scriptPath = Join-Path $PSScriptRoot 'windows-e2e.ps1'
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$null, [ref]$parseErrors)
if ($parseErrors -and $parseErrors.Count -gt 0) {
    throw "Failed to parse ${scriptPath}: $($parseErrors[0].Message)"
}

$fnAst = $ast.Find({
    param($node)
    $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq 'Invoke-DefenderScan'
}, $true)
if (-not $fnAst) {
    throw "Invoke-DefenderScan not found in $scriptPath"
}

. ([scriptblock]::Create($fnAst.Extent.Text))

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("deepwork-defender-test-" + [guid]::NewGuid().ToString('N'))
$origProgramData = $env:ProgramData
$origProgramFiles = $env:ProgramFiles
$origMockLog = $env:DEEPWORK_MOCK_MP_LOG
$origMockExit = $env:DEEPWORK_MOCK_MP_EXIT

try {
    $platformDir = Join-Path $tmp 'Microsoft' 'Windows Defender' 'Platform' '1.0.0.0'
    New-Item -ItemType Directory -Force $platformDir | Out-Null
    $mockExe = Join-Path $platformDir 'MpCmdRun.exe'

    if ($IsWindows) {
        $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        if (Test-Path $csc) {
            $csPath = Join-Path $tmp 'mock_mp.cs'
            @"
using System;
using System.IO;
static class Program {
    static int Main(string[] args) {
        var log = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_LOG");
        if (!string.IsNullOrEmpty(log)) {
            File.WriteAllLines(log, args);
        }
        var code = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_EXIT");
        return string.IsNullOrEmpty(code) ? 0 : int.Parse(code);
    }
}
"@ | Set-Content -Path $csPath -Encoding ASCII
            & $csc /nologo /target:exe "/out:$mockExe" $csPath
            if ($LASTEXITCODE -ne 0) { throw "csc.exe failed ($LASTEXITCODE)" }
        } else {
            $rsPath = Join-Path $tmp 'mock_mp.rs'
            @"
fn main() {
    if let Ok(log) = std::env::var("DEEPWORK_MOCK_MP_LOG") {
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::fs::write(log, args.join("\n")).unwrap();
    }
    let code: i32 = std::env::var("DEEPWORK_MOCK_MP_EXIT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    std::process::exit(code);
}
"@ | Set-Content -Path $rsPath -Encoding ASCII
            & rustc -O $rsPath -o $mockExe
            if ($LASTEXITCODE -ne 0) { throw "rustc failed ($LASTEXITCODE)" }
        }
    } else {
        @"
#!/bin/sh
if [ -n "`$DEEPWORK_MOCK_MP_LOG" ]; then
    printf '%s\n' "`$@" > "`$DEEPWORK_MOCK_MP_LOG"
fi
exit `${DEEPWORK_MOCK_MP_EXIT:-0}
"@ | Set-Content -Path $mockExe -Encoding ASCII
        chmod +x $mockExe
        if ($LASTEXITCODE -ne 0) { throw "chmod failed ($LASTEXITCODE)" }
    }

    $env:ProgramData = $tmp
    $env:ProgramFiles = Join-Path $tmp 'ProgramFiles'
    $logFile = Join-Path $tmp 'mp-args.txt'
    $env:DEEPWORK_MOCK_MP_LOG = $logFile
    $scanTarget = Join-Path $tmp 'DeepWork'

    $script:checkResults = [System.Collections.Generic.List[object]]::new()
    function Check([bool]$ok, [string]$what) {
        $script:checkResults.Add([pscustomobject]@{ Ok = $ok; What = $what })
        if (-not $ok) {
            throw "CHECK_FAILED: $what"
        }
    }

    # Case 1: Start-MpScan throws RemoteException (WinPSCompatSession provider load failure).
    function Start-MpScan {
        [CmdletBinding()]
        param([string]$ScanType, [string]$ScanPath)
        throw [System.Management.Automation.RemoteException]::new('Provider load failure')
    }

    Remove-Item $logFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '0'
    $script:checkResults.Clear()
    Invoke-DefenderScan $scanTarget

    if (-not (Test-Path $logFile)) {
        throw 'Case 1 failed: MpCmdRun.exe was not invoked after RemoteException'
    }
    $gotArgs = @(Get-Content $logFile)
    $expectedArgs = @('-Scan', '-ScanType', '3', '-File', $scanTarget)
    if (($gotArgs -join '|') -ne ($expectedArgs -join '|')) {
        throw "Case 1 failed: unexpected MpCmdRun.exe args: $($gotArgs -join ' ')"
    }
    Write-Host 'ok: RemoteException triggers MpCmdRun.exe fallback'

    # Case 2: Start-MpScan emits a non-terminating error (converted to ActionPreferenceStopException).
    function Start-MpScan {
        [CmdletBinding()]
        param([string]$ScanType, [string]$ScanPath)
        Write-Error 'Provider load failure'
    }

    Remove-Item $logFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '0'
    $script:checkResults.Clear()
    Invoke-DefenderScan $scanTarget

    if (-not (Test-Path $logFile)) {
        throw 'Case 2 failed: MpCmdRun.exe was not invoked after non-terminating Start-MpScan error'
    }
    Write-Host 'ok: non-terminating Start-MpScan error triggers MpCmdRun.exe fallback'

    # Case 3: MpCmdRun.exe detects a threat (exit code 2) and must fail Check.
    Remove-Item $logFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '2'
    $script:checkResults.Clear()
    $failedAsExpected = $false
    try {
        Invoke-DefenderScan $scanTarget
    } catch {
        if ($_.Exception.Message -match 'CHECK_FAILED:.*exit 2') {
            $failedAsExpected = $true
        } else {
            throw
        }
    }
    if (-not $failedAsExpected) {
        throw 'Case 3 failed: non-zero MpCmdRun.exe exit code did not fail Check'
    }
    # Case 3 intentionally triggers a non-zero native exit code (2). Reset
    # $global:LASTEXITCODE so callers like GitHub Actions' `shell: pwsh`
    # wrapper (`if (Test-Path variable:\LASTEXITCODE) { exit $LASTEXITCODE }`)
    # do not treat the expected mock exit code as a step failure.
    $global:LASTEXITCODE = 0
    Write-Host 'ok: non-zero MpCmdRun.exe exit code fails scan check'
} finally {
    $env:ProgramData = $origProgramData
    $env:ProgramFiles = $origProgramFiles
    $env:DEEPWORK_MOCK_MP_LOG = $origMockLog
    $env:DEEPWORK_MOCK_MP_EXIT = $origMockExit
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
