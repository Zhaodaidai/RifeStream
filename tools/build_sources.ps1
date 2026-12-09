param([string]$Destination = '')
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\toolchain_env.ps1"
$GoBin = Join-Path $RifeToolchains 'go-sdk\go\bin'
if (Test-Path "$GoBin\go.exe") { $env:PATH = "$GoBin;$env:PATH" }
if (-not (Get-Command go -ErrorAction SilentlyContinue)) { throw 'Install Go 1.26.10+ or place it under the local rife toolchain directory.' }
if (-not $Destination) { $Destination = Join-Path $ProjectRoot 'dist\rife-desktop\runtime\sources' }
New-Item -ItemType Directory -Force -Path $Destination | Out-Null
$env:CGO_ENABLED = '0'
Push-Location "$ProjectRoot\native\vendor\guoapp\native"
try {
    & go test ./core ./cmd/rife-sources
    if ($LASTEXITCODE -ne 0) { throw 'Source bridge tests failed' }
    & go build -trimpath -ldflags '-s -w' -o "$Destination\rife-sources.exe" ./cmd/rife-sources
    if ($LASTEXITCODE -ne 0) { throw 'Source helper build failed' }
    Copy-Item "$ProjectRoot\native\vendor\guoapp\LICENSE" "$Destination\LICENSE-guoapp.txt" -Force
    Copy-Item "$ProjectRoot\native\vendor\guoapp\PROVENANCE.md" "$Destination\PROVENANCE.md" -Force
} finally { Pop-Location }
