!ifndef BUILD_UNINSTALLER
  ; electron-builder compiles the uninstaller separately with warnings as errors.
  Var axiomUpgradeRoot
  Var axiomFreshInstall
!endif

!macro axiomNormalizeInstallDir
  ; Earlier native updaters passed canonical Win32 namespaces and quoted /D.
  ; ShellLink cannot create shortcuts for those paths. Keep the same directory
  ; while restoring the ordinary path before registration and shortcut creation.
  StrCpy $R0 "$INSTDIR" 1
  ${if} $R0 == '$\"'
    StrCpy $INSTDIR "$INSTDIR" "" 1
  ${endif}
  StrCpy $R0 "$INSTDIR" 1 -1
  ${if} $R0 == '$\"'
    StrLen $R0 "$INSTDIR"
    IntOp $R0 $R0 - 1
    StrCpy $INSTDIR "$INSTDIR" $R0
  ${endif}
  StrCpy $R0 "$INSTDIR" 8
  ${if} $R0 == "\\?\UNC\"
    StrCpy $INSTDIR "$INSTDIR" "" 8
    StrCpy $INSTDIR "\\$INSTDIR"
  ${else}
    StrCpy $R0 "$INSTDIR" 4
    ${if} $R0 == "\\?\"
      StrCpy $INSTDIR "$INSTDIR" "" 4
    ${endif}
  ${endif}
!macroend

!macro customInit
  !insertmacro axiomNormalizeInstallDir
  ; An explicit /currentuser or /allusers has already cleared the other flag.
  ; Older updaters supply only /S /D=... . Resolve that destination *before*
  ; electron-builder's silent UAC branch gives priority to HKLM.
  ${if} ${Silent}
  ${andIf} $hasPerMachineInstallation == "1"
  ${andIf} $hasPerUserInstallation == "1"
    !insertmacro GetDParameter $R4
    ${if} $R4 == ""
      Abort "Select a Desktop installation scope."
    ${endif}
    StrCpy $R4 "$INSTDIR"
    StrCpy $INSTDIR "$perUserInstallationFolder"
    !insertmacro axiomNormalizeInstallDir
    StrCpy $R5 "$INSTDIR"
    StrCpy $INSTDIR "$perMachineInstallationFolder"
    !insertmacro axiomNormalizeInstallDir
    StrCpy $R6 "$INSTDIR"
    StrCpy $INSTDIR "$R4"
    ${if} $R5 == $R6
      Abort "Two Desktop registrations share the same directory."
    ${elseif} $R4 == $R5
      StrCpy $hasPerMachineInstallation "0"
      !insertmacro setInstallModePerUser
    ${elseif} $R4 == $R6
      StrCpy $hasPerUserInstallation "0"
      !insertmacro setInstallModePerAllUsers
    ${else}
      Abort "Unknown Desktop update destination."
    ${endif}
    !insertmacro axiomNormalizeInstallDir
  ${endif}

  ; Existing installations must not opt into updates on the next launch.
  StrCpy $axiomFreshInstall "1"
  ReadRegStr $R0 HKCU "${INSTALL_REGISTRY_KEY}" "InstallLocation"
  ReadRegStr $R1 HKLM "${INSTALL_REGISTRY_KEY}" "InstallLocation"
  ${if} $R0 != ""
  ${orIf} $R1 != ""
    StrCpy $axiomFreshInstall "0"
  ${endif}
!macroend

; The assisted installer normally appends the product name to the chosen
; directory. Registered upgrades keep their path across the rename. A changed
; selection still fails the exact directory check in customUpgrade.
!macro customUpgradeDirectory
  !define AXIOM_DIRECTORY_HOOK 1
  ReadRegStr $R0 SHELL_CONTEXT "${INSTALL_REGISTRY_KEY}" "InstallLocation"
  ${if} $R0 != ""
    Return
  ${endif}
!macroend

!macro customCheckExtraction
  ${if} $axiomUpgradeRoot != ""
    Abort "$(decompressionFailed)"
  ${endif}
!macroend

