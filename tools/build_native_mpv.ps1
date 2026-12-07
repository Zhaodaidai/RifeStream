param(
    [Parameter(Mandatory = $true)][string]$TensorRT,
    [string]$Cuda = $env:CUDA_PATH,
    [string]$MsysRoot = 'C:\msys64',
    [string]$BuildRoot = "$env:LOCALAPPDATA\rife\native-build",
    [switch]$InstallDependencies
)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\toolchain_env.ps1"
$Output = Join-Path $Root 'dist\rife-desktop\runtime\mpv-native'
if (-not $Cuda -or -not (Test-Path "$Cuda\include\cuda_runtime_api.h")) {
    throw 'Pass CUDA 12 development headers/import libraries with -Cuda or CUDA_PATH. NVRTC compiles kernels at runtime; nvcc is not required.'
}
if (-not (Test-Path "$TensorRT\include\NvInfer.h")) {
    throw 'Pass the extracted TensorRT 10 Windows x64 SDK directory with -TensorRT.'
}
if (-not (Test-Path "$MsysRoot\usr\bin\bash.exe")) {
    throw 'Install MSYS2 x64, update it with pacman -Syu, then pass -MsysRoot.'
}
if ($BuildRoot.StartsWith('\\')) {
    throw '-BuildRoot must be a local NTFS directory, not a UNC share.'
}
New-Item -ItemType Directory -Force -Path $BuildRoot, $Output | Out-Null
New-Item -ItemType Directory -Force -Path "$BuildRoot\native-source" | Out-Null
Copy-Item "$Root\native\*" "$BuildRoot\native-source" -Recurse -Force -Exclude 'rust-core'
$CoreSource = "$BuildRoot\native-source\rust-core"
New-Item -ItemType Directory -Force -Path $CoreSource | Out-Null
Copy-Item "$Root\native\rust-core\Cargo.toml", "$Root\native\rust-core\Cargo.lock", "$Root\native\rust-core\src" $CoreSource -Recurse -Force
& cmake --fresh -S "$BuildRoot\native-source" -B "$BuildRoot\cuda-build" -G 'Visual Studio 17 2022' -A x64 `
    "-DTENSORRT_ROOT=$TensorRT" "-DCUDA_ROOT=$Cuda"
if ($LASTEXITCODE -ne 0) { throw 'CUDA/TensorRT CMake configure failed. Install VS 2022 Desktop development with C++.' }
& cmake --build "$BuildRoot\cuda-build" --config Release --parallel
if ($LASTEXITCODE -ne 0) { throw 'CUDA/TensorRT backend build failed.' }
Copy-Item "$BuildRoot\cuda-build\Release\distildrba_cuda.dll" $Output -Force
# A single CUDA/TensorRT runtime. Do not copy the SDK's unrelated DLLs.
$ExistingRuntime = $Output
$RuntimeNames = @('nvinfer_10.dll', 'nvinfer_plugin_10.dll', 'nvinfer_builder_resource_10.dll',
    'nvonnxparser_10.dll', 'cublas64_12.dll', 'cublasLt64_12.dll')
foreach ($Name in $RuntimeNames) {
    $Destination = Join-Path $Output $Name
    if (Test-Path -LiteralPath $Destination) { continue }
    $Source = @("$TensorRT\$Name", "$TensorRT\lib\$Name", "$TensorRT\bin\$Name", "$Cuda\bin\$Name") |
        Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
    if (-not $Source) { throw "Required runtime library missing: $Name" }
    Copy-Item -LiteralPath $Source -Destination $Destination
}
if (-not (Test-Path "$Output\cudart64_12.dll")) {
    Copy-Item "$Cuda\bin\cudart64_12.dll" $Output -Force
}
if (-not (Test-Path "$Output\nvrtc64_120_0.dll")) {
    Get-ChildItem "$Cuda\bin\nvrtc*.dll" -ErrorAction Stop | Copy-Item -Destination $Output -Force
}
if (-not (Test-Path "$Output\nvrtc-builtins64_128.dll") -and -not (Get-ChildItem "$Output\nvrtc-builtins*.dll" -ErrorAction SilentlyContinue)) { throw 'NVRTC builtins runtime DLL is missing.' }
$Trtexec = @("$ExistingRuntime\trtexec.exe", "$TensorRT\bin\trtexec.exe", "$TensorRT\lib\trtexec.exe") | Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Trtexec) { throw 'TensorRT SDK does not contain trtexec.exe.' }
if ([IO.Path]::GetFullPath($Trtexec) -ne [IO.Path]::GetFullPath("$Output\trtexec.exe")) { Copy-Item $Trtexec $Output -Force }
$env:DISTILDRBA_NATIVE_PROJECT = $Root
$env:DISTILDRBA_NATIVE_BUILD = $BuildRoot
$env:DISTILDRBA_NATIVE_INSTALL_DEPS = $(if ($InstallDependencies) { '1' } else { '0' })
$env:MSYSTEM = 'UCRT64'
$env:CHERE_INVOKING = '1'
$env:MSYS2_PATH_TYPE = 'inherit'
$Script = (Join-Path $Root 'tools\build_mpv_native.sh').Replace('\', '/')
& "$MsysRoot\usr\bin\bash.exe" --login $Script
if ($LASTEXITCODE -ne 0) { throw 'Patched MPV build failed.' }
Write-Host "Native MPV ready: $Output\mpv.exe"
Write-Host 'Use native MPV. First playback builds a GPU-specific TensorRT engine.'
