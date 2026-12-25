param([string]$Executable)
$ErrorActionPreference = 'Stop'
$ProjectRoot = Split-Path -Parent $PSScriptRoot
$Destination = Join-Path $ProjectRoot 'dist\rife-desktop'
if (-not (Test-Path "$Destination\runtime\sources\rife-sources.exe")) { throw 'Build source helper with tools/build_sources.ps1 first.' }
$ModelAssets = Join-Path $Destination 'resources\models\rife'
New-Item -ItemType Directory -Force -Path $ModelAssets | Out-Null
Copy-Item -LiteralPath "$ProjectRoot\native\models\rife\rife_v4.25.onnx", "$ProjectRoot\native\models\rife\rife_v4.22_lite.onnx", "$ProjectRoot\native\models\rife\SHA256.json" -Destination $ModelAssets -Force
$ModelFiles = @(Get-ChildItem -LiteralPath $ModelAssets -File)
if (-not (Test-Path "$Destination\runtime\mpv-native\rife_cuda.dll")) { throw 'Build native CUDA RIFE first.' }
if ($Executable) {
    $Live = Join-Path $Destination 'rife.exe'
    if (-not (Test-Path $Live) -or (Get-FileHash -LiteralPath $Live).Hash -ne (Get-FileHash -LiteralPath $Executable).Hash) {
        $Staged = Join-Path $Destination ('rife-stage-' + [guid]::NewGuid().ToString('N') + '.exe')
        Copy-Item -LiteralPath $Executable -Destination $Staged
        if (Test-Path $Live) {
            $Backups = Join-Path $env:LOCALAPPDATA 'rife\build\package-backups'
            New-Item -ItemType Directory -Force -Path $Backups | Out-Null
            Move-Item -LiteralPath $Live -Destination (Join-Path $Backups ('rife-' + [guid]::NewGuid().ToString('N') + '.exe'))
        }
        Move-Item -LiteralPath $Staged -Destination $Live
    }
}
$Resources = Join-Path $Destination 'resources\mpv'
New-Item -ItemType Directory -Force -Path $Resources | Out-Null
foreach ($Script in @('status.lua','rife_queue.lua','danmaku.lua')) {
    Copy-Item -LiteralPath (Join-Path "$ProjectRoot\native\mpv" $Script) -Destination (Join-Path $Resources $Script) -Force
}
# Retire the obsolete PC fallback bridge from existing portable installations.
$ObsoleteBridge = Join-Path $Resources 'danmaku_native.lua'
if (Test-Path -LiteralPath $ObsoleteBridge) { Remove-Item -LiteralPath $ObsoleteBridge -Force }
# Preserve fast drag previews, but finish a split-track drag with an exact seek.
$Timeline = Join-Path $Destination 'runtime/mpv-native/portable_config/scripts/uosc/elements/Timeline.lua'
if (Test-Path -LiteralPath $Timeline) {
    $Ui = [IO.File]::ReadAllText($Timeline)
    if (-not $Ui.Contains('rife_exact_target')) {
        $Seek = "mp.commandv('seek', self:get_time_at_x(cursor.x), fast and 'absolute+keyframes' or 'absolute+exact')"
        $Resume = "mp.set_property_native('pause', self.pressed.pause)"
        if ($Ui.Contains($Seek) -and $Ui.Contains($Resume)) {
            $Remember = "if self.pressed then self.pressed.rife_exact_target = fast and self:get_time_at_x(cursor.x) or nil end"
            $Finish = "if self.pressed.rife_exact_target and #(mp.get_property_native('audio-files') or {}) > 0 then mp.commandv('seek', self.pressed.rife_exact_target, 'absolute+exact') end"
            $Ui = $Ui.Replace($Seek, "$Remember`n`t`t$Seek").Replace($Resume, "$Finish`n`t`t$Resume")
            $BackupDir = Join-Path $env:LOCALAPPDATA 'rife/build/package-backups'
            New-Item -ItemType Directory -Force -Path $BackupDir | Out-Null
            $Backup = Join-Path $BackupDir ('Timeline-' + [guid]::NewGuid().ToString('N') + '.lua')
            [IO.File]::WriteAllText("$Timeline.tmp", $Ui, [Text.UTF8Encoding]::new($false))
            [IO.File]::Replace("$Timeline.tmp", $Timeline, $Backup)
        } else { Write-Warning 'Unrecognized uosc Timeline.lua; skipping seek patch.' }
    }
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
$Files = @((Get-Item "$Destination\rife.exe")) + @(Get-ChildItem "$Destination\runtime", "$Destination\resources" -Recurse -File |
    Where-Object { -not $_.FullName.StartsWith("$Destination\runtime\mpv-native\portable_config\cache\", [StringComparison]::OrdinalIgnoreCase) })
$Checksums = foreach ($File in $Files) {
    $Relative = $File.FullName.Substring($Destination.Length + 1).Replace('\','/')
    "$((Get-FileHash -LiteralPath $File.FullName -Algorithm SHA256).Hash.ToLowerInvariant())  $Relative"
}
[IO.File]::WriteAllText("$Destination\SHA256SUMS.txt", ($Checksums -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
Write-Host "Portable desktop ready: $Destination\rife.exe"
