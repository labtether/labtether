; Installs the app of the LabTether agent for everybody at this computer, with what the app needs
; to set up the agent. Run makensis in a folder with labtether-agent-app.exe and setup\, and with
; /DVERSION= and /DICON=.
!define NAME "LabTether Agent"
!define EXE "labtether-agent-app.exe"
!define UNINSTALLER "uninstall-agent-app.exe"
!define KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\LabTether Agent"
!define RUN_KEY "Software\Microsoft\Windows\CurrentVersion\Run"
; This installer is a 32-bit program. Without this name Windows gives it the 32-bit PowerShell,
; which looks for the agent in another folder.
!define POWERSHELL "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"

!include LogicLib.nsh
!include x64.nsh

Unicode True
Name "${NAME} ${VERSION}"
OutFile "LabTether-Agent-${VERSION}-windows-x64-setup.exe"
InstallDir "$PROGRAMFILES64\LabTether"
RequestExecutionLevel admin
SetCompressor /SOLID lzma
Icon "${ICON}"
UninstallIcon "${ICON}"
BrandingText " "
AutoCloseWindow true
Page instfiles
UninstPage instfiles

; A program that runs cannot be replaced. It only shows things, so nothing is lost.
!macro StopApp
  nsExec::Exec '"$WINDIR\Sysnative\taskkill.exe" /F /IM ${EXE}'
  Pop $0
  Sleep 500
!macroend

!macro Prepare
  ${IfNot} ${RunningX64}
    MessageBox MB_OK|MB_ICONSTOP "LabTether Agent needs 64-bit Windows." /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext all
!macroend

Function .onInit
  !insertmacro Prepare
FunctionEnd

Function un.onInit
  !insertmacro Prepare
FunctionEnd

Section "Install"
  !insertmacro StopApp
  SetOutPath "$INSTDIR\setup"
  File "setup\*"
  SetOutPath "$INSTDIR"
  File "${EXE}"
  WriteUninstaller "$INSTDIR\${UNINSTALLER}"
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\${EXE}"
  WriteRegStr HKLM "${RUN_KEY}" "${NAME}" '"$INSTDIR\${EXE}" --background'
  WriteRegStr HKLM "${KEY}" "DisplayName" "${NAME}"
  WriteRegStr HKLM "${KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKLM "${KEY}" "Publisher" "LabTether"
  WriteRegStr HKLM "${KEY}" "DisplayIcon" "$INSTDIR\${EXE}"
  WriteRegStr HKLM "${KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKLM "${KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER}"'
  WriteRegStr HKLM "${KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER}" /S'
  WriteRegDWORD HKLM "${KEY}" "NoModify" 1
  WriteRegDWORD HKLM "${KEY}" "NoRepair" 1
  ; Explorer starts it with the rights of the person, and not with the ones of this installer.
  ${IfNot} ${Silent}
    Exec '"$WINDIR\explorer.exe" "$INSTDIR\${EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  ${If} ${FileExists} "$INSTDIR\labtether-agent-rs.exe"
    MessageBox MB_YESNOCANCEL|MB_ICONQUESTION "Remove the agent, too?$\r$\n$\r$\nYes: the Hub no longer reaches this computer. The settings stay.$\r$\nNo: only the app goes, and the agent keeps running." /SD IDYES IDYES agent IDNO app
      Abort
    agent:
      DetailPrint "Removing the agent"
      nsExec::ExecToLog '"${POWERSHELL}" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$INSTDIR\setup\install-agent.ps1" -Uninstall -InstallDir "$INSTDIR"'
      Pop $0
      ${If} $0 != 0
        MessageBox MB_OK|MB_ICONSTOP "The agent could not be removed, so nothing else was removed either. Start the computer again and try once more." /SD IDOK
        SetErrorLevel 1
        Abort
      ${EndIf}
  ${EndIf}
  app:
  !insertmacro StopApp
  Delete "$INSTDIR\${EXE}"
  RMDir /r "$INSTDIR\setup"
  Delete "$INSTDIR\${UNINSTALLER}"
  ; Stays when the agent is still in it.
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  DeleteRegValue HKLM "${RUN_KEY}" "${NAME}"
  DeleteRegKey HKLM "${KEY}"
SectionEnd
