@echo off
setlocal EnableDelayedExpansion
chcp 65001 >nul 2>&1

:: ============================================================
:: Smart Speaker GUI Launcher
:: Starts Ollama + VOICEVOX, then launches the GUI application
:: ============================================================

:: Navigate to project root (one level up from scripts/)
cd /d "%~dp0.."

echo.
echo ============================================
echo   Smart Speaker GUI Launcher
echo ============================================
echo.

:: ----------------------------------------
:: Locate executables
:: ----------------------------------------

:: Find Ollama
set OLLAMA_CMD=
where ollama >nul 2>&1
if %errorlevel% equ 0 (
    set OLLAMA_CMD=ollama
) else if exist "%LOCALAPPDATA%\Programs\Ollama\ollama.exe" (
    set "OLLAMA_CMD=%LOCALAPPDATA%\Programs\Ollama\ollama.exe"
) else (
    echo ERROR: Ollama not found.
    echo Please install Ollama: https://ollama.com/
    pause
    exit /b 1
)

:: Find VOICEVOX
set VOICEVOX_CMD=
if exist "%LOCALAPPDATA%\Programs\VOICEVOX\VOICEVOX.exe" (
    set "VOICEVOX_CMD=%LOCALAPPDATA%\Programs\VOICEVOX\VOICEVOX.exe"
) else if exist "%ProgramFiles%\VOICEVOX\VOICEVOX.exe" (
    set "VOICEVOX_CMD=%ProgramFiles%\VOICEVOX\VOICEVOX.exe"
)

:: Detect CUDA variant
set "VARIANT=cpu"
if exist ".variant" set /p VARIANT=<".variant"
if /i "%VARIANT%"=="cuda" (
    :: Check NVIDIA driver
    for /f "tokens=*" %%V in ('nvidia-smi --query-gpu=driver_version --format=csv,noheader 2^>nul') do set "DRIVER_VER=%%V"
    if defined DRIVER_VER (
        echo   GPU Driver: !DRIVER_VER!
    )
)

:: ----------------------------------------
:: [1/3] Check / Start Ollama
:: ----------------------------------------
echo [1/3] Checking Ollama...
curl -s http://localhost:11434/api/tags >nul 2>&1
if %errorlevel% equ 0 (
    echo       Ollama: Running
) else (
    echo       Starting Ollama...
    start "" "%OLLAMA_CMD%" serve
    :: Wait for Ollama to be ready
    set RETRIES=0
    :wait_ollama
    timeout /t 2 /nobreak >nul
    curl -s http://localhost:11434/api/tags >nul 2>&1
    if %errorlevel% equ 0 (
        echo       Ollama: Ready
    ) else (
        set /a RETRIES+=1
        if !RETRIES! lss 10 goto wait_ollama
        echo       WARNING: Ollama did not start in time.
    )
)

:: ----------------------------------------
:: [2/3] Check / Start VOICEVOX
:: ----------------------------------------
echo [2/3] Checking VOICEVOX...
curl -s http://localhost:50021/version >nul 2>&1
if %errorlevel% equ 0 (
    echo       VOICEVOX: Running
    goto voicevox_done
)
if not defined VOICEVOX_CMD (
    echo       WARNING: VOICEVOX not found.
    echo       Please start VOICEVOX manually.
    goto voicevox_done
)
echo       Starting VOICEVOX...
start "" "%VOICEVOX_CMD%"
echo       Waiting for VOICEVOX...
:wait_voicevox
timeout /t 2 /nobreak >nul
curl -s http://localhost:50021/version >nul 2>&1
if %errorlevel% neq 0 goto wait_voicevox
echo       VOICEVOX: Ready
:voicevox_done

:: ----------------------------------------
:: Service status
:: ----------------------------------------
echo.
echo   --- Service Status ---
curl -s http://localhost:11434/api/tags >nul 2>&1
if %errorlevel% equ 0 (
    echo   Ollama:   OK
) else (
    echo   Ollama:   Not running
)
curl -s http://localhost:50021/version >nul 2>&1
if %errorlevel% equ 0 (
    echo   VOICEVOX: OK
) else (
    echo   VOICEVOX: Not running
)
echo   --------------------
echo.

:: ----------------------------------------
:: [3/3] Launch Smart Speaker GUI
:: ----------------------------------------
echo [3/3] Launching Smart Speaker GUI...
echo.

if exist "src-tauri\target\release\smart_speaker.exe" (
    start "" "src-tauri\target\release\smart_speaker.exe"
) else (
    echo ERROR: src-tauri\target\release\smart_speaker.exe not found.
    echo Please run build-gui.bat first.
    pause
    exit /b 1
)

endlocal
