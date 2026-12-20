param(
    [string]$Cuda = $env:CUDA_PATH,
    [string]$MsysRoot = 'C:\msys64',
    [string]$BuildRoot = "$env:LOCALAPPDATA\rife\native-build",
    [string]$FrelioRoot,
    [switch]$InstallDependencies
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\toolchain_env.ps1"
$Output = Join-Path $Root 'dist\rife-desktop\runtime\mpv-native'
if ($FrelioRoot) { & "$PSScriptRoot\import_frelio_runtime.ps1" -FrelioRoot $FrelioRoot }
if (-not $Cuda -or -not (Test-Path "$Cuda\include\cuda.h")) { throw 'Pass CUDA driver development headers/import library with -Cuda or CUDA_PATH; nvcc is not required.' }
$Cmake = (Get-Command cmake -ErrorAction SilentlyContinue).Source
if (-not $Cmake) { $Cmake = "$env:LOCALAPPDATA\rife\native-build\deps\cmake\data\bin\cmake.exe" }
$env:PATH = "$RifeMsvc\Windows Kits\10\bin\$RifeSdk\x64;$env:PATH"
New-Item -ItemType Directory -Force -Path $Output | Out-Null
& $Cmake -S "$Root\native" -B "$BuildRoot\rife-aji-build" -G Ninja `
    "-DCMAKE_MAKE_PROGRAM=$MsysRoot/ucrt64/bin/ninja.exe" "-DCUDA_ROOT=$Cuda" '-DCMAKE_BUILD_TYPE=Release'
if ($LASTEXITCODE -ne 0) { throw 'Native RIFE adapter configure failed.' }
& $Cmake --build "$BuildRoot\rife-aji-build" --parallel 2
if ($LASTEXITCODE -ne 0) { throw 'Native RIFE adapter build failed.' }
Copy-Item -LiteralPath "$BuildRoot\rife-aji-build\rife_cuda.dll" -Destination $Output -Force
$Fx = Join-Path $Root 'native\vendor\frayxel'
if ((Get-FileHash "$Fx\frayxel_gpu.dll").Hash -ne '018E966A8729FE1CC46AC7916ED881376CDC1E9B3E4B670BE9AA8AC76B02E40D') { throw 'Unexpected Frayxel SDK DLL.' }
Copy-Item "$Fx\frayxel_gpu.dll" $Output -Force
Copy-Item "$Fx\LICENSE" "$Output\Frayxel-LICENSE.txt" -Force
Copy-Item "$Fx\SOURCE.txt" "$Output\Frayxel-SOURCE.txt" -Force
foreach ($Name in @('aji.dll','aji_trt.dll','nvinfer_11.dll','cudart64_13.dll')) {
    if (-not (Test-Path "$Output\$Name")) { throw "Missing Frelio runtime: $Name; pass -FrelioRoot." }
}
$env:RIFE_NATIVE_PROJECT = $Root
$env:RIFE_NATIVE_BUILD = $BuildRoot
$env:RIFE_NATIVE_INSTALL_DEPS = $(if ($InstallDependencies) { '1' } else { '0' })
$env:MSYSTEM = 'UCRT64'
$env:CHERE_INVOKING = '1'
$env:MSYS2_PATH_TYPE = 'inherit'
$Script = (Join-Path $Root 'tools\build_mpv_native.sh').Replace('\', '/')
& "$MsysRoot\usr\bin\bash.exe" --login $Script
if ($LASTEXITCODE -ne 0) { throw 'Patched MPV build failed.' }
Write-Host "Native RIFE MPV ready: $Output\mpv.exe"
