@echo off
setlocal enabledelayedexpansion

set "SCRIPT_DIR=%~dp0"
set "PROJECT_DIR=%SCRIPT_DIR%"
set "VENDOR=%~dp0vendor\llama_cuda"
set "LLAMA_PREBUILT_DIR=%~dp0vendor\llama_cuda"
set "OUT_NAME=singletext_gui_llama"

echo [build] Setting up MSVC x64 environment...
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
if errorlevel 1 (
    echo [build] ERROR: failed to initialize vcvars64.bat
    exit /b 1
)

echo [build] Building eframe frontend with llama.cpp feature (prebuilt: %LLAMA_PREBUILT_DIR%)...
pushd "%PROJECT_DIR%"
echo [build] Touching source files to invalidate stale fingerprints...
powershell -Command "Get-ChildItem -Path '%PROJECT_DIR%' -Filter *.rs -Recurse | ForEach-Object { $_.LastWriteTime = Get-Date }" >nul 2>&1
cargo build -p singletext-eframe --release --features llama-cpp
if errorlevel 1 (
    popd
    echo [build] ERROR: cargo build failed
    exit /b 1
)
popd

copy /Y "%PROJECT_DIR%\target\release\singletext-eframe.exe" "%SCRIPT_DIR%%OUT_NAME%.exe" >nul
if errorlevel 1 (
    echo [build] ERROR: failed to copy executable
    exit /b 1
)

echo [build] Done: %SCRIPT_DIR%%OUT_NAME%.exe
exit /b 0
