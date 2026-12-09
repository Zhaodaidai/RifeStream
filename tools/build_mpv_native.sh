#!/usr/bin/env bash
set -euo pipefail

if [[ ${MSYSTEM:-} != UCRT64 ]]; then
    echo 'Run this script inside the MSYS2 UCRT64 shell, or use build_native_mpv.ps1.' >&2
    exit 1
fi
project=$(cygpath -u "${RIFE_NATIVE_PROJECT:?Missing project path}")
work=$(cygpath -u "${RIFE_NATIVE_BUILD:?Missing local build path}")
output="$project/dist/rife-desktop/runtime/mpv-native"
packages=(git mingw-w64-ucrt-x86_64-toolchain mingw-w64-ucrt-x86_64-meson
    mingw-w64-ucrt-x86_64-ninja mingw-w64-ucrt-x86_64-python
    mingw-w64-ucrt-x86_64-ffmpeg mingw-w64-ucrt-x86_64-libplacebo
    mingw-w64-ucrt-x86_64-libass mingw-w64-ucrt-x86_64-ffnvcodec-headers
    mingw-w64-ucrt-x86_64-luajit mingw-w64-ucrt-x86_64-vulkan-headers
    mingw-w64-ucrt-x86_64-vulkan-loader)
if [[ ${RIFE_NATIVE_INSTALL_DEPS:-0} == 1 ]]; then
    pacman -S --needed --noconfirm "${packages[@]}"
fi
for command in git meson ninja cc powershell.exe; do
    command -v "$command" >/dev/null || { echo "Missing $command; rerun PowerShell with -InstallDependencies" >&2; exit 1; }
done
pkg-config --exists ffnvcodec libavcodec libavfilter libplacebo libass || {
    echo 'Missing libraries; rerun PowerShell with -InstallDependencies' >&2
    exit 1
}
mkdir -p "$work" "$output"
if [[ ! -d "$work/mpv/.git" ]]; then
    git clone --branch v0.40.0 --depth 1 https://github.com/mpv-player/mpv.git "$work/mpv"
fi
[[ $(git -C "$work/mpv" describe --tags --exact-match HEAD) == v0.40.0 ]] || {
    echo 'Build directory contains an unexpected MPV revision; use a new -BuildRoot.' >&2
    exit 1
}
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$project/tools/patch_mpv_native.ps1")" -Source "$(cygpath -w "$work/mpv")"
options=(-Dbuildtype=release -Dlibmpv=false -Dvapoursynth=disabled
    -Dcuda-hwaccel=enabled -Dcuda-interop=enabled -Dvulkan=enabled -Dlua=luajit)
if [[ -f "$work/mpv-build/build.ninja" ]]; then
    meson setup --reconfigure --clearcache "$work/mpv-build" "$work/mpv" "${options[@]}"
else
    meson setup "$work/mpv-build" "$work/mpv" "${options[@]}"
fi
meson compile -C "$work/mpv-build"
if [[ -f "$output/mpv.exe" ]]; then mv "$output/mpv.exe" "$work/mpv-before-rife-$(date +%s).exe"; fi
cp "$work/mpv-build/mpv.exe" "$output/mpv.exe"
cmp -s /ucrt64/bin/ffprobe.exe "$output/ffprobe.exe" || cp --remove-destination /ucrt64/bin/ffprobe.exe "$output/ffprobe.exe"
cmp -s /ucrt64/bin/ffmpeg.exe "$output/ffmpeg.exe" || cp --remove-destination /ucrt64/bin/ffmpeg.exe "$output/ffmpeg.exe"
while IFS= read -r library; do
    cmp -s "$library" "$output/$(basename "$library")" || cp --remove-destination "$library" "$output/"
done < <(ldd "$work/mpv-build/mpv.exe" /ucrt64/bin/ffprobe.exe /ucrt64/bin/ffmpeg.exe | sed -n 's/.*=> \(\/ucrt64\/bin\/[^ ]*\).*/\1/p')
"$output/mpv.exe" --no-config --vf=help | grep -q 'rife-cuda'
echo "Patched MPV installed: $output/mpv.exe"
