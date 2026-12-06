@echo off
setlocal EnableExtensions
pushd "%~dp0.."
if errorlevel 1 exit /b 1
if not exist "dist\rife-desktop\rife.exe" (
    powershell.exe -NoProfile -ExecutionPolicy Bypass -File "tools\build_rust.ps1" -Release
    if errorlevel 1 goto failed
)
"dist\rife-desktop\rife.exe" --check
set "BUILD_EXIT=%ERRORLEVEL%"
popd
exit /b %BUILD_EXIT%
:failed
popd
exit /b 1
