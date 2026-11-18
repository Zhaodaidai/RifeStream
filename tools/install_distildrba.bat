@echo off
setlocal EnableExtensions
pushd "%~dp0.."
if errorlevel 1 exit /b 1
if not exist "runtime\python.exe" goto failed
echo Installing DistilDRBA into %CD%\runtime
runtime\python.exe -m pip install "torch==2.11.0+cpu" --index-url https://download.pytorch.org/whl/cpu
if errorlevel 1 goto failed
runtime\python.exe -m pip install --no-deps vsdrba_distilled==1.0.0
if errorlevel 1 goto failed
runtime\python.exe -m pip install onnx numpy certifi
if errorlevel 1 goto failed
runtime\python.exe -c "import torch; from rife.interpolation import ensure_distildrba_model; from rife.native_mpv import gpu_identity; print('Model:', ensure_distildrba_model()); print('CPU exporter:', torch.__version__); print('Native TensorRT GPU:', gpu_identity(0))"
if errorlevel 1 goto failed
popd
exit /b 0

:failed
echo DistilDRBA installation failed. Check the error above.
popd
exit /b 1
