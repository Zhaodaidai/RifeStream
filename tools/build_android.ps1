param([switch]$SkipTests)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
. "$PSScriptRoot\toolchain_env.ps1"
$AndroidRoot = Join-Path $ProjectRoot 'apps\android'
$BundledJdk = Join-Path $RifeToolchains 'android-build\jdk\jdk-21.0.13.1+2'
$BundledSdk = Join-Path $RifeToolchains 'android-build\sdk'
if (Test-Path "$BundledJdk\bin\java.exe") { $env:JAVA_HOME = $BundledJdk }
if (Test-Path $BundledSdk) { $env:ANDROID_HOME = $BundledSdk; $env:ANDROID_SDK_ROOT = $BundledSdk }
Push-Location $AndroidRoot
try {
    $Tasks = @(':app:assembleStandardDebug')
    if (-not $SkipTests) { $Tasks += ':akdanmaku:testDebugUnitTest', ':app:testStandardDebugUnitTest' }
    & .\gradlew.bat @Tasks --no-daemon --max-workers=2
    if ($LASTEXITCODE -ne 0) { throw 'Android build/tests failed' }
    $Destination = Join-Path $ProjectRoot 'dist\android'
    New-Item -ItemType Directory -Force -Path $Destination | Out-Null
    $ChecksumFile = Join-Path $Destination 'SHA256SUMS.txt'
    $Checksums = @()
    if (Test-Path $ChecksumFile) { $Checksums = @(Get-Content -LiteralPath $ChecksumFile) }
    foreach ($Abi in @('arm64-v8a', 'universal')) {
        $Source = Join-Path $AndroidRoot "app\build\outputs\apk\standard\debug\app-standard-$Abi-debug.apk"
        $FileName = "rife-$Abi.apk"
        $Target = Join-Path $Destination $FileName
        Copy-Item -LiteralPath $Source -Destination $Target -Force
        $Digest = (Get-FileHash -LiteralPath $Target -Algorithm SHA256).Hash.ToLowerInvariant()
        $Checksums = @($Checksums | Where-Object { -not $_.EndsWith("  $FileName") })
        $Checksums += "$Digest  $FileName"
    }
    [IO.File]::WriteAllText($ChecksumFile, ($Checksums -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
} finally { Pop-Location }
