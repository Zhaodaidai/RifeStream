param([string]$Executable)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
$Destination = Join-Path $ProjectRoot 'dist\rife-desktop'
$ModelAssets = Join-Path $Destination 'resources\models'
New-Item -ItemType Directory -Force -Path $ModelAssets | Out-Null
foreach ($Asset in @('distildrba-v2-lite.json', 'distildrba-v2-lite.graph.pb', 'distildrba-v2-lite.safetensors')) {
    Copy-Item -LiteralPath (Join-Path "$ProjectRoot\native\models" $Asset) -Destination $ModelAssets -Force
}
if (-not (Test-Path "$Destination\runtime\mpv-native\mpv.exe")) {
    throw 'Install native MPV dependencies in dist/rife-desktop/runtime/mpv-native first.'
}
$ModelDirectory = Join-Path $Destination '.engines\native'
$ModelFiles = @(Get-ChildItem -LiteralPath $ModelDirectory -Filter '*.onnx' -File)
$ModelDigests = @{}
foreach ($ModelFile in $ModelFiles) {
    $ModelDigests[(Get-FileHash -LiteralPath $ModelFile.FullName -Algorithm SHA256).Hash] = $true
}
foreach ($Manifest in Get-ChildItem -LiteralPath $ModelDirectory -Filter '*.json' -File) {
    $Configuration = (Get-Content -LiteralPath $Manifest.FullName -Raw -Encoding UTF8 | ConvertFrom-Json).configuration
    if ($Configuration.abi -eq 2 -and $Configuration.model -eq 'distildrba-v2-lite') {
        if (-not $ModelDigests.ContainsKey([string]$Configuration.onnx)) {
            throw "Missing ONNX asset for $($Configuration.width)x$($Configuration.height): SHA256 $($Configuration.onnx). Restore the model in $ModelDirectory before packaging."
        }
    }
}
if ($Executable) { Copy-Item -LiteralPath $Executable -Destination "$Destination\rife.exe" -Force }
$Resources = Join-Path $Destination 'resources\mpv'
New-Item -ItemType Directory -Force -Path "$Resources\thumbfast" | Out-Null
foreach ($Script in @('status.lua','rife_queue.lua','danmaku.lua','danmaku_native.lua','thumbfast\thumbfast.lua')) {
    Copy-Item -LiteralPath (Join-Path "$ProjectRoot\native\mpv" $Script) -Destination (Join-Path $Resources $Script) -Force
}
foreach ($License in @('LICENSE','LICENSE.md','LICENSE.txt')) {
    $Source = Join-Path "$ProjectRoot\native\mpv\thumbfast" $License
    if (Test-Path $Source) { Copy-Item -LiteralPath $Source -Destination "$Resources\thumbfast" -Force }
}
$Check = [Diagnostics.Process]::new()
try {
    $Check.StartInfo = [Diagnostics.ProcessStartInfo]::new("$Destination\rife.exe", '--check')
    $Check.StartInfo.UseShellExecute = $false
    $Check.StartInfo.CreateNoWindow = $true
    $Check.StartInfo.RedirectStandardOutput = $true
    $Check.StartInfo.RedirectStandardError = $true
    [void]$Check.Start()
    $Stdout = $Check.StandardOutput.ReadToEndAsync()
    $Stderr = $Check.StandardError.ReadToEndAsync()
    $Check.WaitForExit()
    Write-Host $Stdout.Result.TrimEnd()
    if ($Stderr.Result) { Write-Host $Stderr.Result.TrimEnd() }
    if ($Check.ExitCode -ne 0) { throw "Portable desktop dependency check failed: $($Check.ExitCode)" }
} finally { $Check.Dispose() }
$Files = @((Get-Item "$Destination\rife.exe")) + $ModelFiles + @(Get-ChildItem "$Destination\runtime", "$Destination\resources" -Recurse -File |
    Where-Object { -not $_.FullName.StartsWith("$Destination\runtime\mpv-native\portable_config\cache\", [StringComparison]::OrdinalIgnoreCase) })
$Checksums = foreach ($File in $Files) {
    $Relative = $File.FullName.Substring($Destination.Length + 1).Replace('\','/')
    "$((Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $Relative"
}
[IO.File]::WriteAllText("$Destination\SHA256SUMS.txt", ($Checksums -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
Write-Host "Portable desktop ready: $Destination\rife.exe"
