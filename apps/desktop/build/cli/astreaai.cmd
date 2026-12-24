@echo off
rem Keep the last line at this byte. Open windows resume there.
"%~dp0astreaai.exe" %*
exit /b %errorlevel%
