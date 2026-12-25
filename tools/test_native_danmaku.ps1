# Silent synthetic fixture; never reads user media, credentials, or source settings.
param([string]$Work, [string]$Executable, [switch]$Rife)
$ErrorActionPreference='Stop'
$utf8=[Text.UTF8Encoding]::new($false)
function JsonFile($name,$v){[IO.File]::WriteAllText((Join-Path $Work $name),($v|ConvertTo-Json -Depth 20 -Compress),$utf8)}
$pipeName='rife-danmaku-test-'+[guid]::NewGuid().ToString('N')
$root=Split-Path -Parent $PSScriptRoot
if(-not $Work){$Work=Join-Path $env:LOCALAPPDATA ('Temp/opencode/native-danmaku-'+[guid]::NewGuid().ToString('N'))}
New-Item -ItemType Directory -Force -Path $Work|Out-Null
if(-not $Executable){$Executable=Join-Path $root 'dist/rife-desktop/rife.exe'}
if(-not (Test-Path $Executable)){throw 'Build the desktop executable first.'}
$native=Join-Path $root 'dist/rife-desktop/runtime/mpv-native'
& "$native/ffmpeg.exe" -v error -f lavfi -i 'testsrc2=size=1920x1080:rate=24' -t 24 -an -c:v libx264 -preset ultrafast -crf 28 -pix_fmt yuv420p -y (Join-Path $Work 'synthetic.mp4')
if($LASTEXITCODE -ne 0){throw 'Could not generate silent synthetic fixture.'}
$env:PATH="$native;$env:PATH"
Remove-Item Env:RIFE_FRAME_SINK -ErrorAction SilentlyContinue
$filter=@()
if($Rife){
    $env:RIFE_NATIVE_DLL="$native/rife_cuda.dll"
    $env:RIFE_AJI_DLL="$native/aji.dll"
    $env:RIFE_NATIVE_MODEL=Join-Path $root 'dist/rife-desktop/resources/models/rife/rife_v4.25.onnx'
    $env:RIFE_NATIVE_CONFIG=Join-Path $Work 'rife.conf'
    [IO.File]::WriteAllText($env:RIFE_NATIVE_CONFIG,"[global]`nconfig_version=3`nbackend=TensorRT`nlogging=yes`nnative=on`nreuse_held_frames=no`n`n[slot_1]`nprofile_name=RIFE native`nchain_1_upscale=no`nchain_1_rife=yes`nchain_1_rife_model=425`nchain_1_rife_factor_numerator=2`nchain_1_rife_factor_denominator=1`nchain_1_rife_before_upscale=yes`nchain_1_rife_scene_detect_threshold=0.15`n",$utf8)
    $env:RIFE_NATIVE_WIDTH='1920';$env:RIFE_NATIVE_HEIGHT='1088'
    $env:RIFE_OUTPUT_WIDTH='1920';$env:RIFE_OUTPUT_HEIGHT='1080'
    $env:RIFE_FACTOR_NUM='3';$env:RIFE_FACTOR_DEN='1';$env:RIFE_FXFG='1'
    $env:RIFE_SCENE_MODE='1';$env:RIFE_GPU='0'
    $filter=@('--vf=@rife:rife-cuda')
}
$env:RIFE_DANMAKU=Join-Path $Work 'control.json'
$entries=@(0..35|ForEach-Object{@{time=0.;end=80.;mode=1;color=16777215;width=180.;y=($_%12)*38.;text="native smooth motion $_"}})
JsonFile 'data.json' @{settings=@{};entries=$entries}
JsonFile 'control.json' @{revision=1;session_id='native-test';data_path=(Join-Path $Work 'data.json');settings=@{enabled=$true;fontSize=24};state='ready';count=36;scheduled=36}
$mpv=$null;$overlay=$null;$ipc=$null
try {
    $mpv=Start-Process "$root/dist/rife-desktop/runtime/mpv-native/mpv.exe" -ArgumentList (@('--no-config','--load-scripts=no','--vo=gpu-next','--gpu-api=vulkan','--audio=no','--force-window=yes','--geometry=960x540','--keep-open=yes',"--input-ipc-server=\\.\pipe\$pipeName","--script=$root/native/mpv/danmaku.lua",'--msg-level=all=warn','--hwdec=nvdec','--hwdec-software-fallback=no') + $filter + @((Join-Path $Work 'synthetic.mp4'))) -PassThru -RedirectStandardOutput (Join-Path $Work 'mpv.stdout') -RedirectStandardError (Join-Path $Work 'mpv.stderr')
    $ipc=[IO.Pipes.NamedPipeClientStream]::new('.',$pipeName,[IO.Pipes.PipeDirection]::InOut)
    $ipc.Connect(10000)
    $writer=[IO.StreamWriter]::new($ipc,$utf8,4096,$true);$writer.AutoFlush=$true
    $reader=[IO.StreamReader]::new($ipc,$utf8,$false,4096,$true)
    function Command($cmd){$writer.WriteLine((@{command=$cmd}|ConvertTo-Json -Depth 12 -Compress));do{$line=$reader.ReadLine();if($null -eq $line){throw 'ipc closed'};$v=$line|ConvertFrom-Json}while($null -eq $v.error);if($v.error -ne 'success'){throw ($line+' command='+($cmd|ConvertTo-Json -Compress))};return $v.data}
    $overlay=Start-Process $Executable -ArgumentList @('--pc-danmaku','--pid',$mpv.Id,'--ipc',"\\.\pipe\$pipeName",'--report',(Join-Path $Work 'report.json'),'--capture',(Join-Path $Work 'glyphs.png')) -PassThru -RedirectStandardOutput (Join-Path $Work 'overlay.stdout') -RedirectStandardError (Join-Path $Work 'overlay.stderr')
    Start-Sleep -Seconds 3
    $overlay.Refresh()
    $cpuStart = $overlay.TotalProcessorTime.TotalMilliseconds
    $sampleClock = [Diagnostics.Stopwatch]::StartNew()
    Start-Sleep -Seconds 5
    $overlay.Refresh()
    $cpuMilliseconds = $overlay.TotalProcessorTime.TotalMilliseconds - $cpuStart
    $cpuSampleSeconds = $sampleClock.Elapsed.TotalSeconds
    if($overlay.HasExited){throw "native exited: $([IO.File]::ReadAllText((Join-Path $Work 'overlay.stderr')))"}
    $steady=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if($steady.submitted -lt 30 -or $steady.fps -lt 20){throw "no frame cadence: $($steady|ConvertTo-Json -Compress)"}
    $hwdec=Command @('get_property','hwdec-current')
    $outputFps=Command @('get_property','estimated-vf-fps')
    if($hwdec -ne 'nvdec' -or ($Rife -and $outputFps -lt 70)){throw "RIFE not active: hwdec=$hwdec fps=$outputFps"}
    JsonFile 'steady.json' $steady
    Command @('set_property','pause',$true)|Out-Null
    Start-Sleep -Seconds 2
    $a=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    $pauseDeadline=[Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 250
        $a=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    } while($a.moving -and $pauseDeadline.Elapsed.TotalSeconds -lt 8)
    if($a.moving){throw 'pause state did not reach native renderer'}
    Start-Sleep -Milliseconds 750
    $b=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if($a.submitted -ne $b.submitted){throw 'pause did not stop submissions'}
    Command @('set_property','pause',$false)|Out-Null
    Command @('set_property','speed',2.0)|Out-Null
    Start-Sleep -Seconds 2
    $fast=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    JsonFile 'fast.json' $fast
    Command @('script-message-to','danmaku','rife-danmaku-toggle')|Out-Null
    Start-Sleep -Seconds 2
    $hidden=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if($hidden.shown){throw 'toggle did not hide compositor'}
    Command @('script-message-to','danmaku','rife-danmaku-toggle')|Out-Null
    Start-Sleep -Seconds 2
    $resumed=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if(-not $resumed.shown -or -not $resumed.moving){throw 'toggle did not resume compositor'}
    Command @('set_property','speed',1.0)|Out-Null
    Command @('seek',3.0,'absolute+exact')|Out-Null
    $seekDeadline=[Diagnostics.Stopwatch]::StartNew()
    do {
        Start-Sleep -Milliseconds 100
        $seek=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    } while(((-not $seek.moving) -or $seek.position -lt 3) -and $seekDeadline.Elapsed.TotalSeconds -lt 8)
    if(-not $seek.moving -or $seek.position -lt 3 -or $seek.position -gt 6){throw "seek sync invalid: $($seek.position)"}
    Command @('set_property','window-scale',0.5)|Out-Null
    Start-Sleep -Seconds 2
    Command @('loadfile',(Join-Path $Work 'synthetic.mp4'),'replace')|Out-Null
    Start-Sleep -Seconds 3
    $reloaded=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if(-not $reloaded.shown -or -not $reloaded.moving -or $reloaded.position -gt 5){throw 'reload did not restore native scene'}
    $resized=Get-Content (Join-Path $Work 'report.json') -Raw|ConvertFrom-Json
    if($overlay.HasExited -or -not (Test-Path (Join-Path $Work 'glyphs.png'))){throw 'Native rendering/capture unavailable'}
    Command @('quit')|Out-Null
    if(-not $overlay.WaitForExit(10000)){throw 'Native compositor did not exit with MPV'}
    $overlay.Refresh()
    if($null -ne $overlay.ExitCode -and $overlay.ExitCode -ne 0){throw ("Native compositor failed on shutdown: $($overlay.ExitCode) $([IO.File]::ReadAllText((Join-Path $Work 'overlay.stderr')))")}
    JsonFile 'result.json' @{passed=$true;cpuMilliseconds=$cpuMilliseconds;cpuSampleSeconds=$cpuSampleSeconds;singleCorePercent=($cpuMilliseconds / ($cpuSampleSeconds * 10));hwdec=$hwdec;outputFps=$outputFps;seek=$seek;reloaded=$reloaded;steady=$steady;fast=$fast;paused=$a;resumed=$resumed;capture=(Join-Path $Work 'glyphs.png')}
    Write-Output "Evidence: $Work"
    Get-Content (Join-Path $Work 'result.json') -Raw
} finally {
    if($ipc){$ipc.Dispose()}
    foreach($child in @($overlay,$mpv)){if($child -and -not $child.HasExited){$child.Kill();$child.WaitForExit()}}
}
