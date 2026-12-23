@echo off
rem Builds OBS Next (debug) and writes the output to build.log next to this file.
cd /d "%~dp0"
echo Building OBS Next... output goes to build.log
cargo build > build.log 2>&1
echo EXIT CODE %ERRORLEVEL% >> build.log
echo Done. You can close this window.
