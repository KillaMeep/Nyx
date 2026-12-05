; The Nyx installer. Installs for the current user only (no administrator prompt) into
; %LOCALAPPDATA%\Programs\Nyx, which Nyx can write to, so its built-in updater can replace nyx.exe.
; Adds a Start menu entry and an entry under Settings > Apps with an uninstaller.
;
; Built in CI on Linux:  makensis -DVERSION=1.0.0 -DEXE=path/to/nyx.exe -DOUT=NyxSetup.exe installer/nyx.nsi

Unicode true
SetCompressor /SOLID lzma
RequestExecutionLevel user

!ifndef VERSION
  !error "pass -DVERSION=x.y.z"
!endif
!ifndef EXE
  !error "pass -DEXE=path to nyx.exe"
!endif
!ifndef OUT
  !define OUT "NyxSetup.exe"
!endif

!define UNINST_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\Nyx"

Name "Nyx"
OutFile "${OUT}"
InstallDir "$LOCALAPPDATA\Programs\Nyx"
InstallDirRegKey HKCU "${UNINST_KEY}" "InstallLocation"
BrandingText "Nyx ${VERSION}"
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "Nyx"
VIAddVersionKey "FileDescription" "Nyx installer"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "KillaMeep"

!include "MUI2.nsh"
!include "LogicLib.nsh"
!include "nsDialogs.nsh"
!define MUI_ICON "../crates/nyx/assets/nyx.ico"
!define MUI_UNICON "../crates/nyx/assets/nyx.ico"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Open Nyx"
!define MUI_FINISHPAGE_RUN_FUNCTION FinishOpen
; the second box on the last page: set up "run as administrator without asking" (a scheduled task),
; so Nyx shows network use per process and cleans memory without a prompt each time
!define MUI_FINISHPAGE_SHOWREADME
; kept to one line: the box does not grow for a second one
!define MUI_FINISHPAGE_SHOWREADME_TEXT "Run as administrator without asking"
; the side picture on the first and last pages, in Nyx's colors instead of NSIS's stock one
!define MUI_WELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_UNWELCOMEFINISHPAGE_BITMAP "side.bmp"
!define MUI_FINISHPAGE_SHOWREADME_FUNCTION FinishAdmin

!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Var AdminDone

; the task, set up by Nyx itself with administrator rights (the Windows permission prompt)
Function SetUpAdmin
  ${If} $AdminDone != 1
    StrCpy $AdminDone 1
    ExecShellWait "runas" "$INSTDIR\nyx.exe" "--admin-task on" SW_HIDE
  ${EndIf}
FunctionEnd

; the "Open Nyx" box's function runs first: set up the task before opening Nyx, so it opens elevated
Function FinishOpen
  ${NSD_GetState} $mui.FinishPage.ShowReadme $0
  ${If} $0 == ${BST_CHECKED}
    Call SetUpAdmin
  ${EndIf}
  Exec '"$INSTDIR\nyx.exe"'
FunctionEnd

Function FinishAdmin
  Call SetUpAdmin
FunctionEnd

; Nyx holds its own exe open while running; close it before replacing or removing the file.
!macro CloseNyx
  nsExec::Exec 'taskkill /im nyx.exe /f'
  Sleep 500
!macroend

Section "Nyx" SecMain
  SectionIn RO
  !insertmacro CloseNyx
  SetOutPath "$INSTDIR"
  File "/oname=nyx.exe" "${EXE}"
  ; a copy left aside by an update
  Delete "$INSTDIR\nyx.old"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  CreateShortcut "$SMPROGRAMS\Nyx.lnk" "$INSTDIR\nyx.exe"

  WriteRegStr HKCU "${UNINST_KEY}" "DisplayName" "Nyx"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST_KEY}" "Publisher" "KillaMeep"
  WriteRegStr HKCU "${UNINST_KEY}" "DisplayIcon" "$INSTDIR\nyx.exe"
  WriteRegStr HKCU "${UNINST_KEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST_KEY}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST_KEY}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST_KEY}" "NoRepair" 1
  ; size in KB, for Settings > Apps
  WriteRegDWORD HKCU "${UNINST_KEY}" "EstimatedSize" 17000
SectionEnd

Section "Uninstall"
  !insertmacro CloseNyx
  ; the "run as administrator" task, if it was set up (removing it needs the permission prompt)
  nsExec::Exec 'schtasks /query /tn "\Nyx\Run as administrator"'
  Pop $0
  ${If} $0 == 0
    ExecShellWait "runas" "schtasks.exe" '/delete /tn "\Nyx\Run as administrator" /f' SW_HIDE
  ${EndIf}
  Delete "$INSTDIR\nyx.exe"
  Delete "$INSTDIR\nyx.old"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Nyx.lnk"
  ; "Start with Windows", if it was turned on
  DeleteRegValue HKCU "Software\Microsoft\Windows\CurrentVersion\Run" "Nyx"
  DeleteRegKey HKCU "${UNINST_KEY}"
  ; settings in %APPDATA%\Nyx are kept, like most apps do
SectionEnd
