# The browser extension's packages for the Chrome Web Store and Microsoft Edge
# Add-ons, and for Firefox Add-ons:
#   ./.github/scripts/package-extension.ps1 [-Output dist]
param([string]$Output = 'dist')

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path $PSScriptRoot '..\..')

$manifest = Get-Content extension/manifest.json -Raw | ConvertFrom-Json
$stage = Join-Path ([IO.Path]::GetTempPath()) "deepwork-extension-$PID"
New-Item -ItemType Directory $stage, $Output -Force | Out-Null
try {
    Copy-Item extension/*.html, extension/*.css, extension/*.js, extension/icons, extension/src $stage -Recurse
    # The stores give the extension its key.
    $manifest.PSObject.Properties.Remove('key')
    $manifest | ConvertTo-Json -Depth 10 | Set-Content -Encoding ascii (Join-Path $stage 'manifest.json')
    $zip = Join-Path $Output "deepwork-extension-$($manifest.version).zip"
    Compress-Archive (Join-Path $stage '*') $zip -Force
    Write-Host "Built $zip"

    Copy-Item extension/manifest.firefox.json (Join-Path $stage 'manifest.json') -Force
    $version = (Get-Content extension/manifest.firefox.json -Raw | ConvertFrom-Json).version
    $zip = Join-Path $Output "deepwork-extension-firefox-$version.zip"
    Compress-Archive (Join-Path $stage '*') $zip -Force
    Write-Host "Built $zip"
} finally {
    Remove-Item -Recurse -Force $stage
}