!macro axiomNativePowerShell
  ; NSIS runs as x86. Use native PowerShell on x64/ARM64 Windows instead of
  ; the emulated SysWOW64 host.
  StrCpy $R3 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  IfFileExists "$WINDIR\sysnative\WindowsPowerShell\v1.0\powershell.exe" 0 +2
    StrCpy $R3 "$WINDIR\sysnative\WindowsPowerShell\v1.0\powershell.exe"
!macroend

!macro axiomOwnershipTool
  InitPluginsDir
  File "/oname=$PLUGINSDIR\desktop-ownership.ps1" "${BUILD_RESOURCES_DIR}\windows-desktop-ownership.ps1"
  !insertmacro axiomNativePowerShell
!macroend

!macro axiomOwnership action link
  nsExec::Exec /TIMEOUT=60000 '"$R3" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\desktop-ownership.ps1" -Action ${action} -Root "$INSTDIR" -Link "${link}"'
  Pop $R1
!macroend

!macro axiomCheckDestination link
  ${if} ${FileExists} "${link}"
    !insertmacro axiomOwnership "${SHORTCUT_NAME}Shortcut" "${link}"
    ${if} $R1 != "10"
      Abort "Another application owns ${link}. Move the shortcut before installing."
    ${endif}
  ${endif}
!macroend

!macro customCheckAppRunning
  !insertmacro axiomNormalizeInstallDir
  !insertmacro axiomOwnershipTool
  !insertmacro axiomOwnership Check ""
  ${if} $R1 == "10"
    MessageBox MB_OKCANCEL|MB_ICONEXCLAMATION "$(appRunning)" /SD IDOK IDOK +2
    Abort
    !insertmacro axiomOwnership Stop ""
  ${endif}
  ${if} $R1 != "0"
    Abort "Could not confirm that Desktop has closed."
  ${endif}
  !ifndef BUILD_UNINSTALLER
    StrCpy $appExe "$INSTDIR\${APP_EXECUTABLE_FILENAME}"
    !insertmacro axiomCheckDestination "$newStartMenuLink"
    !insertmacro axiomCheckDestination "$newDesktopLink"
    ; Do not let electron-builder rename an unverified legacy shortcut.
    ${if} $oldShortcutName == "Axiom"
    ${andIf} "${SHORTCUT_NAME}" != "Axiom"
      StrCpy $oldDesktopLink ""
      StrCpy $oldStartMenuLink ""
    ${endif}
    ${if} $oldShortcutName == "Astrea"
    ${andIf} "${SHORTCUT_NAME}" != "Astrea"
      StrCpy $oldDesktopLink ""
      StrCpy $oldStartMenuLink ""
    ${endif}
  !endif
!macroend

!macro axiomRemoveLegacyLink link
  ${if} ${FileExists} "${link}"
    !insertmacro axiomOwnership Shortcut "${link}"
    ${if} $R1 == "10"
      WinShell::UninstShortcut "${link}"
      Delete "${link}"
    ${endif}
  ${endif}
!macroend

!macro axiomRemoveLegacyAstreaLink link
  ${if} ${FileExists} "${link}"
    !insertmacro axiomOwnership AstreaShortcut "${link}"
    ${if} $R1 == "10"
      WinShell::UninstShortcut "${link}"
      Delete "${link}"
    ${endif}
  ${endif}
!macroend

