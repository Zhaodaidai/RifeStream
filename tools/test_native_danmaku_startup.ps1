# Silent, local-only regression for slow MPV IPC/window startup and cancellation.
param([string]$Executable, [string]$Root, [string]$Work)
$ErrorActionPreference='Stop'
if(-not $Root){$Root=Split-Path -Parent $PSScriptRoot}
if(-not $Executable){$Executable=Join-Path $Root 'dist/rife-desktop/rife.exe'}
if(-not $Work){$Work=Join-Path $env:LOCALAPPDATA ('Temp/opencode/danmaku-startup-'+[guid]::NewGuid().ToString('N'))}
New-Item -ItemType Directory -Force -Path $Work|Out-Null
$utf8=[Text.UTF8Encoding]::new($false)
$native=Join-Path $Root 'dist/rife-desktop/runtime/mpv-native'
$media=Join-Path $Work 'silent.mp4'
& "$native/ffmpeg.exe" -v error -f lavfi -i 'testsrc2=size=640x360:rate=60' -t 20 -an -c:v libx264 -preset ultrafast -pix_fmt yuv420p -y $media
if($LASTEXITCODE -ne 0){throw 'Could not create silent video fixture'}
$results=@()
foreach($case in @('late-window','close-before-window','late-ipc')){
    $dir=Join-Path $Work $case
    New-Item -ItemType Directory -Path $dir|Out-Null
    $pipeName='rife-startup-'+[guid]::NewGuid().ToString('N')
    $pipe="\\.\pipe\$pipeName"
    $report=Join-Path $dir 'report.json'
    $env:RIFE_DANMAKU=Join-Path $dir 'control.json'
    $data=Join-Path $dir 'data.json'
    [IO.File]::WriteAllText($data,'{"settings":{},"entries":[{"time":0,"end":20,"mode":1,"color":16777215,"width":150,"y":200,"text":"Native startup regression"}]}',$utf8)
    [IO.File]::WriteAllText($env:RIFE_DANMAKU,(@{revision=1;session_id='startup-test';data_path=$data;state='ready';settings=@{enabled=$true;fontSize=24;area=100};count=1;scheduled=1}|ConvertTo-Json -Depth 10),$utf8)
    $arguments=@('--no-config','--load-scripts=no','--vo=gpu-next','--gpu-api=vulkan','--audio=no','--idle=yes','--force-window=no',"--script=$Root/native/mpv/danmaku.lua")
    if($case -eq 'late-ipc'){
        $delayed=Join-Path $dir 'delayed-ipc.lua'
        $literal=($pipe|ConvertTo-Json -Compress)
        [IO.File]::WriteAllText($delayed,"local mp = require 'mp'`nmp.add_timeout(12.5, function() mp.set_property('input-ipc-server', $literal) end)`n",$utf8)
        $arguments+="--script=$delayed"
    }else{$arguments+="--input-ipc-server=$pipe"}
    $mpv=$null;$overlay=$null;$ipc=$null
    try{
        $mpv=Start-Process "$native/mpv.exe" -ArgumentList $arguments -PassThru -RedirectStandardOutput (Join-Path $dir 'mpv.stdout') -RedirectStandardError (Join-Path $dir 'mpv.stderr')
        $overlay=Start-Process $Executable -ArgumentList @('--pc-danmaku','--pid',$mpv.Id,'--ipc',$pipe,'--report',$report) -PassThru -RedirectStandardOutput (Join-Path $dir 'overlay.stdout') -RedirectStandardError (Join-Path $dir 'overlay.stderr')
        # Deliberately exceed both former ten-second deadlines.
        if($case -ne 'close-before-window'){
            if($overlay.WaitForExit(12500)){throw "Renderer exited while MPV was still starting: $([IO.File]::ReadAllText((Join-Path $dir 'overlay.stderr')))"}
            $waiting=Get-Content $report -Raw|ConvertFrom-Json
            if($waiting.state -ne 'waiting'){throw "Missing explicit startup state: $($waiting|ConvertTo-Json -Compress)"}
        }
        $ipc=[IO.Pipes.NamedPipeClientStream]::new('.',$pipeName,[IO.Pipes.PipeDirection]::InOut)
        $ipc.Connect(10000)
        $writer=[IO.StreamWriter]::new($ipc,$utf8,4096,$true);$writer.AutoFlush=$true
        $reader=[IO.StreamReader]::new($ipc,$utf8,$false,4096,$true)
        function Command($cmd){
            $writer.WriteLine((@{command=$cmd}|ConvertTo-Json -Depth 10 -Compress))
            do{$line=$reader.ReadLine();if($null -eq $line){throw 'IPC closed before command response'};$reply=$line|ConvertFrom-Json}while($null -eq $reply.error)
            if($reply.error -ne 'success'){throw $line}
        }
        if($case -eq 'close-before-window'){
            $writer.WriteLine('{"command":["quit"]}')
            if(-not $overlay.WaitForExit(5000)){throw 'Renderer did not exit promptly with unopened MPV'}
            $state=Get-Content $report -Raw|ConvertFrom-Json
            if($state.state -ne 'stopped'){throw "Closing during startup was treated as a failure: $($state|ConvertTo-Json -Compress)"}
        }else{
            Command @('loadfile',$media,'replace')
            $deadline=[Diagnostics.Stopwatch]::StartNew()
            do{
                Start-Sleep -Milliseconds 100
                if($overlay.HasExited){throw "Renderer exited after loading video: $([IO.File]::ReadAllText((Join-Path $dir 'overlay.stderr')))"}
                $state=Get-Content $report -Raw|ConvertFrom-Json
            }while(($state.state -ne 'ready' -or -not $state.moving -or $state.submitted -lt 10) -and $deadline.Elapsed.TotalSeconds -lt 10)
            if($state.state -ne 'ready' -or -not $state.moving -or $state.submitted -lt 10){throw "Renderer did not attach after slow startup: $($state|ConvertTo-Json -Compress)"}
            $writer.WriteLine('{"command":["quit"]}')
            if(-not $overlay.WaitForExit(5000)){throw 'Renderer did not exit after playback stopped'}
            $stopped=Get-Content $report -Raw|ConvertFrom-Json
            if($stopped.state -eq 'failed'){throw 'Normal playback shutdown reported a renderer failure'}
        }
        $results+=@{case=$case;passed=$true;state=$state}
    }finally{
        if($ipc){$ipc.Dispose()}
        foreach($child in @($overlay,$mpv)){if($child -and -not $child.HasExited){$child.Kill();$child.WaitForExit()}}
    }
}
[IO.File]::WriteAllText((Join-Path $Work 'result.json'),(@{passed=$true;cases=$results}|ConvertTo-Json -Depth 12),$utf8)
Write-Output "Evidence: $Work"
Get-Content (Join-Path $Work 'result.json') -Raw
