# Build the Windows installer: stage the programs, the app bundle and the
# documents, then compile windows/deepwork.iss with Inno Setup (installed
# here if missing, from a pinned download).
param(
    [Parameter(Mandatory)][ValidateSet('x64', 'arm64')][string]$Arch,
    # Folder with deepwork-daemon.exe, deepworkctl.exe and deepwork-semantic.exe.
    [Parameter(Mandatory)][string]$Bin,
    # The app bundle (bundle-windows-app.sh).
    [Parameter(Mandatory)][string]$App,
    [string]$Out = 'dist',
    # Use fast compression (for CI; releases keep lzma2/max).
    [switch]$Fast
)
$ErrorActionPreference = 'Stop'

# GitHub's temporary folder, or the user's when run by hand.
$workDir = if ($env:RUNNER_TEMP) { $env:RUNNER_TEMP } else { [IO.Path]::GetTempPath() }

$InnoVersion = '6.7.4'
$InnoSha256 = 'a549929319f9120716677c685535ca4671e4b937b5fdc87e2585f32d8eb30e8c'
$RceditVersion = 'v2.0.0'
$RceditSha256 = '3e7801db1a5edbec91b49a24a094aad776cb4515488ea5a4ca2289c400eade2a'

$cacheDir = if ($env:PACKAGE_CACHE_DIR) {
    $env:PACKAGE_CACHE_DIR
} else {
    $workDir
}

function Download([string]$url, [string]$file, [string]$sha256) {
    $dir = Split-Path -Parent $file
    if ($dir) { New-Item -ItemType Directory -Force $dir | Out-Null }
    if (-not (Test-Path -Path $file -PathType Leaf)) {
        $maxAttempts = 3
        $delaySeconds = 2
        for ($attempt = 1; $attempt -le $maxAttempts; $attempt++) {
            try {
                Invoke-WebRequest -Uri $url -OutFile $file -TimeoutSec 120
                break
            } catch {
                Remove-Item -Force $file -ErrorAction SilentlyContinue
                if ($attempt -eq $maxAttempts) { throw }
                Write-Warning "Download attempt $attempt/$maxAttempts failed for ${url}: $($_.Exception.Message). Retrying in ${delaySeconds}s..."
                Start-Sleep -Seconds $delaySeconds
                $delaySeconds *= 2
            }
        }
    }
    $hash = (Get-FileHash $file -Algorithm SHA256).Hash
    if ($hash -ne $sha256) {
        Remove-Item -Force $file -ErrorAction SilentlyContinue
        throw "$url has the wrong checksum: $hash"
    }
}

$version = (Select-String -Path Cargo.toml -Pattern '^version = "(.*)"' | Select-Object -First 1).Matches[0].Groups[1].Value

$iscc = @(
    (Join-Path $workDir 'inno\ISCC.exe'),
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) {
    $setup = Join-Path $cacheDir "innosetup-$InnoVersion.exe"
    $tag = 'is-' + $InnoVersion.Replace('.', '_')
    Download "https://github.com/jrsoftware/issrc/releases/download/$tag/innosetup-$InnoVersion.exe" $setup $InnoSha256
    $dir = Join-Path $workDir 'inno'
    $setupArgs = @('/VERYSILENT', '/SUPPRESSMSGBOXES', '/NORESTART', '/SP-', "/DIR=$dir")
    # By hand: no administrator rights, and nothing installed outside $dir.
    if (-not $env:RUNNER_TEMP) { $setupArgs += '/CURRENTUSER', '/PORTABLE=1' }
    $p = Start-Process $setup -ArgumentList $setupArgs -Wait -PassThru
    if ($p.ExitCode -ne 0) { throw "Installing Inno Setup failed ($($p.ExitCode))" }
    $iscc = Join-Path $dir 'ISCC.exe'
}