; The patched installSection invokes these hooks in the final shell context,
; including the elevated inner instance. Never execute an HKCU command from
; a machine upgrade. The other scope is an independent installation.
!macro customUpgrade
  !define AXIOM_UPGRADE_HOOK 1
  ${if} ${isDeleteAppData}
    Abort "Desktop upgrades must preserve application data."
  ${endif}
  StrCpy $axiomUpgradeRoot ""
  ReadRegStr $R4 SHELL_CONTEXT "${INSTALL_REGISTRY_KEY}" "InstallLocation"
  ReadRegStr $R5 SHELL_CONTEXT "${UNINSTALL_REGISTRY_KEY}" "UninstallString"
  ${if} $R4 != ""
  ${orIf} $R5 != ""
    StrCpy $R6 "$INSTDIR"
    StrCpy $INSTDIR "$R4"
    !insertmacro axiomNormalizeInstallDir
    ${if} $INSTDIR != $R6
      Abort "Upgrade Desktop in its registered directory."
    ${endif}
    StrCpy $R7 "/currentuser"
    ${if} $installMode == "all"
      StrCpy $R7 "/allusers"
    ${endif}
    ${if} $R5 == '"$R4\Uninstall Axiom.exe" $R7'
    ${orIf} $R5 == '"$INSTDIR\Uninstall Axiom.exe" $R7'
      StrCpy $R8 "Uninstall Axiom.exe"
    ${elseif} $R5 == '"$R4\Uninstall Astrea.exe" $R7'
    ${orIf} $R5 == '"$INSTDIR\Uninstall Astrea.exe" $R7'
      StrCpy $R8 "Uninstall Astrea.exe"
    ${else}
      Abort "Unrecognized Desktop uninstall registration."
    ${endif}

    ; Only the historical Axiom installation predates the hash registration.
    ; Never run an old uninstaller, even when its hash matches. A later
    ; extraction failure would otherwise leave no program to roll back to.
    ReadRegStr $R9 SHELL_CONTEXT "${INSTALL_REGISTRY_KEY}" "OwnershipUninstallerSHA256"
    ${if} $R9 == ""
      ${if} $R8 != "Uninstall Axiom.exe"
      ${orIfNot} ${FileExists} "$INSTDIR\Axiom.exe"
      ${orIfNot} ${FileExists} "$INSTDIR\$R8"
        Abort "Cannot identify the historical Desktop installation."
      ${endif}
    ${else}
      ${StdUtils.HashFile} $R6 "SHA2-256" "$INSTDIR\$R8"
      StrLen $R0 "$R9"
      ${if} $R0 != 64
      ${orIf} $R9 != $R6
        Abort "Cannot verify the installed Desktop uninstaller."
      ${endif}
    ${endif}
    StrCpy $axiomUpgradeRoot "$INSTDIR"
    StrCpy $INSTDIR "$PLUGINSDIR\desktop-upgrade"
    StrCpy $keepShortcuts "false"
  ${endif}
!macroend

!macro axiomPayload arch
  !ifndef PAYLOAD_${arch}_SHA256
    !error "Missing installer-bound Windows payload inventory"
  !endif
  File "/oname=$PLUGINSDIR\payload.json" "${PAYLOAD_${arch}}"
  StrCpy $R4 "${PAYLOAD_${arch}_SHA256}"
!macroend

!macro customFinishUpgrade
  ${if} $axiomUpgradeRoot != ""
    ; Use the same architecture selected by extractEmbeddedAppPackage.
    StrCpy $R4 ""
    !ifdef APP_ARM64
      ${if} $packageArch == "ARM64"
        !insertmacro axiomPayload ARM64
      ${endif}
    !endif
    !ifdef APP_64
      ${if} $packageArch == "64"
        !insertmacro axiomPayload 64
      ${endif}
    !endif
    ${if} $R4 == ""
      Abort "Missing Windows payload inventory."
    ${endif}
    !insertmacro axiomNativePowerShell
    ; Do not time out the transaction during file copy or rollback.
    nsExec::Exec '"$R3" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\desktop-ownership.ps1" -Action Upgrade -Root "$axiomUpgradeRoot" -Payload "$INSTDIR" -Inventory "$PLUGINSDIR\payload.json" -InventorySHA256 "$R4"'
    Pop $R1
    StrCpy $INSTDIR "$axiomUpgradeRoot"
    SetOutPath "$INSTDIR"
    ${if} $R1 != "0"
      Abort "Desktop upgrade failed. Close running programs and retry."
    ${endif}
  ${endif}
!macroend

