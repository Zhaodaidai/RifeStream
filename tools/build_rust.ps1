param([switch]$Release)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\toolchain_env.ps1"
$BuildRoot = Join-Path $RifeDevHome 'build\desktop'
Push-Location $ProjectRoot
try {
    & "$PSScriptRoot\build_sources.ps1"
    & cargo test --locked --target-dir $BuildRoot
    if ($LASTEXITCODE -ne 0) { throw 'Rust tests failed' }
    $BuildArgs = @('build', '--locked', '--target-dir', $BuildRoot)
    $Profile = 'debug'
    if ($Release) { $BuildArgs += '--release'; $Profile = 'release' }
    & cargo @BuildArgs
    if ($LASTEXITCODE -ne 0) { throw 'Rust build failed' }
    $probe = Start-Process -FilePath "$BuildRoot\$Profile\rife.exe" -ArgumentList '--help' -Wait -PassThru
    if ($probe.ExitCode -ne 0) { throw "rife startup failed ($($probe.ExitCode)); package unchanged" }
    & "$PSScriptRoot\package_desktop.ps1" -Executable "$BuildRoot\$Profile\rife.exe"
} finally { Pop-Location }
