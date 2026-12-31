@echo off
setlocal
rem tarpi installer for Windows (prebuilt x86_64 release binary).
rem
rem   install.bat
rem   install.bat --version v0.26.0 --prefix D:\tools\tarpi
rem
rem Options:
rem   --version vX.Y.Z
rem   --prefix DIR        default: %LOCALAPPDATA%\Programs\tarpi
rem   --no-path           do not add the install directory to user PATH
rem
rem Environment equivalents: TARPI_VERSION, TARPI_PREFIX.
rem Local embedding runtimes are optional native plugins installed with
rem `tarpi plugin add`; there are no Windows binary variants.

set "REPO=qxb3/tarpi"
set "VERSION=%TARPI_VERSION%"
set "BIN_DIR=%TARPI_PREFIX%"
set "ADD_PATH=1"
set "TMP_FILE="

:args
if "%~1"=="" goto :args_done
if /i "%~1"=="-h" goto :usage_ok
if /i "%~1"=="--help" goto :usage_ok
if /i "%~1"=="--version" goto :opt_version
if /i "%~1"=="--prefix" goto :opt_prefix
if /i "%~1"=="--no-path" goto :opt_no_path
set "ARG=%~1"
if /i "%ARG:~0,10%"=="--version=" goto :opt_version_eq
if /i "%ARG:~0,9%"=="--prefix=" goto :opt_prefix_eq
echo install.bat: unknown option: %1 1>&2
goto :usage_error

:opt_version
if "%~2"=="" goto :missing_value
set "VERSION=%~2"
shift
shift
goto :args
:opt_version_eq
set "VERSION=%ARG:~10%"
shift
goto :args

:opt_prefix
if "%~2"=="" goto :missing_value
set "BIN_DIR=%~2"
shift
shift
goto :args
:opt_prefix_eq
set "BIN_DIR=%ARG:~9%"
shift
goto :args

:opt_no_path
set "ADD_PATH=0"
shift
goto :args

:missing_value
echo install.bat: option %1 requires a value 1>&2
goto :usage_error

:usage_ok
call :usage
exit /b 0

:usage_error
call :usage >&2
exit /b 2

:args_done
set "ARCH=%PROCESSOR_ARCHITECTURE%"
if defined PROCESSOR_ARCHITEW6432 set "ARCH=%PROCESSOR_ARCHITEW6432%"
if /i "%ARCH%"=="AMD64" goto :arch_ok
if /i "%ARCH%"=="x86_64" goto :arch_ok
if /i "%ARCH%"=="ARM64" goto :arch_ok
echo install.bat: prebuilt tarpi is for x86_64 Windows only (detected %ARCH%) 1>&2
exit /b 1

:arch_ok
if not defined BIN_DIR if defined LOCALAPPDATA set "BIN_DIR=%LOCALAPPDATA%\Programs\tarpi"
if not defined BIN_DIR set "BIN_DIR=%USERPROFILE%\AppData\Local\Programs\tarpi"
if "%BIN_DIR:~-1%"=="\" set "BIN_DIR=%BIN_DIR:~0,-1%"

set "ASSET=tarpi-x86_64-pc-windows-gnu.exe"
if defined VERSION goto :versioned_url
set "DL_URL=https://github.com/%REPO%/releases/latest/download/%ASSET%"
goto :url_done

:versioned_url
if /i not "%VERSION:~0,1%"=="v" set "VERSION=v%VERSION%"
set "DL_URL=https://github.com/%REPO%/releases/download/%VERSION%/%ASSET%"

:url_done
if not exist "%BIN_DIR%" mkdir "%BIN_DIR%"
if errorlevel 1 goto :mkdir_failed

if not defined TEMP set "TEMP=%LOCALAPPDATA%\Temp"
set "TMP_FILE=%TEMP%\tarpi-%RANDOM%-%RANDOM%.exe"

if defined VERSION goto :say_version
echo downloading tarpi (latest)...
goto :download
:say_version
echo downloading tarpi %VERSION%...
:download
set "TARPI_DL_URL=%DL_URL%"
set "TARPI_DL_TMP=%TMP_FILE%"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; try { Invoke-WebRequest -UseBasicParsing -Uri $env:TARPI_DL_URL -OutFile $env:TARPI_DL_TMP } catch { Write-Error $_.Exception.Message; exit 1 }"
if errorlevel 1 goto :download_failed
if not exist "%TMP_FILE%" goto :download_failed

copy /Y "%TMP_FILE%" "%BIN_DIR%\tarpi.exe" >nul
if errorlevel 1 goto :copy_failed
del /f /q "%TMP_FILE%" >nul 2>&1
set "TMP_FILE="

echo installed: %BIN_DIR%\tarpi.exe
"%BIN_DIR%\tarpi.exe" --version

if "%ADD_PATH%"=="0" goto :installed
set "TARPI_BIN_DIR=%BIN_DIR%"
powershell -NoProfile -ExecutionPolicy Bypass -Command "$dir = $env:TARPI_BIN_DIR.TrimEnd('\'); $cur = [Environment]::GetEnvironmentVariable('Path', 'User'); $parts = @(); if ($cur) { $parts = @($cur -split ';' | Where-Object { $_ }) }; $found = $false; foreach ($p in $parts) { if ($p.TrimEnd('\') -ieq $dir) { $found = $true } }; if (-not $found) { $next = (@($parts) + $dir) -join ';'; [Environment]::SetEnvironmentVariable('Path', $next, 'User'); Write-Host 'Added to user PATH:'; Write-Host ('  ' + $dir) } else { Write-Host 'Directory is already on user PATH.' }"
if errorlevel 1 echo note: could not update user PATH; add %BIN_DIR% to PATH manually.
set "PATH=%BIN_DIR%;%PATH%"
echo Open a new terminal to use tarpi from PATH.

:installed
exit /b 0

:mkdir_failed
echo install.bat: could not create install directory: %BIN_DIR% 1>&2
exit /b 1

:download_failed
echo install.bat: download failed: %DL_URL% 1>&2
echo             Check your network connection and version. 1>&2
if defined TMP_FILE if exist "%TMP_FILE%" del /f /q "%TMP_FILE%" >nul 2>&1
exit /b 1

:copy_failed
echo install.bat: could not write %BIN_DIR%\tarpi.exe 1>&2
echo             Close any running tarpi.exe and try again, or use --prefix. 1>&2
if defined TMP_FILE if exist "%TMP_FILE%" del /f /q "%TMP_FILE%" >nul 2>&1
exit /b 1

:usage
echo tarpi installer for Windows
echo.
echo usage: install.bat [--version vX.Y.Z] [--prefix DIR] [--no-path]
echo.
echo   --version vX.Y.Z  install that release instead of the latest
echo   --prefix DIR      directory to install tarpi.exe into
echo                     (default: %%LOCALAPPDATA%%\Programs\tarpi)
echo   --no-path         do not add the install directory to user PATH
exit /b 0
