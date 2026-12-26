# Silent local fixtures exercise real MPV startup and queue reuse, without user media.
param([string]$Work, [string]$QueueScript)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
if(-not $Work){$Work=Join-Path $env:LOCALAPPDATA ('Temp/opencode/mpv-input-'+[guid]::NewGuid().ToString('N'))}
if(-not $QueueScript){$QueueScript=Join-Path $root 'native/mpv/rife_queue.lua'}
New-Item -ItemType Directory -Force $Work|Out-Null
$native=Join-Path $root 'dist/rife-desktop/runtime/mpv-native'
& "$native/ffmpeg.exe" -v error -f lavfi -i 'testsrc2=size=640x360:rate=24' -t 4 -an -c:v libx264 -preset ultrafast -g 24 -pix_fmt yuv420p -y "$Work/video.mp4"
if($LASTEXITCODE -ne 0){throw 'Silent fixture encoding failed'}
& "$native/ffmpeg.exe" -v error -i "$Work/video.mp4" -an -c:v copy -hls_time 1 -hls_list_size 0 -hls_segment_filename "$Work/part-%d.ts" -f hls -y "$Work/video.m3u8"
if($LASTEXITCODE -ne 0){throw 'HLS fixture packaging failed'}
& "$native/ffmpeg.exe" -v error -i "$Work/video.mp4" -an -c:v copy -seg_duration 1 -f dash -y "$Work/video.mpd"
if($LASTEXITCODE -ne 0){throw 'DASH fixture packaging failed'}
$env:RIFE_LOCAL_CONTROL=Join-Path $Work 'control.json'
$env:RIFE_NATIVE_SESSION='initial-fixture'
Remove-Item Env:RIFE_FRAME_SINK -ErrorAction SilentlyContinue
$args=@('--no-config','--load-scripts=no','--vo=gpu-next','--gpu-api=vulkan','--audio=no','--pause=yes','--keep-open=yes','--force-window=yes','--geometry=640x360',"--script=$QueueScript","--script=$root/tests/mpv_input_reload_harness.lua","--script-opts=fixture=$($Work.Replace('\','/'))","$Work/video.mp4")
$p=Start-Process "$native/mpv.exe" -ArgumentList $args -PassThru -RedirectStandardOutput "$Work/mpv.stdout" -RedirectStandardError "$Work/mpv.stderr"
[void]$p.Handle
try{
    if(-not $p.WaitForExit(30000)){$p.Kill();$p.WaitForExit();throw 'MPV input test timed out'}
    $p.Refresh()
    $stdout=Get-Content "$Work/mpv.stdout" -Raw
    $stderr=Get-Content "$Work/mpv.stderr" -Raw
    Write-Output $stdout
    if($stderr){Write-Output $stderr}
    if($p.ExitCode -ne 0 -or $stdout -notmatch 'INPUT_RELOAD_VERIFIED'){throw "MPV input regression failed. Evidence: $Work"}
    Write-Output "Evidence: $Work"
}finally{if(-not $p.HasExited){$p.Kill();$p.WaitForExit()}}
