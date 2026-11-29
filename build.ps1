# Build SharD.exe (Rust).
# Usage, from the SharD folder:   powershell -ExecutionPolicy Bypass -File .\build.ps1
# Output: dist\SharD.exe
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
Copy-Item (Join-Path $root 'rust\target\release\SharD.exe') (Join-Path $dist 'SharD.exe') -Force
Get-Item (Join-Path $dist 'SharD.exe') | Select-Object FullName, @{n='MB';e={[math]::Round($_.Length/1MB,1)}}
