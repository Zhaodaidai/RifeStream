# Development tools are machine-local; none are required by the portable app.
$RifeDevHome = if ($env:RIFE_DEV_HOME) { $env:RIFE_DEV_HOME } else { Join-Path $env:LOCALAPPDATA 'rife' }
$RifeToolchains = Join-Path $RifeDevHome 'toolchains'
$RifeRust = Join-Path $RifeToolchains 'rust'
if (Test-Path "$RifeRust\cargo\bin\cargo.exe") {
    $env:CARGO_HOME = "$RifeRust\cargo"
    $env:RUSTUP_HOME = "$RifeRust\rustup"
    $env:PATH = "$env:CARGO_HOME\bin;$env:PATH"
}
$RifeMsvc = Join-Path $RifeToolchains 'msvc-portable'
if (Test-Path "$RifeMsvc\VC\Tools\MSVC") {
    $RifeVc = (Get-ChildItem "$RifeMsvc\VC\Tools\MSVC" -Directory | Sort-Object Name -Descending | Select-Object -First 1).FullName
    $RifeSdk = (Get-ChildItem "$RifeMsvc\Windows Kits\10\Lib" -Directory | Sort-Object Name -Descending | Select-Object -First 1).Name
    $env:PATH = "$RifeVc\bin\Hostx64\x64;$env:PATH"
    $env:LIB = "$RifeVc\lib\x64;$RifeMsvc\Windows Kits\10\Lib\$RifeSdk\ucrt\x64;$RifeMsvc\Windows Kits\10\Lib\$RifeSdk\um\x64"
    $env:INCLUDE = "$RifeVc\include;$RifeMsvc\Windows Kits\10\Include\$RifeSdk\ucrt;$RifeMsvc\Windows Kits\10\Include\$RifeSdk\shared;$RifeMsvc\Windows Kits\10\Include\$RifeSdk\um"
}
$RifeGnuBin = Join-Path $RifeToolchains 'msys64\ucrt64\bin'
if ((Test-Path "$RifeGnuBin\gcc.exe") -and (Test-Path "$RifeGnuBin\windres.exe") -and
    -not (Get-Command windres -ErrorAction SilentlyContinue)) {
    $env:PATH = "$RifeGnuBin;$env:PATH"
}
