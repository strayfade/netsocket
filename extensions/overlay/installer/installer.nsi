Unicode True
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define APP_NAME "netsocket overlay"
!define APP_ID "netsocket-overlay"
!define APP_VERSION "2.0.0"
!define APP_EXE "netsocket-overlay.exe"
!define SOURCE_EXE "..\target\release\${APP_EXE}"

Name "${APP_NAME}"
OutFile "netsocket-overlay-setup.exe"
InstallDir "$LOCALAPPDATA\netsocket-overlay"
InstallDirRegKey HKCU "Software\${APP_ID}" "InstallDir"
Icon "..\assets\icon.ico"
UninstallIcon "..\assets\icon.ico"

Page directory
Page instfiles
UninstPage uninstConfirm
UninstPage instfiles

Section "Install"
  nsExec::Exec 'cmd /c taskkill /IM ${APP_EXE} /F >NUL 2>NUL'
  Sleep 600
  SetOutPath "$INSTDIR"
  File "${SOURCE_EXE}"
  File "..\assets\icon.ico"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\${APP_ID}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "DisplayVersion" "${APP_VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "Publisher" "netsocket"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "DisplayIcon" "$INSTDIR\icon.ico"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "InstallLocation" "$INSTDIR"
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "NoModify" 1
  WriteRegDWORD HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}" "NoRepair" 1

  CreateDirectory "$SMPROGRAMS"
  CreateShortcut "$SMPROGRAMS\netsocket overlay.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0
  CreateShortcut "$DESKTOP\netsocket overlay.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\icon.ico" 0

  IfFileExists "$INSTDIR\${APP_EXE}" 0 +2
    Exec '"$INSTDIR\${APP_EXE}"'
SectionEnd

Section "Uninstall"
  nsExec::Exec 'cmd /c taskkill /IM ${APP_EXE} /F >NUL 2>NUL'
  Sleep 400
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\icon.ico"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\netsocket overlay.lnk"
  Delete "$DESKTOP\netsocket overlay.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\${APP_ID}"
  DeleteRegKey HKCU "Software\${APP_ID}"
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "${APP_ID}"
  DeleteRegKey HKCU "Software\Classes\netsocket-overlay"
SectionEnd
