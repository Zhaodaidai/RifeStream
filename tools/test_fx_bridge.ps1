param(
    [string]$Compiler = "$env:LOCALAPPDATA\rife\toolchains\llvm-mingw-20261215-ucrt-x86_64\bin\clang++.exe",
    [string]$Cuda = "$env:LOCALAPPDATA\rife\cuda\nvidia\cuda_runtime",
    [string]$Output = "$env:LOCALAPPDATA\Temp\opencode\fx-bridge-test"
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
New-Item -ItemType Directory -Force -Path $Output | Out-Null
$env:PATH = "$(Split-Path -Parent $Compiler);$env:PATH"
& $Compiler -std=c++17 -O2 "-I$Root\native" "-I$Cuda\include" `
    "$Root\tests\fx_bridge_harness.cpp" "$Cuda\lib\x64\cuda.lib" `
    -ld3d11 -ldxgi -ld3dcompiler -o "$Output\fx_bridge_harness.exe"
if ($LASTEXITCODE -ne 0) { throw 'FXFG GPU harness compilation failed.' }
& "$Output\fx_bridge_harness.exe" "$Root\native\vendor\frayxel\frayxel_gpu.dll"
if ($LASTEXITCODE -ne 0) { throw 'FXFG GPU harness failed.' }
