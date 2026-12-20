@echo off
if exist "%~dp0..\bin\astrea-proxy.exe" (
  "%~dp0..\bin\astrea-proxy.exe" %*
) else (
  "%~dp0..\bin\axiom-proxy.exe" %*
)
