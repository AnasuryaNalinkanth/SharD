# Build SharD.exe (Rust) and the setup wizard.
# Usage, from the SharD folder:   powershell -ExecutionPolicy Bypass -File .\build.ps1
# Output: dist\SharD.exe and dist\SharD-Setup.exe (the release assets)
#   -NoInstaller   build only SharD.exe
# The setup needs Inno Setup 6.3+ (free):  winget install --id JRSoftware.InnoSetup -e --scope user
param([switch]$NoInstaller)
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot

Push-Location (Join-Path $root 'frontend')
try {
    npm ci
    if ($LASTEXITCODE) { throw 'npm ci failed' }
    npm run build
    if ($LASTEXITCODE) { throw 'frontend build failed' }
} finally { Pop-Location }

Push-Location (Join-Path $root 'rust')
try {
    cargo build --release
    if ($LASTEXITCODE) { throw 'cargo build failed' }
} finally { Pop-Location }

$dist = Join-Path $root 'dist'
New-Item -ItemType Directory -Force $dist | Out-Null
$exe = Join-Path $dist 'SharD.exe'
Copy-Item (Join-Path $root 'rust\target\release\SharD.exe') $exe -Force
if ($NoInstaller) { Get-Item $exe | Select-Object FullName, @{n='MB';e={[math]::Round($_.Length/1MB,1)}}; return }

# --- setup wizard ---------------------------------------------------------------------------
$iscc = @(
    (Get-Command iscc.exe -ErrorAction SilentlyContinue | ForEach-Object Source),
    "$env:LOCALAPPDATA\Programs\Inno Setup 6\ISCC.exe",
    "${env:ProgramFiles(x86)}\Inno Setup 6\ISCC.exe",
    "$env:ProgramFiles\Inno Setup 6\ISCC.exe"
) | Where-Object { $_ -and (Test-Path $_) } | Select-Object -First 1
if (-not $iscc) { throw 'Inno Setup 6 not found. Install it (winget install --id JRSoftware.InnoSetup -e --scope user) or pass -NoInstaller.' }

$version = (Select-String -Path (Join-Path $root 'rust\Cargo.toml') -Pattern '^version = "(\d+\.\d+\.\d+)"' | Select-Object -First 1).Matches[0].Groups[1].Value
$icon = Get-ChildItem (Join-Path $root 'rust\target\release\build') -Filter shard.ico -Recurse | Sort-Object LastWriteTime -Descending | Select-Object -First 1

# Microsoft's WebView2 Evergreen bootstrapper (about 2 MB), cached in build\ and
# used only if its Authenticode signature is valid and from Microsoft.
$cache = Join-Path $root 'build\installer'
New-Item -ItemType Directory -Force $cache | Out-Null
$wv2 = Join-Path $cache 'MicrosoftEdgeWebview2Setup.exe'
if (-not (Test-Path $wv2)) {
    Invoke-WebRequest -UseBasicParsing 'https://go.microsoft.com/fwlink/p/?LinkId=2124703' -OutFile $wv2
}
$sig = Get-AuthenticodeSignature $wv2
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Subject -notmatch 'O=Microsoft Corporation') {
    Remove-Item $wv2 -Force
    throw "The WebView2 bootstrapper's signature didn't check out ($($sig.Status)); deleted it."
}

$defs = @("/DAppVersion=$version", "/DSourceExe=$exe", "/DOutputDir=$dist", "/DWebView2Setup=$wv2")
if ($icon) { $defs += "/DIconFile=$($icon.FullName)" }
& $iscc /Q @defs (Join-Path $root 'installer\SharD.iss')
if ($LASTEXITCODE) { throw 'Inno Setup failed' }

Get-Item $exe, (Join-Path $dist 'SharD-Setup.exe') | Select-Object Name, @{n='MB';e={[math]::Round($_.Length/1MB,1)}}, @{n='SHA256';e={(Get-FileHash $_.FullName).Hash.ToLower()}}