!macro customInstall
  !ifndef AXIOM_DIRECTORY_HOOK
    !error "The registered-directory app-builder-lib patch is required"
  !endif
  !ifndef AXIOM_UPGRADE_HOOK
    !error "The ownership-aware app-builder-lib patch is required"
  !endif
  ${StdUtils.HashFile} $R0 "SHA2-256" "$INSTDIR\${UNINSTALL_FILENAME}"
  WriteRegStr SHELL_CONTEXT "${INSTALL_REGISTRY_KEY}" "OwnershipUninstallerSHA256" "$R0"
  ${if} $axiomFreshInstall == "1"
    FileOpen $R0 "$INSTDIR\resources\axiom-first-launch.json" w
    FileWrite $R0 '{$\"schemaVersion$\":1}'
    FileClose $R0
  ${endif}
  StrCpy $R0 "User"
  ${if} $installMode == "all"
    StrCpy $R0 "Machine"
  ${endIf}
  !insertmacro axiomNativePowerShell
  nsExec::ExecToStack /TIMEOUT=30000 '"$R3" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\resources\installer\windows-cli-path.ps1" -Action Install -BinPath "$INSTDIR\resources\launchers" -Scope $R0'
  Pop $R1
  Pop $R2
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
  ${if} $R1 != "0"
    MessageBox MB_OK|MB_ICONEXCLAMATION "AstreaAI was installed, but the CLI could not be added to PATH. Run astreaai.cmd (or astrea.cmd) from $INSTDIR\resources\launchers, or add that directory to PATH." /SD IDOK
  ${endIf}
  ${if} "${SHORTCUT_NAME}" != "Axiom"
    !insertmacro axiomOwnershipTool
    !insertmacro axiomRemoveLegacyLink "$SMPROGRAMS\Axiom.lnk"
    !insertmacro axiomRemoveLegacyLink "$DESKTOP\Axiom.lnk"
  ${endif}
  ${if} "${SHORTCUT_NAME}" != "Astrea"
    !insertmacro axiomOwnershipTool
    !insertmacro axiomRemoveLegacyAstreaLink "$SMPROGRAMS\Astrea.lnk"
    !insertmacro axiomRemoveLegacyAstreaLink "$DESKTOP\Astrea.lnk"
  ${endif}
!macroend

!macro customUnInstall
  ; During an update the installer owns link and PATH changes after extraction.
  ; Leave them untouched if atomic removal fails and restores the old files.
  ${if} ${isUpdated}
    StrCpy $oldDesktopLink ""
    StrCpy $oldStartMenuLink ""
    Goto axiom_cli_path_done
  ${endif}
  !insertmacro axiomOwnershipTool
  !insertmacro axiomRemoveLegacyLink "$SMPROGRAMS\Axiom.lnk"
  !insertmacro axiomRemoveLegacyLink "$DESKTOP\Axiom.lnk"
  !insertmacro axiomRemoveLegacyAstreaLink "$SMPROGRAMS\Astrea.lnk"
  !insertmacro axiomRemoveLegacyAstreaLink "$DESKTOP\Astrea.lnk"
  ; The stock uninstaller deletes these variables unconditionally after this hook.
  ${if} $oldShortcutName == "AstreaAI"
    !insertmacro axiomOwnership AstreaAIShortcut "$oldStartMenuLink"
    ${if} $R1 != "10"
      StrCpy $oldStartMenuLink ""
    ${endif}
    !insertmacro axiomOwnership AstreaAIShortcut "$oldDesktopLink"
    ${if} $R1 != "10"
      StrCpy $oldDesktopLink ""
    ${endif}
  ${endif}
  ${if} $oldShortcutName == "Axiom"
  ${orIf} $oldShortcutName == "Astrea"
    StrCpy $oldDesktopLink ""
    StrCpy $oldStartMenuLink ""
  ${endif}
  StrCpy $R0 "User"
  ${if} $installMode == "all"
    StrCpy $R0 "Machine"
  ${endIf}
  IfFileExists "$INSTDIR\resources\installer\windows-cli-path.ps1" 0 axiom_cli_path_done
  !insertmacro axiomNativePowerShell
  nsExec::ExecToStack /TIMEOUT=30000 '"$R3" -NoLogo -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\resources\installer\windows-cli-path.ps1" -Action Remove -BinPath "$INSTDIR\resources\launchers" -Scope $R0'
  Pop $R1
  Pop $R2
  SendMessage 0xffff 0x001A 0 "STR:Environment" /TIMEOUT=5000
  axiom_cli_path_done:
!macroend
