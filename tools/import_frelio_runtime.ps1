param([Parameter(Mandatory=$true)][string]$FrelioRoot)
$ErrorActionPreference = 'Stop'
$Root = Split-Path -Parent $PSScriptRoot
$Runtime = Join-Path $Root 'dist\rife-desktop\runtime\mpv-native'
$Models = Join-Path $Root 'native\models\rife'
New-Item -ItemType Directory -Force -Path $Runtime,$Models | Out-Null
foreach ($Name in @('aji.dll','aji_trt.dll','nvinfer_11.dll','cudart64_13.dll')) {
    Copy-Item -LiteralPath "$FrelioRoot\runtime\animejanai\inference\$Name" -Destination $Runtime -Force
}
$Hashes = @{}
foreach ($Name in @('rife_v4.25.onnx','rife_v4.22_lite.onnx')) {
    Copy-Item -LiteralPath "$FrelioRoot\runtime\animejanai\rife\$Name" -Destination $Models -Force
    $Hashes[$Name] = (Get-FileHash -LiteralPath "$Models\$Name" -Algorithm SHA256).Hash.ToLowerInvariant()
}
[IO.File]::WriteAllText("$Models\SHA256.json",($Hashes | ConvertTo-Json),[Text.UTF8Encoding]::new($false))
Write-Host 'Imported Frelio native RIFE runtime and both models.'