$stage = Join-Path $workDir "deepwork-stage-$Arch"
Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory $stage | Out-Null
Copy-Item "$App/*" $stage -Recurse
Copy-Item "$Bin/deepwork-daemon.exe", "$Bin/deepworkctl.exe", "$Bin/deepwork-semantic.exe", README.md, LICENSE $stage
# The browser extension, and the files that let browsers start its connection to
# the service (registered in windows\deepwork.iss). Firefox needs a folder of its
# own: browsers only take one with a manifest.json, and its manifest differs.
foreach ($folder in @{ Name = 'browser-extension'; Manifest = 'manifest.json' },
    @{ Name = 'browser-extension-firefox'; Manifest = 'manifest.firefox.json' }) {
    $extension = Join-Path $stage $folder.Name
    New-Item -ItemType Directory $extension | Out-Null
    Copy-Item extension/*.html, extension/*.css, extension/*.js, extension/icons, extension/src $extension -Recurse
    Copy-Item "extension/$($folder.Manifest)" (Join-Path $extension 'manifest.json')
}
# Only Firefox shows the coach's question in the page.
Remove-Item (Join-Path $stage 'browser-extension/src/coach_overlay.js')
Copy-Item extension/native-messaging/deepwork-native-host.cmd $stage
foreach ($family in 'chromium', 'firefox') {
    $hostManifest = Get-Content "extension/native-messaging/io.github.ichbinstudent.deepwork.$family.json" -Raw | ConvertFrom-Json
    $hostManifest.path = 'deepwork-native-host.cmd' # next to the manifest
    $hostManifest | ConvertTo-Json | Set-Content -Encoding ascii (Join-Path $stage "native-host-$family.json")
}
# This computer may have DLLs that a new one doesn't.
python .github/scripts/check_windows_imports.py $stage
if ($LASTEXITCODE -ne 0) { throw 'check_windows_imports.py failed' }
# Version information, icon and manifest in every program (file properties,
# Task Manager, SmartScreen).
$rcedit = Join-Path $cacheDir 'rcedit-x64.exe'
Download "https://github.com/electron/rcedit/releases/download/$RceditVersion/rcedit-x64.exe" $rcedit $RceditSha256
$programs = @(
    @{ File = 'deepwork.exe'; Description = 'DeepWork'; Manifest = 'windows\app.manifest' },
    @{ File = 'deepwork-daemon.exe'; Description = 'DeepWork service'; Manifest = 'windows\tools.manifest' },
    @{ File = 'deepworkctl.exe'; Description = 'DeepWork command line'; Manifest = 'windows\tools.manifest' },
    @{ File = 'deepwork-semantic.exe'; Description = 'DeepWork title understanding'; Manifest = 'windows\tools.manifest' }
)
# GCC links a manifest of its own into the app (language "neutral"), which
# Windows prefers to the one that rcedit adds (English).
Add-Type -Namespace DeepWork -Name Resources -MemberDefinition @'
[DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
static extern IntPtr BeginUpdateResourceW(string file, bool deleteAll);
[DllImport("kernel32.dll", SetLastError = true)]
static extern bool UpdateResourceW(IntPtr update, IntPtr type, IntPtr name, ushort language, IntPtr data, uint size);
[DllImport("kernel32.dll", SetLastError = true)]
static extern bool EndUpdateResourceW(IntPtr update, bool discard);

// Whether there was one.
public static bool RemoveNeutralManifest(string file) {
    IntPtr update = BeginUpdateResourceW(file, false);
    if (update == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
    bool found = UpdateResourceW(update, (IntPtr)24, (IntPtr)1, 0, IntPtr.Zero, 0);
    if (!EndUpdateResourceW(update, !found)) throw new System.ComponentModel.Win32Exception();
    return found;
}
'@
foreach ($p in $programs) {
    & $rcedit (Join-Path $stage $p.File) `
        --set-version-string FileDescription $p.Description `
        --set-version-string ProductName DeepWork `
        --set-version-string CompanyName 'DeepWork contributors' `
        --set-version-string LegalCopyright 'GPL-3.0-or-later' `
        --set-version-string OriginalFilename $p.File `
        --set-file-version $version --set-product-version $version `
        --set-icon windows\deepwork.ico --application-manifest $p.Manifest
    if ($LASTEXITCODE -ne 0) { throw "rcedit failed on $($p.File)" }
    if ([DeepWork.Resources]::RemoveNeutralManifest((Join-Path $stage $p.File))) {
        Write-Host "$($p.File): removed the compiler's manifest"
    }
}

# Authenticode signing, when a certificate is configured: WINDOWS_SIGN_PFX
# (the .pfx file, base64) and WINDOWS_SIGN_PASSWORD (repository secrets).
# Signs our programs here, and the installer and uninstaller through ISCC.
$sign = $null
$pfx = $null
$wrapper = $null
try {
    if ($env:WINDOWS_SIGN_PFX) {
        $signtool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" |
            Sort-Object FullName | Select-Object -Last 1 -ExpandProperty FullName
        if (-not $signtool) { throw 'signtool.exe not found' }
        $pfx = Join-Path $workDir 'deepwork-sign.pfx'
        [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_SIGN_PFX))
        $sign = @('sign', '/f', $pfx, '/p', $env:WINDOWS_SIGN_PASSWORD, '/fd', 'sha256',
            '/tr', 'http://timestamp.digicert.com', '/td', 'sha256', '/d', 'DeepWork')
        $layer = 'vulkan\deepwork_vulkan_layer.dll' # only on ARM
        $files = @($programs.File) + @($layer | Where-Object { Test-Path (Join-Path $stage $_) })
        foreach ($file in $files) {
            & $signtool @sign (Join-Path $stage $file)
            if ($LASTEXITCODE -ne 0) { throw "signing $file failed" }
        }
    } else {
        Write-Host 'Not signing: no certificate configured (WINDOWS_SIGN_PFX).'
    }

    # Licenses of the Rust crates (the MSYS2 ones came with the app bundle).
    python .github/scripts/third_party_notices.py (Join-Path $stage 'THIRD-PARTY-NOTICES.txt')
    if ($LASTEXITCODE -ne 0) { throw 'third_party_notices.py failed' }

    New-Item -ItemType Directory -Force $Out | Out-Null
    $outDir = (Resolve-Path $Out).Path
    $isccArgs = @('/Q', "/DVersion=$version", "/DArch=$Arch", "/DSource=$stage", "/DOutput=$outDir")
    if ($Fast) { $isccArgs += '/DFast' }
    if ($sign) {
        # ISCC runs this for the installer and the uninstaller ($f is the file).
        # A wrapper in a path without spaces, so the command needs no quoting.
        $wrapper = Join-Path $workDir 'deepwork-sign.cmd'
        # The password comes from the environment, not the file.
        $cmdArgs = $sign | ForEach-Object {
            if ($_ -eq $env:WINDOWS_SIGN_PASSWORD) { '"%WINDOWS_SIGN_PASSWORD%"' }
            elseif ($_ -match ' ') { "`"$_`"" } else { $_ }
        }
        Set-Content -Encoding ascii $wrapper "@`"$signtool`" $($cmdArgs -join ' ') %*"
        $isccArgs += @('/DSign', "/Ssigntool=$wrapper `$f")
    }
    & $iscc @isccArgs windows\deepwork.iss
    if ($LASTEXITCODE -ne 0) { throw "ISCC failed ($LASTEXITCODE)" }
} finally {
    if ($pfx) { Remove-Item -Force $pfx -ErrorAction SilentlyContinue }
    if ($wrapper) { Remove-Item -Force $wrapper -ErrorAction SilentlyContinue }
    Remove-Item Env:WINDOWS_SIGN_PFX, Env:WINDOWS_SIGN_PASSWORD -ErrorAction SilentlyContinue
}

# Debug information, published next to the installer: PDBs of the service
# and command line, and the app's DWARF file.
$symbols = Join-Path $workDir "deepwork-$version-windows-$Arch-symbols"
Remove-Item -Recurse -Force $symbols -ErrorAction SilentlyContinue
New-Item -ItemType Directory $symbols | Out-Null
Get-ChildItem "$Bin/*.pdb" -ErrorAction SilentlyContinue | Copy-Item -Destination $symbols
if (Test-Path "$App-symbols") { Copy-Item "$App-symbols/*" $symbols }
Compress-Archive -Path "$symbols/*" -DestinationPath (Join-Path $outDir "deepwork-$version-windows-$Arch-symbols.zip") -Force
Get-ChildItem $outDir
