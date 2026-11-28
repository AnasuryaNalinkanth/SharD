# Build SharD.exe (Windows test build).
# Usage, from the SharD folder:   powershell -ExecutionPolicy Bypass -File .\build.ps1
# Output: dist\SharD.exe
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$py = Join-Path $root 'backend\.venv\Scripts\python.exe'

if (-not (Test-Path $py)) {
    python -m venv (Join-Path $root 'backend\.venv')
}
& $py -m pip install -q -r (Join-Path $root 'backend\requirements-build.txt')
if ($LASTEXITCODE) { throw 'pip install failed' }

Push-Location (Join-Path $root 'frontend')
try {
    npm ci
    if ($LASTEXITCODE) { throw 'npm ci failed' }
    npm run build
    if ($LASTEXITCODE) { throw 'frontend build failed' }
} finally { Pop-Location }

$work = Join-Path $root 'build'
$icon = Join-Path $work 'shard.ico'
& $py (Join-Path $root 'backend\packaging\make_icon.py') $icon
$version = Join-Path $work 'version.txt'
& $py (Join-Path $root 'backend\packaging\make_version.py') $version

Push-Location (Join-Path $root 'backend')
try {
    & $py -m PyInstaller --noconfirm --clean --onefile --windowed `
        --name SharD `
        --icon $icon `
        --version-file $version `
        --add-data "$(Join-Path $root 'frontend\dist');frontend_dist" `
        --collect-submodules uvicorn `
        --collect-submodules watchdog `
        --hidden-import pystray._win32 `
        --paths (Join-Path $root 'backend') `
        --distpath (Join-Path $root 'dist') `
        --workpath (Join-Path $work 'pyinstaller') `
        --specpath $work `
        shard_desktop.py
    if ($LASTEXITCODE) { throw 'PyInstaller failed' }
} finally { Pop-Location }

Get-Item (Join-Path $root 'dist\SharD.exe') | Select-Object FullName, @{n='MB';e={[math]::Round($_.Length/1MB,1)}}
