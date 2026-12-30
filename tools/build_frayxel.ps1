param(
    [string]$Output = "$env:LOCALAPPDATA\Temp\opencode\frayxel-0.9.1-rebuild",
    [string]$Toolchain = "$env:LOCALAPPDATA\rife\toolchains\llvm-mingw-20261215-ucrt-x86_64",
    [string]$Cmake = "$env:LOCALAPPDATA\rife\toolchains\w64devkit\bin\cmake.exe",
    [string]$Ninja = "$env:LOCALAPPDATA\rife\toolchains\msys64\ucrt64\bin\ninja.exe"
)
$ErrorActionPreference = 'Stop'
$Commit = '95fecdcc826d6d46037a4f56fc64ea6f2c8f5886'
$Output = [IO.Path]::GetFullPath($Output).Replace('\', '/')
$Toolchain = [IO.Path]::GetFullPath($Toolchain).Replace('\', '/')
$Ninja = [IO.Path]::GetFullPath($Ninja).Replace('\', '/')
$Source = "$Output/source"
$Build = "$Output/build"
New-Item -ItemType Directory -Force -Path $Output | Out-Null
if (-not (Test-Path "$Source/.git")) {
    & git clone --no-checkout https://github.com/shiquc/Frayxel-Frame-Generation.git $Source
    if ($LASTEXITCODE -ne 0) { throw 'Frayxel source clone failed.' }
    & git -C $Source checkout --detach $Commit
    if ($LASTEXITCODE -ne 0) { throw 'Frayxel source checkout failed.' }
}
if ((& git -C $Source rev-parse HEAD).Trim() -ne $Commit) { throw 'Unexpected source commit.' }
if (& git -C $Source status --porcelain) { throw 'Source tree must be unmodified.' }
$env:PATH = "$Toolchain/bin;$env:PATH"
& $Cmake -S $Source -B $Build -G Ninja "-DCMAKE_MAKE_PROGRAM=$Ninja" `
    "-DCMAKE_CXX_COMPILER=$Toolchain/bin/clang++.exe" `
    "-DCMAKE_RC_COMPILER=$Toolchain/bin/llvm-windres.exe" `
    -DCMAKE_BUILD_TYPE=Release -DFRAYXEL_AUTO_PAN=ON `
    -DCMAKE_EXE_LINKER_FLAGS=-municode '-DCMAKE_SHARED_LINKER_FLAGS=-static-libgcc -static-libstdc++'
if ($LASTEXITCODE -ne 0) { throw 'Frayxel configure failed.' }
& $Cmake --build $Build --target frayxel_gpu --parallel 2
if ($LASTEXITCODE -ne 0) { throw 'Frayxel build failed.' }
# MinGW prefixes DLL names; the host expects the upstream SDK filename.
Copy-Item "$Build/libfrayxel_gpu.dll" "$Output/frayxel_gpu.dll" -Force
Get-FileHash "$Output/frayxel_gpu.dll"
Write-Host 'Build only: vendored and installed files were not changed.'
