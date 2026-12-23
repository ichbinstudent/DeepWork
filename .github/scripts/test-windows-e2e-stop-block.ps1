# Lightweight unit check for Start-BlockExit, Complete-BlockExit, and Stop-Block
# in .github/scripts/windows-e2e.ps1. Verifies immediate stop (exit 0), partial
# remaining cooldown sleep, zero remaining sleep, grace-window expiry fallback,
# non-cooldown failure without fallback sleep, and the Stop-Block wrapper.
$ErrorActionPreference = 'Stop'

$scriptPath = Join-Path $PSScriptRoot 'windows-e2e.ps1'
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($scriptPath, [ref]$null, [ref]$parseErrors)
if ($parseErrors -and $parseErrors.Count -gt 0) {
    throw "Failed to parse ${scriptPath}: $($parseErrors[0].Message)"
}

foreach ($fnName in @('Wait-Until', 'Start-BlockExit', 'Complete-BlockExit', 'Stop-Block')) {
    $fnAst = $ast.Find({
        param($node)
        $node -is [System.Management.Automation.Language.FunctionDefinitionAst] -and $node.Name -eq $fnName
    }, $true)
    if (-not $fnAst) {
        throw "$fnName not found in $scriptPath"
    }
    . ([scriptblock]::Create($fnAst.Extent.Text))
}

$tmp = Join-Path ([IO.Path]::GetTempPath()) ("deepwork-stop-block-test-" + [guid]::NewGuid().ToString('N'))
$origMockLog = $env:DEEPWORK_MOCK_CTL_LOG
$origMockCount = $env:DEEPWORK_MOCK_CTL_COUNT
$origMockSeq = $env:DEEPWORK_MOCK_CTL_SEQ

