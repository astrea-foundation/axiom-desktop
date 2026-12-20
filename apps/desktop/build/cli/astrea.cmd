@echo off
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0astrea.ps1" %*
exit /b %errorlevel%
