# Silent synthetic GPU regression: every preset starts at the top without resizing text.
param([string]$Executable, [string]$Work)
$ErrorActionPreference='Stop'
$root=Split-Path -Parent $PSScriptRoot
if(-not $Executable){$Executable=Join-Path $root 'dist/rife-desktop/rife.exe'}
if(-not $Work){$Work=Join-Path $env:LOCALAPPDATA ('Temp/opencode/danmaku-area-'+[guid]::NewGuid().ToString('N'))}
New-Item -ItemType Directory -Force -Path $Work|Out-Null
$utf8=[Text.UTF8Encoding]::new($false)
$native=Join-Path $root 'dist/rife-desktop/runtime/mpv-native'
$media=Join-Path $Work 'silent.mp4'
& "$native/ffmpeg.exe" -v error -f lavfi -i 'testsrc2=size=1280x720:rate=24' -t 4 -an -c:v libx264 -preset ultrafast -pix_fmt yuv420p -y $media
if($LASTEXITCODE -ne 0){throw 'Could not generate silent video fixture'}
Add-Type -AssemblyName System.Drawing
function Bounds($path){
    $image=[Drawing.Bitmap]::new($path)
    try{
        $left=$image.Width;$top=$image.Height;$right=-1;$bottom=-1
        for($y=0;$y -lt $image.Height;$y++){
            for($x=0;$x -lt $image.Width;$x++){
                if($image.GetPixel($x,$y).A -gt 0){
                    $left=[Math]::Min($left,$x);$right=[Math]::Max($right,$x)
                    $top=[Math]::Min($top,$y);$bottom=[Math]::Max($bottom,$y)
                }
            }
        }
        if($right -lt 0){throw "No visible glyphs: $path"}
        return "$left,$top,$($right-$left+1),$($bottom-$top+1)"
    }finally{$image.Dispose()}
}
$results=@();$mpv=$null;$overlay=$null
try{
    $data=Join-Path $Work 'data.json'
    $env:RIFE_DANMAKU=Join-Path $Work 'control.json'
    $pipe='\\.\pipe\rife-area-'+[guid]::NewGuid().ToString('N')
    foreach($area in @(100,75,50,25,10)){
        $capture=Join-Path $Work "area-$area.png"
        $report=Join-Path $Work "area-$area.json"
        $entries=@(
            @{time=0;end=80;mode=5;color=16777215;width=300;y=0;text='Area size regression'},
            # Intentionally invalid lanes must disappear whole, not leak half a row.
            @{time=0;end=80;mode=5;color=16777215;width=300;y=-12;text='Partial top row'},
            @{time=0;end=80;mode=4;color=16777215;width=300;y=(720*$area/100-12);text='Partial bottom row'}
        )
        [IO.File]::WriteAllText($data,(@{settings=@{};entries=$entries}|ConvertTo-Json -Depth 10),$utf8)
        [IO.File]::WriteAllText($env:RIFE_DANMAKU,(@{revision=$area;session_id='area-test';data_path=$data;state='ready';settings=@{enabled=$true;fontSize=24;area=$area};count=1;scheduled=1}|ConvertTo-Json -Depth 10),$utf8)
        if(-not $mpv){
            $mpv=Start-Process "$native/mpv.exe" -ArgumentList @('--no-config','--load-scripts=no','--vo=gpu-next','--gpu-api=vulkan','--audio=no','--force-window=yes','--geometry=960x540','--pause=yes','--keep-open=yes',"--input-ipc-server=$pipe","--script=$root/native/mpv/danmaku.lua",$media) -PassThru -RedirectStandardOutput (Join-Path $Work 'mpv.stdout') -RedirectStandardError (Join-Path $Work 'mpv.stderr')
        }
        # Allow the control bridge to publish the new revision before attachment.
        Start-Sleep -Milliseconds 750
        $overlay=Start-Process $Executable -ArgumentList @('--pc-danmaku','--pid',$mpv.Id,'--ipc',$pipe,'--report',$report,'--capture',$capture) -PassThru -RedirectStandardOutput (Join-Path $Work "overlay-$area.stdout") -RedirectStandardError (Join-Path $Work "overlay-$area.stderr")
        $deadline=[Diagnostics.Stopwatch]::StartNew()
        do{
            Start-Sleep -Milliseconds 100
            if($overlay.HasExited){throw "Renderer exited at area ${area}: $(Get-Content (Join-Path $Work "overlay-$area.stderr") -Raw)"}
            $ready=Test-Path $report
            if($ready){$state=Get-Content $report -Raw|ConvertFrom-Json;$ready=$state.state -eq 'ready' -and $state.submitted -gt 0}
        }while((-not $ready -or -not (Test-Path $capture)) -and $deadline.Elapsed.TotalSeconds -lt 15)
        if(-not $ready -or -not (Test-Path $capture)){throw "No rendered capture for area $area"}
        $overlay.Kill();$overlay.WaitForExit();$overlay=$null
        $bounds=Bounds $capture
        if([int]($bounds.Split(',')[1]) -gt 10){throw "Area does not start at the top: $area=$bounds"}
        if($results.Count -gt 0 -and $bounds -ne $results[0].bounds){throw "Area changed glyph bounds: $area=$bounds vs 100=$($results[0].bounds)"}
        $results+=@{area=$area;bounds=$bounds;capture=$capture}
    }
    [IO.File]::WriteAllText((Join-Path $Work 'result.json'),(@{passed=$true;cases=$results}|ConvertTo-Json -Depth 10),$utf8)
    Write-Output "Evidence: $Work"
    Get-Content (Join-Path $Work 'result.json') -Raw
}finally{
    foreach($child in @($overlay,$mpv)){if($child -and -not $child.HasExited){$child.Kill();$child.WaitForExit()}}
}
