@echo off
setlocal EnableExtensions
pushd "%~dp0.."
if errorlevel 1 exit /b 1
if not exist "runtime\python.exe" (
    echo Missing runtime\python.exe
    popd
    exit /b 1
)
runtime\python.exe tools\install_native_mpv.py %*
set "BUILD_EXIT=%ERRORLEVEL%"
popd
exit /b %BUILD_EXIT%
