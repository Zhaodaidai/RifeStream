param([Parameter(Mandatory=$true)][string]$Source)
$ErrorActionPreference='Stop'
$ProjectRoot=Split-Path -Parent $PSScriptRoot
if (([IO.File]::ReadAllText((Join-Path $Source 'MPV_VERSION'))).Trim() -ne '0.40.0') {throw 'Native patch requires MPV 0.40.0'}
foreach ($Relative in @('meson.build','filters/user_filters.h','filters/user_filters.c','filters/f_output_chain.c','video/decode/vd_lavc.c')) {
    $File = Join-Path $Source $Relative
    $Text = [IO.File]::ReadAllText($File).Replace('DISTILDRBA','RIFE').Replace('distildrba','rife')
    [IO.File]::WriteAllText($File,$Text,[Text.UTF8Encoding]::new($false))
}
$Pending=@{}
$Changes=@(
    @('meson.build',"    'video/filter/vf_format.c',","    'video/filter/vf_rife_cuda.c',"),
    @('filters/user_filters.h','extern const struct mp_user_filter_entry vf_format;','extern const struct mp_user_filter_entry vf_rife_cuda;'),
    @('filters/user_filters.c','    &vf_format,','    &vf_rife_cuda,')
)
foreach($Change in $Changes){
    $Path=Join-Path $Source $Change[0];$Text=[IO.File]::ReadAllText($Path)
    if($Text.Contains($Change[2])){continue}
    if(([regex]::Matches($Text,[regex]::Escape($Change[1]))).Count -ne 1){throw "Cannot safely patch $Path"}
    $Pending[$Path]=$Text.Replace($Change[1],$Change[1]+"`n"+$Change[2])
}
$Path=Join-Path $Source 'demux/demux_mkv.c'
if(Test-Path $Path){$Text=[IO.File]::ReadAllText($Path);foreach($Profile in @('ARIB_PROFILE_A','ARIB_PROFILE_C','UNKNOWN')){$Text=$Text.Replace("FF_PROFILE_$Profile","AV_PROFILE_$Profile")};$Pending[$Path]=$Text}
$Path=Join-Path $Source 'filters/f_output_chain.c';$Text=[IO.File]::ReadAllText($Path)
$Anchor='if (u == p->convert_wrapper) {';$Strict='if (u == p->convert_wrapper || strcmp(u->name, "rife-cuda") == 0) {'
if(-not $Text.Contains($Strict)){if(([regex]::Matches($Text,[regex]::Escape($Anchor))).Count -ne 2){throw 'Cannot safely patch native fail-closed policy'};$Pending[$Path]=$Text.Replace($Anchor,$Strict)}
$Path=Join-Path $Source 'video/decode/vd_lavc.c';$Text=[IO.File]::ReadAllText($Path);$Anchor='    if (hwdec->copying) {'
if(-not $Text.Contains('// Mobile-only headless CUDA device; preserve hardware frames.')){
    if(([regex]::Matches($Text,[regex]::Escape($Anchor))).Count -ne 1){throw 'Cannot safely patch headless CUDA device'}
    $Addition=@'
    // Mobile-only headless CUDA device; preserve hardware frames.
    const char *mobile = getenv("RIFE_FRAME_SINK");
    if (mobile && strcmp(mobile, "nvenc_ts") == 0 &&
        hwdec->lavc_device == AV_HWDEVICE_TYPE_CUDA && !hwdec->copying) {
        AVBufferRef *device = NULL;
        av_hwdevice_ctx_create(&device, AV_HWDEVICE_TYPE_CUDA, getenv("RIFE_GPU"), NULL, 0);
        return device;
    }

'@
    $Pending[$Path]=$Text.Replace($Anchor,$Addition+"`n"+$Anchor)
}
foreach($Path in $Pending.Keys){[IO.File]::WriteAllText($Path,$Pending[$Path],[Text.UTF8Encoding]::new($false))}
Copy-Item "$ProjectRoot\native\mpv\vf_rife_cuda.c" "$Source\video\filter\vf_rife_cuda.c" -Force
foreach($Name in @('rife_cuda.h','timing.h','frame_dispatch.h','output_audit.h','mobile_encode.h')){Copy-Item "$ProjectRoot\native\$Name" "$Source\video\filter\$Name" -Force}
Write-Output 'MPV native patch applied'
