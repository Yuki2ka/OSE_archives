@echo off
setlocal enabledelayedexpansion

set "SCRIPT_DIR=%~dp0"
set "PROJECT_DIR=%SCRIPT_DIR%"
set "OUT_NAME=singletext_gpui"

echo [build] Setting up MSVC x64 environment...
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
if errorlevel 1 (
    echo [build] ERROR: failed to initialize vcvars64.bat
    exit /b 1
)

echo [build] Building gpui frontend (singletext-gpui, release)...
echo [build] Touching source files to invalidate stale fingerprints...
powershell -Command "Get-ChildItem -Path '%PROJECT_DIR%' -Filter *.rs -Recurse | ForEach-Object { $_.LastWriteTime = Get-Date }" >nul 2>&1
pushd "%PROJECT_DIR%"
cargo build -p singletext-gpui --release
if errorlevel 1 (
    popd
    echo [build] ERROR: cargo build failed
    exit /b 1
)
popd

echo [build] Copying executable to %OUT_NAME%.exe...
copy /Y "%PROJECT_DIR%\target\release\singletext-gpui.exe" "%SCRIPT_DIR%%OUT_NAME%.exe" >nul
if errorlevel 1 (
    echo [build] ERROR: failed to copy executable
    exit /b 1
)

echo [build] Done: %SCRIPT_DIR%%OUT_NAME%.exe
exit /b 0
