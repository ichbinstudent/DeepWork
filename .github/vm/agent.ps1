# Temporary: asks the host for scripts, runs them, and sends back what they print.
$ErrorActionPreference = 'Continue'; $ProgressPreference = 'SilentlyContinue'
$u = 'http://10.0.2.2:8000'; $c = New-Object Net.WebClient; $c.Encoding = [Text.Encoding]::UTF8
while ($true) {
    try { $job = $c.DownloadString("$u/job") } catch { Start-Sleep 1; continue }
    if (-not $job) { Start-Sleep -Milliseconds 700; continue }
    Set-Content -Encoding UTF8 C:\vm\job.ps1 $job
    $out = & powershell.exe -NoProfile -ExecutionPolicy Bypass -File C:\vm\job.ps1 2>&1 | Out-String -Width 200
    foreach ($i in 1..30) { try { $null = $c.UploadString("$u/result", "$out "); break } catch { Start-Sleep 1 } }
}
