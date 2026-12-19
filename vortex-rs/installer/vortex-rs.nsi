; The Vortex RS installer (NSIS 3.08 or newer).
;
; Per user, no administrator rights: installs into
; %LOCALAPPDATA%\Programs\Vortex RS (the folder can be changed), adds a Start
; menu shortcut, an uninstaller and its entry in Settings > Apps. Upstream's
; installer (electron-builder NSIS, src/main/electron-builder.config.json) is
; per machine; this one never asks for elevation, so updates don't either.
;
; nxm:// links are never registered here: Settings > Mod manager links in the
; app does that when the user asks. The uninstaller removes the registration
; only when it points at this copy.
;
; Build it with scripts/build-installer.ps1, which writes the defines this
; script includes (VERSION, VERSION_QUAD, STAGE, OUTFILE, ICON and, when a
; certificate is set up, the signing commands) and passes /DBUILD_NSH=<file>.
;
; /UPDATE (the updater's "Restart Now"): no pages, installs over the copy in
; /D=<folder>, and starts Vortex RS again when done. Still visible.

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef BUILD_NSH
  !error "Build with scripts/build-installer.ps1 (it passes /DBUILD_NSH=<defines>)"
!endif
!include "${BUILD_NSH}"

!include MUI2.nsh
!include FileFunc.nsh
!include LogicLib.nsh
!include WinVer.nsh
!include StrFunc.nsh
${UnStrStr}

!define APP_NAME "Vortex RS"
!define APP_EXE "vortex-rs.exe"
!define CLI_EXE "vortex-cli.exe"
; The updater looks for this file next to vortex-rs.exe to know it was installed.
!define UNINSTALLER "Uninstall Vortex RS.exe"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\VortexRS"
!define SETTINGS_KEY "Software\Vortex RS"

Name "${APP_NAME}"
OutFile "${OUTFILE}"
InstallDir "$LOCALAPPDATA\Programs\${APP_NAME}"
InstallDirRegKey HKCU "${SETTINGS_KEY}" "InstallDir"
BrandingText "${APP_NAME} ${VERSION}"

VIProductVersion "${VERSION_QUAD}"
VIAddVersionKey "ProductName" "${APP_NAME}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "FileDescription" "${APP_NAME} ${VERSION} setup"
VIAddVersionKey "CompanyName" "Vortex RS contributors"
VIAddVersionKey "LegalCopyright" "GPL-3.0. A port of Vortex; not affiliated with Nexus Mods."

Var UpdateMode

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING

!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipWhenUpdating
!define MUI_WELCOMEPAGE_TEXT "This installs ${APP_NAME} ${VERSION} for your Windows account. It doesn't need administrator rights.$\r$\n$\r$\n${APP_NAME} is a Rust port of the Vortex mod manager. It keeps its own settings and mods, separate from Vortex's.$\r$\n$\r$\nClick Next to continue."
!insertmacro MUI_PAGE_WELCOME
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipWhenUpdating
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_PAGE_CUSTOMFUNCTION_PRE SkipWhenUpdating
!define MUI_FINISHPAGE_RUN "$INSTDIR\${APP_EXE}"
!define MUI_FINISHPAGE_RUN_TEXT "Start ${APP_NAME}"
!define MUI_FINISHPAGE_SHOWREADME ""
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Create a desktop shortcut"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION CreateDesktopShortcut
!insertmacro MUI_PAGE_FINISH

!define MUI_UNCONFIRMPAGE_TEXT_TOP "${APP_NAME} will be removed from this folder. Your mods, profiles and settings (in %APPDATA%\vortex-rs) stay. Mods deployed into game folders stay deployed: purge them in ${APP_NAME} first if you want the games back as they were."
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${AtLeastWin10}
    MessageBox MB_OK|MB_ICONSTOP "${APP_NAME} needs Windows 10 or newer."
    Abort
  ${EndIf}
  SetShellVarContext current
  StrCpy $UpdateMode 0
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/UPDATE" $R1
  ${IfNot} ${Errors}
    StrCpy $UpdateMode 1
  ${EndIf}
FunctionEnd

Function un.onInit
  SetShellVarContext current
FunctionEnd

Function SkipWhenUpdating
  ${If} $UpdateMode == 1
    Abort
  ${EndIf}
FunctionEnd

Function CreateDesktopShortcut
  CreateShortcut "$DESKTOP\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0
FunctionEnd

; A running exe can't be opened for writing. The updater quits right after it
; starts this installer, so wait a little before asking.
!macro WaitUntilClosed FILE
  StrCpy $R8 0
  wait_${FILE}:
    ClearErrors
    IfFileExists "$INSTDIR\${FILE}" 0 done_${FILE}
    FileOpen $R9 "$INSTDIR\${FILE}" a
    IfErrors 0 closed_${FILE}
    IntOp $R8 $R8 + 1
    IntCmp $R8 30 0 0 ask_${FILE}
    Sleep 500
    Goto wait_${FILE}
  ask_${FILE}:
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "${APP_NAME} is still running. Close it, then click Retry." /SD IDCANCEL IDRETRY retry_${FILE}
    Abort "${APP_NAME} is still running."
  retry_${FILE}:
    StrCpy $R8 0
    Goto wait_${FILE}
  closed_${FILE}:
    FileClose $R9
  done_${FILE}:
!macroend

Section "Install"
  ${If} $UpdateMode == 1
    SetAutoClose true
  ${EndIf}
  SetOutPath "$INSTDIR"
  !insertmacro WaitUntilClosed "${APP_EXE}"
  !insertmacro WaitUntilClosed "${CLI_EXE}"

  File "${STAGE}\${APP_EXE}"
  File "${STAGE}\${CLI_EXE}"
  File "${STAGE}\LICENSE.txt"
  WriteUninstaller "$INSTDIR\${UNINSTALLER}"

  CreateShortcut "$SMPROGRAMS\${APP_NAME}.lnk" "$INSTDIR\${APP_EXE}" "" "$INSTDIR\${APP_EXE}" 0

  WriteRegStr HKCU "${SETTINGS_KEY}" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayName" "${APP_NAME}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "Publisher" "Vortex RS contributors"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "DisplayIcon" "$INSTDIR\${APP_EXE},0"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINSTALL_KEY}" "UninstallString" '"$INSTDIR\${UNINSTALLER}"'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "QuietUninstallString" '"$INSTDIR\${UNINSTALLER}" /S'
  WriteRegStr HKCU "${UNINSTALL_KEY}" "URLInfoAbout" "https://github.com/swsvindland/Vortex"
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $1 $2
  IntFmt $0 "0x%08X" $0
  WriteRegDWORD HKCU "${UNINSTALL_KEY}" "EstimatedSize" "$0"

  ${If} $UpdateMode == 1
    Exec '"$INSTDIR\${APP_EXE}"'
  ${EndIf}
SectionEnd

Section "Uninstall"
  !insertmacro WaitUntilClosed "${APP_EXE}"
  !insertmacro WaitUntilClosed "${CLI_EXE}"
  Delete "$INSTDIR\${APP_EXE}"
  Delete "$INSTDIR\${CLI_EXE}"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\${UNINSTALLER}"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\${APP_NAME}.lnk"
  Delete "$DESKTOP\${APP_NAME}.lnk"

  ; nxm:// links that open this copy would point at nothing now.
  ReadRegStr $0 HKCU "Software\Classes\nxm\shell\open\command" ""
  ${UnStrStr} $1 $0 "$INSTDIR\${APP_EXE}"
  ${If} $1 != ""
    DeleteRegKey HKCU "Software\Classes\nxm"
  ${EndIf}

  DeleteRegKey HKCU "${UNINSTALL_KEY}"
  DeleteRegKey HKCU "${SETTINGS_KEY}"
SectionEnd
