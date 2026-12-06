param([switch]$Release)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
$LocalRust = Join-Path $ProjectRoot 'runtime\rust'
if (Test-Path "$LocalRust\cargo\bin\cargo.exe") {
    $env:CARGO_HOME = "$LocalRust\cargo"
    $env:RUSTUP_HOME = "$LocalRust\rustup"
    $env:PATH = "$env:CARGO_HOME\bin;$env:PATH"
}
Push-Location $ProjectRoot
try {
    & cargo test --locked
    if ($LASTEXITCODE -ne 0) { throw 'Rust tests failed' }
    $BuildArgs = @('build', '--locked')
    $Profile = 'debug'
    if ($Release) { $BuildArgs += '--release'; $Profile = 'release' }
    & cargo @BuildArgs
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed' }
    $Destination = Join-Path $ProjectRoot 'dist\rife-desktop'
    New-Item -ItemType Directory -Force $Destination | Out-Null
    Copy-Item "target\$Profile\rife.exe" "$Destination\rife.exe" -Force
    $Digest = (Get-FileHash "$Destination\rife.exe" -Algorithm SHA256).Hash.ToLowerInvariant()
    [IO.File]::WriteAllText("$Destination\SHA256SUMS.txt", "$Digest  rife.exe`n", [Text.UTF8Encoding]::new($false))
    Write-Host "Built $Destination\rife.exe ($Digest)"
} finally { Pop-Location }
