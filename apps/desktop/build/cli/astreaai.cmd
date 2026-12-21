@echo off
powershell.exe -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0astreaai.ps1" %*
exit /b %errorlevel%
