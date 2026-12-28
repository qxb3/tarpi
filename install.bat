@echo off
setlocal
rem tarpi installer for Windows (prebuilt x86_64 release binary).
rem
rem   install.bat
rem   install.bat --variant onnx
rem   install.bat --version v0.25.0 --prefix D:\tools\tarpi
rem
rem Options:
rem   --variant default|tract|onnx|tract-onnx
rem   --version vX.Y.Z
rem   --prefix DIR        default: %LOCALAPPDATA%\Programs\tarpi
rem   --no-path           do not add the install directory to user PATH
rem
rem Environment equivalents: TARPI_VARIANT, TARPI_VERSION, TARPI_PREFIX.

set "REPO=qxb3/tarpi"
set "VARIANT=%TARPI_VARIANT%"
set "VERSION=%TARPI_VERSION%"
set "BIN_DIR=%TARPI_PREFIX%"
set "ADD_PATH=1"
set "TMP_FILE="

:args
if "%~1"=="" goto :args_done
if /i "%~1"=="-h" goto :usage_ok
if /i "%~1"=="--help" goto :usage_ok
if /i "%~1"=="--variant" goto :opt_variant
if /i "%~1"=="--version" goto :opt_version
if /i "%~1"=="--prefix" goto :opt_prefix
if /i "%~1"=="--no-path" goto :opt_no_path
set "ARG=%~1"
if /i "%ARG:~0,10%"=="--variant=" goto :opt_variant_eq
if /i "%ARG:~0,10%"=="--version=" goto :opt_version_eq
if /i "%ARG:~0,9%"=="--prefix=" goto :opt_prefix_eq
echo install.bat: unknown option: %1 1>&2
goto :usage_error

:opt_variant
if "%~2"=="" goto :missing_value
set "VARIANT=%~2"
shift
shift
goto :args
:opt_variant_eq
set "VARIANT=%ARG:~10%"
shift
goto :args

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
if not defined VARIANT set "VARIANT=default"
if /i "%VARIANT%"=="default" goto :v_default
if /i "%VARIANT%"=="none" goto :v_default
if /i "%VARIANT%"=="tract" goto :v_tract
if /i "%VARIANT%"=="onnx" goto :v_onnx
if /i "%VARIANT%"=="tract-onnx" goto :v_both
if /i "%VARIANT%"=="tract_onnx" goto :v_both
if /i "%VARIANT%"=="both" goto :v_both
echo install.bat: unknown variant: %VARIANT% (use default, tract, onnx or tract-onnx) 1>&2
goto :usage_error

:v_default
set "VARIANT=default"
set "SLUG="
goto :variant_done
:v_tract
set "VARIANT=tract"
set "SLUG=-tract"
goto :variant_done
:v_onnx
set "VARIANT=onnx"
set "SLUG=-onnx"
goto :variant_done
:v_both
set "VARIANT=tract-onnx"
set "SLUG=-tract-onnx"
:variant_done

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

set "ASSET=tarpi-x86_64-pc-windows-gnu%SLUG%.exe"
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
echo downloading tarpi (latest, %VARIANT%)...
goto :download
:say_version
echo downloading tarpi %VERSION% (%VARIANT%)...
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
if /i "%VARIANT%"=="onnx" goto :onnx_note
if /i "%VARIANT%"=="tract-onnx" goto :onnx_note
goto :installed

:onnx_note
echo note: Windows -onnx builds load onnxruntime.dll at runtime; place it beside tarpi.exe,
echo       on PATH, or set ORT_DYLIB_PATH to its full path.

:installed
exit /b 0

:mkdir_failed
echo install.bat: could not create install directory: %BIN_DIR% 1>&2
exit /b 1

:download_failed
echo install.bat: download failed: %DL_URL% 1>&2
echo             Check your network connection, variant and version. 1>&2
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
echo usage: install.bat [--variant default^|tract^|onnx^|tract-onnx] [--version vX.Y.Z] [--prefix DIR] [--no-path]
echo.
echo   --variant NAME    LocalOnnx runtime variant (default: default)
echo                       default     no LocalOnnx runtime
echo                       tract       LocalOnnx with Tract
echo                       onnx        LocalOnnx with ONNX Runtime
echo                       tract-onnx  LocalOnnx with Tract and ONNX Runtime
echo   --version vX.Y.Z  install that release instead of the latest
echo   --prefix DIR      directory to install tarpi.exe into
echo                     (default: %%LOCALAPPDATA%%\Programs\tarpi)
echo   --no-path         do not add the install directory to user PATH
exit /b 0
