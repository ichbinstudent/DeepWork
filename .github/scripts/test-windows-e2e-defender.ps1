# Lightweight unit check for Wait-DefenderReady and Invoke-DefenderScan in
# .github/scripts/windows-e2e.ps1. Verifies WinDefend readiness polling,
# PowerShell 7 WinPSCompatSession fallback (RemoteException and
# ActionPreferenceStopException), transient RPC retries, persistent RPC
# exhaustion with MpCmdRun.log output, and immediate failure on threat exit 2.
$ErrorActionPreference = 'Stop'

$scriptPath = Join-Path $PSScriptRoot 'windows-e2e.ps1'
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$null, [ref]$parseErrors)
if ($parseErrors -and $parseErrors.Count -gt 0) {
    throw "Failed to parse ${scriptPath}: $($parseErrors[0].Message)"
}

foreach ($fnName in @('Wait-DefenderReady', 'Invoke-DefenderScan')) {
    $fnAst = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $fnName
    }, $true)
    if (-not $fnAst) {
        throw "$fnName not found in $scriptPath"
    }
    . ([scriptblock]::Create($fnAst.Extent.Text))
}

# Case 0: Wait-DefenderReady starts a stopped WinDefend service and waits for Running.
& {
    $script:svcPolls = 0
    $script:startCalls = 0
    function Get-Service([string]$Name) {
        if ($Name -ne 'WinDefend') { throw "Unexpected service name: $Name" }
        $script:svcPolls++
        if ($script:svcPolls -eq 1) {
            return [pscustomobject]@{ Status = 'Stopped' }
        }
        return [pscustomobject]@{ Status = 'Running' }
    }
    function Start-Service([string]$Name) {
        if ($Name -ne 'WinDefend') { throw "Unexpected service name: $Name" }
        $script:startCalls++
    }
    function Start-Sleep([int]$Seconds) {}

    $ready = Wait-DefenderReady -TimeoutSeconds 5
    if (-not $ready) {
        throw 'Case 0 failed: Wait-DefenderReady did not return true once WinDefend became Running'
    }
    if ($script:startCalls -ne 1 -or $script:svcPolls -ne 2) {
        throw "Case 0 failed: expected 1 Start-Service and 2 Get-Service polls, got $($script:startCalls) and $($script:svcPolls)"
    }
    Write-Host 'ok: Wait-DefenderReady starts stopped WinDefend and waits until Running'
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("deepwork-defender-test-" + [guid]::NewGuid().ToString('N'))
$origProgramData = $env:ProgramData
$origProgramFiles = $env:ProgramFiles
$origTemp = $env:TEMP
$origMockLog = $env:DEEPWORK_MOCK_MP_LOG
$origMockCount = $env:DEEPWORK_MOCK_MP_COUNT
$origMockExit = $env:DEEPWORK_MOCK_MP_EXIT
$origMockOut = $env:DEEPWORK_MOCK_MP_OUT
$origMockFailUntil = $env:DEEPWORK_MOCK_MP_FAIL_UNTIL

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
        int count = 1;
        var countFile = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_COUNT");
        if (!string.IsNullOrEmpty(countFile)) {
            int prev = 0;
            if (File.Exists(countFile)) {
                int.TryParse(File.ReadAllText(countFile).Trim(), out prev);
            }
            count = prev + 1;
            File.WriteAllText(countFile, count.ToString());
        }
        var log = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_LOG");
        if (!string.IsNullOrEmpty(log)) {
            File.WriteAllLines(log, args);
        }
        int failUntil = 0;
        var failUntilStr = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_FAIL_UNTIL");
        if (!string.IsNullOrEmpty(failUntilStr)) {
            int.TryParse(failUntilStr, out failUntil);
        }
        if (failUntil > 0 && count > failUntil) {
            return 0;
        }
        var output = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_MP_OUT");
        if (!string.IsNullOrEmpty(output)) {
            Console.WriteLine(output);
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
    let mut count: i32 = 1;
    if let Ok(count_file) = std::env::var("DEEPWORK_MOCK_MP_COUNT") {
        let prev: i32 = std::fs::read_to_string(&count_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        count = prev + 1;
        std::fs::write(&count_file, count.to_string()).unwrap();
    }
    if let Ok(log) = std::env::var("DEEPWORK_MOCK_MP_LOG") {
        let args: Vec<String> = std::env::args().skip(1).collect();
        std::fs::write(log, args.join("\n")).unwrap();
    }
    let fail_until: i32 = std::env::var("DEEPWORK_MOCK_MP_FAIL_UNTIL")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    if fail_until > 0 && count > fail_until {
        std::process::exit(0);
    }
    if let Ok(output) = std::env::var("DEEPWORK_MOCK_MP_OUT") {
        if !output.is_empty() {
            println!("{}", output);
        }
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
count=1
if [ -n "`$DEEPWORK_MOCK_MP_COUNT" ]; then
    prev=0
    if [ -f "`$DEEPWORK_MOCK_MP_COUNT" ]; then
        prev=`$(cat "`$DEEPWORK_MOCK_MP_COUNT")
    fi
    count=`$((prev + 1))
    printf '%s' "`$count" > "`$DEEPWORK_MOCK_MP_COUNT"
fi
if [ -n "`$DEEPWORK_MOCK_MP_LOG" ]; then
    printf '%s\n' "`$@" > "`$DEEPWORK_MOCK_MP_LOG"
fi
fail_until=`${DEEPWORK_MOCK_MP_FAIL_UNTIL:-0}
if [ "`$fail_until" -gt 0 ] && [ "`$count" -gt "`$fail_until" ]; then
    exit 0
fi
if [ -n "`$DEEPWORK_MOCK_MP_OUT" ]; then
    printf '%s\n' "`$DEEPWORK_MOCK_MP_OUT"
fi
exit `${DEEPWORK_MOCK_MP_EXIT:-0}
"@ | Set-Content -Path $mockExe -Encoding ASCII
        chmod +x $mockExe
        if ($LASTEXITCODE -ne 0) { throw "chmod failed ($LASTEXITCODE)" }
    }

    $env:ProgramData = $tmp
    $env:ProgramFiles = Join-Path $tmp 'ProgramFiles'
    $env:TEMP = $tmp
    $logFile = Join-Path $tmp 'mp-args.txt'
    $countFile = Join-Path $tmp 'mp-count.txt'
    $env:DEEPWORK_MOCK_MP_LOG = $logFile
    $env:DEEPWORK_MOCK_MP_COUNT = $countFile
    $scanTarget = Join-Path $tmp 'DeepWork'

    # Stub Wait-DefenderReady for fast Invoke-DefenderScan unit tests.
    $script:waitReadyCalls = 0
    function Wait-DefenderReady([int]$TimeoutSeconds = 60) {
        $script:waitReadyCalls++
        return $true
    }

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

    Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '0'
    $env:DEEPWORK_MOCK_MP_OUT = ''
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = ''
    $script:waitReadyCalls = 0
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

    Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '0'
    $env:DEEPWORK_MOCK_MP_OUT = ''
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = ''
    $script:waitReadyCalls = 0
    $script:checkResults.Clear()
    Invoke-DefenderScan $scanTarget

    if (-not (Test-Path $logFile)) {
        throw 'Case 2 failed: MpCmdRun.exe was not invoked after non-terminating Start-MpScan error'
    }
    Write-Host 'ok: non-terminating Start-MpScan error triggers MpCmdRun.exe fallback'

    # Case 3: MpCmdRun.exe detects a threat (exit code 2 without RPC error) and must fail Check immediately without retrying.
    Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '2'
    $env:DEEPWORK_MOCK_MP_OUT = 'Scan finished. Threat detected.'
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = ''
    $script:waitReadyCalls = 0
    $script:checkResults.Clear()
    $failedAsExpected = $false
    try {
        Invoke-DefenderScan $scanTarget -RetryDelaysSeconds @(0, 0, 0)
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
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 1 -or $script:waitReadyCalls -ne 0) {
        throw "Case 3 failed: threat exit code 2 must not retry (got $calls calls, $($script:waitReadyCalls) waits)"
    }
    Write-Host 'ok: threat exit code 2 fails immediately without retrying'

    # Case 4: Transient 0x800106ba RPC error recovers on retry.
    Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
    $env:DEEPWORK_MOCK_MP_EXIT = '2'
    $env:DEEPWORK_MOCK_MP_OUT = '[Failed][0x800106ba] The RPC server is unavailable.'
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = '2'
    $script:waitReadyCalls = 0
    $script:checkResults.Clear()
    Invoke-DefenderScan $scanTarget -RetryDelaysSeconds @(0, 0, 0)

    $calls = [int](Get-Content $countFile)
    if ($calls -ne 3 -or $script:waitReadyCalls -ne 2) {
        throw "Case 4 failed: expected 3 MpCmdRun.exe attempts and 2 Wait-DefenderReady calls, got $calls and $($script:waitReadyCalls)"
    }
    Write-Host 'ok: transient 0x800106ba RPC error recovers on retry'

    # Case 5: Persistent 0x800106ba RPC error exhausts retries, logs MpCmdRun.log tail, and fails Check.
    Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
    $mpLogFile = Join-Path $tmp 'MpCmdRun.log'
    'MpCmdRun.log diagnostic sentinel line' | Set-Content -Path $mpLogFile -Encoding ASCII
    $env:DEEPWORK_MOCK_MP_EXIT = '2'
    $env:DEEPWORK_MOCK_MP_OUT = '[Failed][0x800106ba] The RPC server is unavailable.'
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = ''
    $script:waitReadyCalls = 0
    $script:checkResults.Clear()
    $failedAsExpected = $false
    $logged = [System.Collections.Generic.List[string]]::new()
    try {
        Invoke-DefenderScan $scanTarget -RetryDelaysSeconds @(0, 0, 0) 6>&1 | ForEach-Object { $logged.Add("$_") }
    } catch {
        if ($_.Exception.Message -match 'CHECK_FAILED:.*transient RPC error.*exit 2') {
            $failedAsExpected = $true
        } else {
            throw
        }
    }
    if (-not $failedAsExpected) {
        throw 'Case 5 failed: persistent transient RPC error did not fail Check with RPC message'
    }
    if (($logged -join "`n") -notmatch 'MpCmdRun\.log diagnostic sentinel line') {
        throw 'Case 5 failed: MpCmdRun.log tail was not printed when retries were exhausted'
    }
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 4 -or $script:waitReadyCalls -ne 3) {
        throw "Case 5 failed: expected 4 MpCmdRun.exe attempts and 3 Wait-DefenderReady calls, got $calls and $($script:waitReadyCalls)"
    }
    # Cases 3 and 5 intentionally trigger a non-zero native exit code (2). Reset
    # $global:LASTEXITCODE so callers like GitHub Actions' `shell: pwsh`
    # wrapper (`if (Test-Path variable:\LASTEXITCODE) { exit $LASTEXITCODE }`)
    # do not treat the expected mock exit code as a step failure.
    $global:LASTEXITCODE = 0
    Write-Host 'ok: persistent 0x800106ba RPC error exhausts retries and fails Check'
} finally {
    $env:ProgramData = $origProgramData
    $env:ProgramFiles = $origProgramFiles
    $env:TEMP = $origTemp
    $env:DEEPWORK_MOCK_MP_LOG = $origMockLog
    $env:DEEPWORK_MOCK_MP_COUNT = $origMockCount
    $env:DEEPWORK_MOCK_MP_EXIT = $origMockExit
    $env:DEEPWORK_MOCK_MP_OUT = $origMockOut
    $env:DEEPWORK_MOCK_MP_FAIL_UNTIL = $origMockFailUntil
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
