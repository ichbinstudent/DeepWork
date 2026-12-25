# The browser extension's packages for the Chrome Web Store and Microsoft Edge
# Add-ons, and for Firefox Add-ons:
#   ./.github/scripts/package-extension.ps1 [-Output dist]
param([string]$Output = 'dist')

$ErrorActionPreference = 'Stop'
Set-Location (Join-Path (Join-Path $PSScriptRoot '..') '..')

Add-Type -AssemblyName System.IO.Compression.FileSystem

function Assert-ExtensionZip {
    param(
        [Parameter(Mandatory)][string]$ZipPath,
        [Parameter(Mandatory)][string[]]$RequiredFiles,
        [string[]]$ForbiddenFiles = @(),
        [bool]$RequireGecko = $false,
        [bool]$ForbidKey = $false
    )
    if (-not (Test-Path -LiteralPath $ZipPath -PathType Leaf)) {
        throw "Expected extension package not found: $ZipPath"
    }
    $archive = [System.IO.Compression.ZipFile]::OpenRead((Resolve-Path -LiteralPath $ZipPath).Path)
    try {
        $entries = @{}
        foreach ($entry in $archive.Entries) {
            $entries[$entry.FullName.Replace('\', '/')] = $entry
        }
        foreach ($req in $RequiredFiles) {
            if (-not $entries.ContainsKey($req)) {
                throw "$ZipPath is missing required file: $req"
            }
        }
        foreach ($unused in $ForbiddenFiles) {
            if ($entries.ContainsKey($unused)) {
                throw "$ZipPath must not include $unused"
            }
        }
        $reader = New-Object System.IO.StreamReader($entries['manifest.json'].Open())
        try {
            $manifestJson = $reader.ReadToEnd() | ConvertFrom-Json
        } finally {
            $reader.Dispose()
        }
        if ($ForbidKey -and ($null -ne $manifestJson.PSObject.Properties['key'])) {
            throw "$ZipPath must not include manifest key"
        }
        if ($RequireGecko -and (-not $manifestJson.browser_specific_settings.gecko.id)) {
            throw "$ZipPath is missing browser_specific_settings.gecko.id"
        }
    } finally {
        $archive.Dispose()
    }
}

$manifest = Get-Content extension/manifest.json -Raw | ConvertFrom-Json
$stage = Join-Path ([IO.Path]::GetTempPath()) "deepwork-extension-$PID"
New-Item -ItemType Directory $stage, $Output -Force | Out-Null
try {
    Copy-Item extension/*.html, extension/*.css, extension/*.js, extension/icons, extension/src $stage -Recurse
    # Only Firefox shows the coach's question in the page.
    $overlay = Join-Path (Join-Path $stage 'src') 'coach_overlay.js'
    Remove-Item $overlay
    # The stores give the extension its key.
    $manifest.PSObject.Properties.Remove('key')
    $manifest | ConvertTo-Json -Depth 10 | Set-Content -Encoding ascii (Join-Path $stage 'manifest.json')
    $chromiumZip = Join-Path $Output "deepwork-extension-$($manifest.version).zip"
    Compress-Archive (Join-Path $stage '*') $chromiumZip -Force
    Assert-ExtensionZip -ZipPath $chromiumZip `
        -RequiredFiles @('manifest.json', 'popup.html', 'block.html', 'src/background.js', 'src/coach.js') `
        -ForbiddenFiles @('src/coach_overlay.js') `
        -ForbidKey $true
    Write-Host "Built $chromiumZip"

    Copy-Item extension/manifest.firefox.json (Join-Path $stage 'manifest.json') -Force
    Copy-Item extension/src/coach_overlay.js $overlay
    $version = (Get-Content extension/manifest.firefox.json -Raw | ConvertFrom-Json).version
    $firefoxZip = Join-Path $Output "deepwork-extension-firefox-$version.zip"
    Compress-Archive (Join-Path $stage '*') $firefoxZip -Force
    Assert-ExtensionZip -ZipPath $firefoxZip `
        -RequiredFiles @('manifest.json', 'popup.html', 'block.html', 'src/background.js', 'src/coach.js', 'src/coach_overlay.js') `
        -RequireGecko $true
    Write-Host "Built $firefoxZip"
} finally {
    Remove-Item -Recurse -Force $stage
}