try {
    New-Item -ItemType Directory -Force $tmp | Out-Null
    $ctl = Join-Path $tmp 'deepworkctl.exe'

    if ($IsWindows) {
        $csc = Join-Path $env:SystemRoot 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        if (Test-Path $csc) {
            $csPath = Join-Path $tmp 'mock_ctl.cs'
            @"
using System;
using System.IO;
static class Program {
    static int Main(string[] args) {
        int count = 1;
        var countFile = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_CTL_COUNT");
        if (!string.IsNullOrEmpty(countFile)) {
            int prev = 0;
            if (File.Exists(countFile)) {
                int.TryParse(File.ReadAllText(countFile).Trim(), out prev);
            }
            count = prev + 1;
            File.WriteAllText(countFile, count.ToString());
        }
        var log = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_CTL_LOG");
        if (!string.IsNullOrEmpty(log)) {
            File.AppendAllText(log, string.Join(" ", args) + Environment.NewLine);
        }
        var seq = Environment.GetEnvironmentVariable("DEEPWORK_MOCK_CTL_SEQ") ?? "";
        var parts = seq.Split(';');
        var item = count <= parts.Length ? parts[count - 1] : (parts.Length > 0 ? parts[parts.Length - 1] : "0:");
        int sep = item.IndexOf(':');
        int code = 0;
        string msg = "";
        if (sep >= 0) {
            int.TryParse(item.Substring(0, sep), out code);
            msg = item.Substring(sep + 1);
        } else {
            int.TryParse(item, out code);
        }
        if (!string.IsNullOrEmpty(msg)) {
            Console.WriteLine(msg);
        }
        return code;
    }
}
"@ | Set-Content -Path $csPath -Encoding ASCII
            & $csc /nologo /target:exe "/out:$ctl" $csPath
            if ($LASTEXITCODE -ne 0) { throw "csc.exe failed ($LASTEXITCODE)" }
        } else {
            $rsPath = Join-Path $tmp 'mock_ctl.rs'
            @"
fn main() {
    let mut count: usize = 1;
    if let Ok(count_file) = std::env::var("DEEPWORK_MOCK_CTL_COUNT") {
        let prev: usize = std::fs::read_to_string(&count_file)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        count = prev + 1;
        std::fs::write(&count_file, count.to_string()).unwrap();
    }
    if let Ok(log) = std::env::var("DEEPWORK_MOCK_CTL_LOG") {
        use std::io::Write;
        let args: Vec<String> = std::env::args().skip(1).collect();
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
        writeln!(f, "{}", args.join(" ")).unwrap();
    }
    let seq = std::env::var("DEEPWORK_MOCK_CTL_SEQ").unwrap_or_default();
    let parts: Vec<&str> = seq.split(';').collect();
    let item = if count <= parts.len() {
        parts[count - 1]
    } else {
        parts.last().copied().unwrap_or("0:")
    };
    let (code_str, msg) = item.split_once(':').unwrap_or((item, ""));
    let code: i32 = code_str.parse().unwrap_or(0);
    if !msg.is_empty() {
        println!("{}", msg);
    }
    std::process::exit(code);
}
"@ | Set-Content -Path $rsPath -Encoding ASCII
            & rustc -O $rsPath -o $ctl
            if ($LASTEXITCODE -ne 0) { throw "rustc failed ($LASTEXITCODE)" }
        }
    } else {
        @"
#!/bin/sh
count=1
if [ -n "`$DEEPWORK_MOCK_CTL_COUNT" ]; then
    prev=0
    if [ -f "`$DEEPWORK_MOCK_CTL_COUNT" ]; then
        prev=`$(cat "`$DEEPWORK_MOCK_CTL_COUNT")
    fi
    count=`$((prev + 1))
    printf '%s' "`$count" > "`$DEEPWORK_MOCK_CTL_COUNT"
fi
if [ -n "`$DEEPWORK_MOCK_CTL_LOG" ]; then
    printf '%s\n' "`$*" >> "`$DEEPWORK_MOCK_CTL_LOG"
fi
old_ifs=`$IFS
IFS=';'
i=0
item='0:'
for part in `$DEEPWORK_MOCK_CTL_SEQ; do
    i=`$((i + 1))
    item="`$part"
    if [ "`$i" -eq "`$count" ]; then
        break
    fi
done
IFS=`$old_ifs
code=`${item%%:*}
msg=`${item#*:}
if [ "`$code" = "`$item" ]; then
    msg=''
fi
if [ -n "`$msg" ]; then
    printf '%s\n' "`$msg"
fi
exit "`${code:-0}"
"@ | Set-Content -Path $ctl -Encoding ASCII
        chmod +x $ctl
        if ($LASTEXITCODE -ne 0) { throw "chmod failed ($LASTEXITCODE)" }
    }

    $logFile = Join-Path $tmp 'ctl-args.txt'
    $countFile = Join-Path $tmp 'ctl-count.txt'
    $env:DEEPWORK_MOCK_CTL_LOG = $logFile
    $env:DEEPWORK_MOCK_CTL_COUNT = $countFile

    $script:sleepSeconds = [System.Collections.Generic.List[int]]::new()
    function Start-Sleep {
        param([int]$Seconds = 0, [int]$Milliseconds = 0)
        if ($Seconds -gt 0) {
            $script:sleepSeconds.Add($Seconds)
        }
    }

    $script:checkResults = [System.Collections.Generic.List[object]]::new()
    function Check([bool]$ok, [string]$what) {
        $script:checkResults.Add([pscustomobject]@{ Ok = $ok; What = $what })
        if (-not $ok) {
            throw "CHECK_FAILED: $what"
        }
    }

    function Reset-Mock([string]$seq) {
        Remove-Item $logFile, $countFile -ErrorAction SilentlyContinue
        $env:DEEPWORK_MOCK_CTL_SEQ = $seq
        $script:sleepSeconds.Clear()
        $script:checkResults.Clear()
    }

    # Case 1: Immediate stop (exit 0) returns Stopped=$true and Complete-BlockExit is a no-op.
    Reset-Mock '0:Stopped Apps'
    $exit = Start-BlockExit 'Apps'
    if (-not $exit.Stopped -or $exit.Name -ne 'Apps') {
        throw "Case 1 failed: expected Stopped=true and Name='Apps', got Stopped=$($exit.Stopped), Name=$($exit.Name)"
    }
    Complete-BlockExit $exit -CooldownSeconds 30 -PollTimeoutSeconds 0
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 1 -or $script:sleepSeconds.Count -ne 0) {
        throw "Case 1 failed: expected 1 ctl call and 0 sleeps, got $calls calls and $($script:sleepSeconds.Count) sleeps"
    }
    Write-Host 'ok: immediate stop (exit 0) skips sleep and second ctl call'

    # Case 2: Partial remaining sleep sleeps only max(0, ceil(30 - elapsed)) seconds.
    Reset-Mock '1:Exit ready at 12:00:30 (30s remaining);0:Stopped Apps'
    $exit = Start-BlockExit 'Apps'
    if ($exit.Stopped -or $exit.Name -ne 'Apps') {
        throw "Case 2 failed: expected Stopped=false and Name='Apps', got Stopped=$($exit.Stopped), Name=$($exit.Name)"
    }
    $exit.StartedAt = (Get-Date).AddSeconds(-12)
    Complete-BlockExit $exit -CooldownSeconds 30 -PollTimeoutSeconds 0
    if ($script:sleepSeconds.Count -ne 1 -or $script:sleepSeconds[0] -lt 17 -or $script:sleepSeconds[0] -gt 19) {
        throw "Case 2 failed: expected 1 partial sleep around 18s, got [$($script:sleepSeconds -join ', ')]"
    }
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 2) {
        throw "Case 2 failed: expected 2 ctl calls, got $calls"
    }
    Write-Host "ok: partial remaining cooldown sleeps $($script:sleepSeconds[0])s instead of 30s"

    # Case 3: Zero remaining sleep skips Start-Sleep when >= 30s already elapsed.
    Reset-Mock '1:Exit ready at 12:00:30 (30s remaining);0:Stopped Test'
    $exit = Start-BlockExit 'Test'
    $exit.StartedAt = (Get-Date).AddSeconds(-35)
    Complete-BlockExit $exit -CooldownSeconds 30 -PollTimeoutSeconds 0
    if ($script:sleepSeconds.Count -ne 0) {
        throw "Case 3 failed: expected 0 sleeps when elapsed >= 30s, got [$($script:sleepSeconds -join ', ')]"
    }
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 2) {
        throw "Case 3 failed: expected 2 ctl calls, got $calls"
    }
    Write-Host 'ok: elapsed >= 30s skips Start-Sleep completely'

    # Case 4: Grace-window expiry fallback sleeps once for 30s when ctl returns Exit ready again.
    Reset-Mock '1:Exit ready at 12:00:30 (30s remaining);1:Exit ready at 12:02:05 (30s remaining);0:Stopped Test'
    $exit = Start-BlockExit 'Test'
    $exit.StartedAt = (Get-Date).AddSeconds(-95)
    Complete-BlockExit $exit -CooldownSeconds 30 -PollTimeoutSeconds 0
    if ($script:sleepSeconds.Count -ne 1 -or $script:sleepSeconds[0] -ne 30) {
        throw "Case 4 failed: expected 1 fallback sleep of 30s, got [$($script:sleepSeconds -join ', ')]"
    }
    $calls = [int](Get-Content $countFile)
    if ($calls -ne 3) {
        throw "Case 4 failed: expected 3 ctl calls, got $calls"
    }
    Write-Host 'ok: expired grace window falls back to one fresh 30s cooldown wait'

    # Case 5: Non-cooldown error fails Check immediately without fallback sleep.
    Reset-Mock '1:Exit ready at 12:00:30 (30s remaining);1:deepworkctl: daemon unavailable'
    $exit = Start-BlockExit 'Test'
    $exit.StartedAt = (Get-Date).AddSeconds(-35)
    $failedAsExpected = $false
    try {
        Complete-BlockExit $exit -CooldownSeconds 30 -PollTimeoutSeconds 0
    } catch {
        if ($_.Exception.Message -match 'CHECK_FAILED:.*succeeds after cooldown') {
            $failedAsExpected = $true
        } else {
            throw
        }
    }
    if (-not $failedAsExpected) {
        throw 'Case 5 failed: non-cooldown error did not fail Check'
    }
    if ($script:sleepSeconds.Count -ne 0) {
        throw "Case 5 failed: non-cooldown error must not trigger fallback sleep, got [$($script:sleepSeconds -join ', ')]"
    }
    Write-Host 'ok: non-cooldown error fails Check without fallback sleep'

    # Case 6: Stop-Block wrapper delegates to Start-BlockExit and Complete-BlockExit.
    Reset-Mock '1:Exit ready at 12:00:30 (30s remaining);0:Stopped Sync'
    Stop-Block 'Sync'
    if ($script:sleepSeconds.Count -ne 1 -or $script:sleepSeconds[0] -lt 29 -or $script:sleepSeconds[0] -gt 30) {
        throw "Case 6 failed: expected 1 sleep of ~30s from Stop-Block, got [$($script:sleepSeconds -join ', ')]"
    }
    $gotArgs = @(Get-Content $logFile)
    if ($gotArgs.Count -ne 2 -or $gotArgs[0] -ne 'stop Sync' -or $gotArgs[1] -ne 'stop Sync') {
        throw "Case 6 failed: unexpected ctl args: $($gotArgs -join ' | ')"
    }
    Write-Host 'ok: Stop-Block wrapper delegates to Start-BlockExit and Complete-BlockExit'

    # Reset $global:LASTEXITCODE so callers like GitHub Actions' `shell: pwsh`
    # wrapper do not treat intentional non-zero mock exit codes as a failure.
    $global:LASTEXITCODE = 0
} finally {
    $env:DEEPWORK_MOCK_CTL_LOG = $origMockLog
    $env:DEEPWORK_MOCK_CTL_COUNT = $origMockCount
    $env:DEEPWORK_MOCK_CTL_SEQ = $origMockSeq
    Remove-Item -Recurse -Force $tmp -ErrorAction SilentlyContinue
}
