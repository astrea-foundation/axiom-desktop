Unicode true
!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "x64.nsh"
Name "AstreaAI CLI"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "AstreaAI CLI"
VIAddVersionKey "FileDescription" "AstreaAI CLI installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "CompanyName" "Astrea Labs, Inc."
VIAddVersionKey "LegalCopyright" "Copyright Astrea Foundation"
OutFile "${OUTPUT}"
InstallDir "$LOCALAPPDATA\Programs\AstreaCLI"
InstallDirRegKey HKCU "Software\AxiomCLI" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
!ifdef SIGN_SCRIPT
!uninstfinalize 'pwsh.exe -NoProfile -NonInteractive -File "${SIGN_SCRIPT}" -FilePath "%1"' = 0
!finalize 'pwsh.exe -NoProfile -NonInteractive -File "${SIGN_SCRIPT}" -FilePath "%1"' = 0
!endif
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
!macro NativePowerShell
  StrCpy $R3 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists "$WINDIR\sysnative\WindowsPowerShell\v1.0\powershell.exe" 0 +2
    StrCpy $R3 "$WINDIR\sysnative\WindowsPowerShell\v1.0\powershell.exe"
!macroend
!ifndef VERIFY_SCRIPT
!define VERIFY_SCRIPT "${__FILEDIR__}\..\apps\desktop\build\windows-cli-verify.ps1"
!endif
!macro VerifyAstreaPayload cpu
!ifdef ASTREA_CLI_${cpu}
  ; Check the exact packaged binaries after extraction and before retiring
  ; any old entry points. The launchers retain both command spellings.
  InitPluginsDir
  File "/oname=$PLUGINSDIR\windows-cli-verify.ps1" "${VERIFY_SCRIPT}"
  !insertmacro NativePowerShell
  nsExec::ExecToStack /TIMEOUT=30000 '"$R3" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\windows-cli-verify.ps1" -InstallDir "$INSTDIR" -CliSha256 "${ASTREA_CLI_${cpu}}" -ProxySha256 "${ASTREA_PROXY_${cpu}}"'
  Pop $0
  Pop $1
  ${If} $0 != 0
    SetErrorLevel 1
    Abort "Installed CLI and proxy verification failed."
  ${EndIf}
  ClearErrors
  Delete "$INSTDIR\bin\axiomcli.exe"
  Delete "$INSTDIR\bin\axiom-proxy.exe"
  ${If} ${Errors}
    SetErrorLevel 1
    Abort "Close the previous CLI and proxy and retry installation."
  ${EndIf}
!endif
!macroend
; A launcher stays open while it installs an update. Windows can rename a running
; program but not replace it, so move each one aside just before its replacement.
!macro RetireLauncher name
  ${If} ${FileExists} "$INSTDIR\launchers\${name}.exe"
    GetTempFileName $0 "$INSTDIR\launchers"
    Delete "$0"
    Rename "$INSTDIR\launchers\${name}.exe" "$0"
  ${EndIf}
!macroend
!macro InstallPayload input cpu
  File /r /x launchers "${input}\*"
  !insertmacro VerifyAstreaPayload ${cpu}
  ClearErrors
  !insertmacro RetireLauncher astreaai
  !insertmacro RetireLauncher astrea
  !insertmacro RetireLauncher axiomcli
  SetOutPath "$INSTDIR\launchers"
  File "${input}\launchers\*"
  ; Through 0.2.2 these were on PATH, where PowerShell chooses them first and
  ; Windows' default execution policy then blocks them.
  Delete "$INSTDIR\launchers\astreaai.ps1"
  Delete "$INSTDIR\launchers\astrea.ps1"
  Delete "$INSTDIR\launchers\axiomcli.ps1"
  ${If} ${Errors}
    SetErrorLevel 1
    Abort "Could not replace the previous CLI launchers. Retry installation."
  ${EndIf}
  ; One that is still running is removed by the next installation.
  Delete "$INSTDIR\launchers\ns*.tmp"
  ClearErrors
  SetOutPath "$INSTDIR"
!macroend
Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "AstreaAI CLI requires 64-bit Windows (x64 or ARM64)."
    Abort
  ${EndIf}
FunctionEnd
Section
  SetOutPath "$INSTDIR"
!ifdef INPUT_ARM64
  ${If} ${IsNativeARM64}
    !insertmacro InstallPayload "${INPUT_ARM64}" ARM64
  ${Else}
    !insertmacro InstallPayload "${INPUT_X64}" X64
  ${EndIf}
!else
  !insertmacro InstallPayload "${INPUT}" NATIVE
!endif
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\AxiomCLI" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AxiomCLI" "DisplayName" "AstreaAI CLI"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AxiomCLI" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AxiomCLI" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  !insertmacro NativePowerShell
  nsExec::ExecToStack /TIMEOUT=30000 '"$R3" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\windows-cli-path.ps1" -Action Install -BinPath "$INSTDIR\launchers" -Scope User'
  Pop $0
  Pop $1
  ${If} $0 != 0
    SetErrorLevel 1
    Abort "Could not add AstreaAI CLI to PATH."
  ${EndIf}
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
SectionEnd
Section "Uninstall"
  !insertmacro NativePowerShell
  nsExec::ExecToStack /TIMEOUT=30000 '"$R3" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\windows-cli-path.ps1" -Action Remove -BinPath "$INSTDIR\launchers" -Scope User'
  Pop $0
  Pop $1
  RMDir /r "$INSTDIR\bin"
  RMDir /r "$INSTDIR\launchers"
  RMDir /r "$INSTDIR\licenses"
  ; Upgrades from releases through 0.1.20 can retain the retired provider runtime.
  RMDir /r "$INSTDIR\chutes"
  RMDir /r "$INSTDIR\direct"
  Delete "$INSTDIR\axiom-install.json"
  Delete "$INSTDIR\windows-cli-path.ps1"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\AxiomCLI"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\AxiomCLI"
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
SectionEnd
