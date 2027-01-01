@echo off
setlocal enabledelayedexpansion

set "SCRIPT_DIR=%~dp0"
set "PROJECT_DIR=%SCRIPT_DIR%"
set "VENDOR=%~dp0vendor\llama_cuda"
set "LLAMA_PREBUILT_DIR=%~dp0vendor\llama_cuda"

echo [benchmark] Setting up MSVC x64 environment...
call "C:\Program Files\Microsoft Visual Studio\18\Community\VC\Auxiliary\Build\vcvars64.bat" >nul 2>&1
if errorlevel 1 (
    echo [benchmark] ERROR: failed to initialize vcvars64.bat
    exit /b 1
)

echo [benchmark] Running singletext-core benchmark (release)...
pushd "%PROJECT_DIR%"
cargo run -p singletext-core --bin benchmark --release -- %*
if errorlevel 1 (
    popd
    echo [benchmark] ERROR: cargo run failed
    exit /b 1
)
popd

echo [benchmark] Done.
exit /b 0
