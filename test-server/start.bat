@echo off
setlocal
cd /d "%~dp0"

rem Horizon server supervisor. Put horizon-server.exe in test-server\horizon\ or set HORIZON_SERVER.
if "%HORIZON_SERVER%"=="" set "HORIZON_SERVER=%~dp0horizon\horizon-server.exe"
if not exist "%HORIZON_SERVER%" (
    echo horizon-server.exe not found at "%HORIZON_SERVER%".
    echo Put it in test-server\horizon\horizon-server.exe or set HORIZON_SERVER to its full path.
    exit /b 1
)

rem Prepare game files once (horizon-prepare --prepare --server-jar PATH --output test-server\resources).
if not exist "%~dp0resources\horizon-resources.json" (
    echo Prepared game files not found in test-server\resources.
    echo Run horizon-prepare --prepare --server-jar PATH --output "%~dp0resources" first.
    exit /b 1
)

rem Build the native mod first:  cd plugin\overload_core ^&^& cargo horizon-mod build
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0prepare-engine.ps1"
if errorlevel 1 exit /b 1

"%HORIZON_SERVER%" --dir "%~dp0." run %*
