@echo off
setlocal enabledelayedexpansion
chcp 65001 >nul 2>&1

:: ============================================================
:: Smart Speaker GUI Build Script
:: Builds the Tauri GUI variant (CUDA by default)
:: ============================================================

:: Navigate to project root (one level up from scripts/)
cd /d "%~dp0.."

echo.
echo ============================================
echo   Smart Speaker GUI - Build
echo ============================================
echo.

:: Parse options
set "BUILD_MODE=cuda"
if /i "%~1"=="--cpu" set "BUILD_MODE=cpu"
if /i "%~1"=="--help" (
    echo Usage: build-gui.bat [OPTIONS]
    echo.
    echo Options:
    echo   --cpu    Build CPU-only variant ^(no CUDA^)
    echo   --help   Show this help
    echo.
    echo Default: Builds with CUDA + GUI features
    exit /b 0
)

:: CUDA environment setup
if "%BUILD_MODE%"=="cuda" (
    set "CUDA_VER=12.8"
    if exist "%ProgramFiles%\NVIDIA GPU Computing Toolkit\CUDA\v!CUDA_VER!\bin\nvcc.exe" (
        set "CUDA_PATH=%ProgramFiles%\NVIDIA GPU Computing Toolkit\CUDA\v!CUDA_VER!"
        set "CUDAToolkit_ROOT=%ProgramFiles%\NVIDIA GPU Computing Toolkit\CUDA\v!CUDA_VER!"
        set "PATH=%ProgramFiles%\NVIDIA GPU Computing Toolkit\CUDA\v!CUDA_VER!\bin;%PATH%"
        echo   Mode: CUDA !CUDA_VER! + GUI
    ) else (
        echo   WARNING: CUDA Toolkit not found. Falling back to CPU build.
        set "BUILD_MODE=cpu"
    )
)

if "%BUILD_MODE%"=="cpu" (
    echo   Mode: CPU + GUI
)
echo.

:: Build (must cd into src-tauri so .cargo/config.toml is loaded)
echo [1/2] Building
pushd src-tauri
if "%BUILD_MODE%"=="cuda" (
    cargo build --release --features cuda,gui
) else (
    cargo build --release --no-default-features --features gui
)
popd
if errorlevel 1 (
    echo.
    echo ERROR: Build failed.
    pause
    exit /b 1
)
echo       Build complete.
echo.

:: Copy output
echo [2/2] Output:
echo       src-tauri\target\release\smart_speaker.exe
echo.

:: File size
for %%f in ("src-tauri\target\release\smart_speaker.exe") do (
    set "SIZE=%%~zf"
    set /a "SIZE_MB=!SIZE! / 1048576"
    echo   Size: ~!SIZE_MB! MB
)
echo.

echo ============================================
echo   Build complete!
echo.
echo   Run with: scripts\run-gui.bat
echo   Or directly: src-tauri\target\release\smart_speaker.exe
echo     (from the project root directory)
echo ============================================

endlocal
