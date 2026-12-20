; CircleBack Setup: the Windows installer.
;
; Build with packaging/windows/build-installer.sh (needs NSIS 3, makensis), or:
;   makensis -DVERSION=0.17.19 -DSRC_EXE=path\to\circleback.exe -DOUT_FILE=CircleBack-Setup.exe circleback.nsi
;
; What it does:
; - installs just for the current user (%LOCALAPPDATA%\Programs\CircleBack, no
;   administrator rights; the same folder as Settings > Install for this user)
;   or for everyone (Program Files, asks for administrator approval);
; - adds a Start menu shortcut, an entry in Settings > Apps (uninstall) and an
;   App Paths entry (Win+R "circleback");
; - updates in place: a later Setup finds the installed copy, closes a running
;   CircleBack (asking first), replaces it, and starts it again;
; - registers CircleBack under "Open with" for the archives it can extract.
;
; Command line: /S silent, /CURRENTUSER or /ALLUSERS to pick the mode,
; /D=folder (last) for the folder of a new install.

Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!ifndef VERSION
  !error "pass -DVERSION=x.y.z"
!endif
!ifndef SRC_EXE
  !error "pass -DSRC_EXE=path to circleback.exe"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "CircleBack-Setup-${VERSION}.exe"
!endif
!ifndef ICON
  !define ICON "..\..\assets\icon\circleback.ico"
!endif

!define APP "CircleBack"
!define EXE "CircleBack.exe"
!define UNINST "Uninstall CircleBack.exe"
!define UKEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\CircleBack"
!define APPPATHS "Software\Microsoft\Windows\CurrentVersion\App Paths\CircleBack.exe"
!define PROGID "CircleBack.Archive"
!define CAPS "Software\CircleBack\Capabilities"

!include MUI2.nsh
!include LogicLib.nsh
!include nsDialogs.nsh
!include FileFunc.nsh
!include WordFunc.nsh
!include x64.nsh

Name "${APP}"
OutFile "${OUT_FILE}"
BrandingText "CircleBack ${VERSION}"
ShowInstDetails nevershow
ShowUninstDetails nevershow

VIProductVersion "${VERSION}.0"
VIFileVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "CircleBack"
VIAddVersionKey "FileDescription" "CircleBack Setup"
VIAddVersionKey "ProductVersion" "${VERSION}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" "CircleBack"

Var AllUsers      ; 1 = everyone (Program Files), 0 = this user
Var ModeGiven     ; /ALLUSERS or /CURRENTUSER on the command line
Var Elevated      ; started again with administrator rights by the mode page
Var Upgrade       ; 1 = an installed copy was found; update it in place
Var OldVersion
Var CustomDir     ; /D= given
Var WasRunning
Var RadioUser
Var RadioAll

!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_ABORTWARNING
!define MUI_FINISHPAGE_NOAUTOCLOSE

Page custom ModePage ModePageLeave
!define MUI_PAGE_CUSTOMFUNCTION_PRE DirPre
!insertmacro MUI_PAGE_DIRECTORY
!define MUI_PAGE_CUSTOMFUNCTION_SHOW FilesShow
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_TITLE "CircleBack is ready"
!define MUI_FINISHPAGE_TEXT "CircleBack ${VERSION} is installed. You find it in the Start menu.$\r$\n$\r$\nTo update later, run the Setup of a newer version: it replaces this one and keeps your settings."
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_TEXT "Start CircleBack"
!define MUI_FINISHPAGE_RUN_FUNCTION StartApp
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"

; ---------------------------------------------------------------- helpers

!macro IsAdmin _out
  UserInfo::GetAccountType
  Pop ${_out}
  ${If} ${_out} == "Admin"
    StrCpy ${_out} 1
  ${Else}
    StrCpy ${_out} 0
  ${EndIf}
!macroend

!macro UseMode
  SetRegView 64
  ${If} $AllUsers == 1
    SetShellVarContext all
  ${Else}
    SetShellVarContext current
  ${EndIf}
!macroend

; Read the installed copy from one registry root into $INSTDIR, $OldVersion.
!macro FindInstalled _root _mode
  ${If} $Upgrade != 1
    ReadRegStr $0 ${_root} "${UKEY}" "InstallLocation"
    ${If} $0 != ""
    ${AndIf} ${FileExists} "$0\${EXE}"
      StrCpy $INSTDIR $0
      StrCpy $AllUsers ${_mode}
      StrCpy $Upgrade 1
      ReadRegStr $OldVersion ${_root} "${UKEY}" "DisplayVersion"
    ${EndIf}
  ${EndIf}
!macroend

; Exit code of close-circleback.ps1 in $0: 10 when CircleBack was running.
!macro RunCloseScript _args
  InitPluginsDir
  File "/oname=$PLUGINSDIR\close-circleback.ps1" "close-circleback.ps1"
  ; 64-bit PowerShell (Setup is a 32-bit program): a 32-bit one can't see
  ; the path of a 64-bit process.
  StrCpy $0 "$WINDIR\Sysnative\WindowsPowerShell\v1.0\powershell.exe"
  ${IfNot} ${FileExists} $0
    StrCpy $0 "$SYSDIR\WindowsPowerShell\v1.0\powershell.exe"
  ${EndIf}
  nsExec::Exec '"$0" -NoProfile -NonInteractive -ExecutionPolicy Bypass -File "$PLUGINSDIR\close-circleback.ps1" -Dir "$INSTDIR" ${_args}'
  Pop $0
!macroend

; Start CircleBack as the signed-in user, also from an elevated Setup
; (Explorer starts it, so it doesn't inherit administrator rights).
Function StartApp
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\${EXE}"'
FunctionEnd

; Old Windows SHChangeNotify: Explorer reloads file associations and icons.
!macro AssocChanged
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
!macroend

!macro AddType _ext
  WriteRegStr SHCTX "Software\Classes\${_ext}\OpenWithProgids" "${PROGID}" ""
  WriteRegStr SHCTX "Software\Classes\Applications\${EXE}\SupportedTypes" "${_ext}" ""
  WriteRegStr SHCTX "${CAPS}\FileAssociations" "${_ext}" "${PROGID}"
!macroend

!macro RemoveType _ext
  DeleteRegValue SHCTX "Software\Classes\${_ext}\OpenWithProgids" "${PROGID}"
  DeleteRegKey /ifempty SHCTX "Software\Classes\${_ext}\OpenWithProgids"
  DeleteRegKey /ifempty SHCTX "Software\Classes\${_ext}"
!macroend

; Keep in step with SUFFIXES in src/archive.rs (Windows only sees the last
; extension, so .tar.gz is .gz).
!macro ArchiveTypes _m
  !insertmacro ${_m} ".zip"
  !insertmacro ${_m} ".cbz"
  !insertmacro ${_m} ".7z"
  !insertmacro ${_m} ".rar"
  !insertmacro ${_m} ".cbr"
  !insertmacro ${_m} ".001"
  !insertmacro ${_m} ".tar"
  !insertmacro ${_m} ".tgz"
  !insertmacro ${_m} ".txz"
  !insertmacro ${_m} ".tbz"
  !insertmacro ${_m} ".tbz2"
  !insertmacro ${_m} ".tzst"
  !insertmacro ${_m} ".gz"
  !insertmacro ${_m} ".xz"
  !insertmacro ${_m} ".bz2"
  !insertmacro ${_m} ".zst"
!macroend

; ---------------------------------------------------------------- install

Function .onInit
  StrCpy $CustomDir $INSTDIR
  StrCpy $AllUsers 0
  StrCpy $Upgrade 0
  StrCpy $ModeGiven 0
  StrCpy $Elevated 0
  StrCpy $WasRunning 0

  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "CircleBack needs 64-bit Windows." /SD IDOK
    Abort
  ${EndIf}

  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/ELEVATED" $0
  ${IfNot} ${Errors}
    StrCpy $Elevated 1
  ${EndIf}

  SetRegView 64
  ; An installed copy: this user's first (Setup, then Settings > Install for
  ; this user, which left no registry entry), then everyone's.
  !insertmacro FindInstalled HKCU 0
  ${If} $Upgrade != 1
  ${AndIf} ${FileExists} "$LOCALAPPDATA\Programs\CircleBack\${EXE}"
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\CircleBack"
    StrCpy $AllUsers 0
    StrCpy $Upgrade 1
  ${EndIf}
  !insertmacro FindInstalled HKLM 1

  ClearErrors
  ${GetOptions} $R0 "/ALLUSERS" $0
  ${IfNot} ${Errors}
    StrCpy $ModeGiven 1
    ${If} $AllUsers != 1
      StrCpy $Upgrade 0
    ${EndIf}
    StrCpy $AllUsers 1
  ${EndIf}
  ClearErrors
  ${GetOptions} $R0 "/CURRENTUSER" $0
  ${IfNot} ${Errors}
    StrCpy $ModeGiven 1
    ${If} $AllUsers != 0
      StrCpy $Upgrade 0
    ${EndIf}
    StrCpy $AllUsers 0
  ${EndIf}

  ${If} $Upgrade != 1
    Call DefaultDir
  ${EndIf}

  ; Downgrade check.
  ${If} $Upgrade == 1
  ${AndIf} $OldVersion != ""
    ${VersionCompare} "$OldVersion" "${VERSION}" $0
    ${If} $0 == 1
      MessageBox MB_YESNO|MB_ICONQUESTION "A newer CircleBack ($OldVersion) is installed. Replace it with ${VERSION}?" /SD IDYES IDYES +2
      Abort
    ${EndIf}
  ${EndIf}

  ; Everyone's copy needs administrator rights: when the mode is already
  ; known (an update, or /ALLUSERS), ask now.
  ${If} $AllUsers == 1
  ${AndIf} $Elevated != 1
    ${If} $Upgrade == 1
    ${OrIf} $ModeGiven == 1
      !insertmacro IsAdmin $0
      ${If} $0 != 1
        Call Elevate
        Quit
      ${EndIf}
    ${EndIf}
  ${EndIf}
FunctionEnd

Function DefaultDir
  ${If} $CustomDir != ""
    StrCpy $INSTDIR $CustomDir
  ${ElseIf} $AllUsers == 1
    StrCpy $INSTDIR "$PROGRAMFILES64\CircleBack"
  ${Else}
    StrCpy $INSTDIR "$LOCALAPPDATA\Programs\CircleBack"
  ${EndIf}
FunctionEnd

; Run this Setup again with administrator rights for everyone's copy.
Function Elevate
  StrCpy $1 "/ALLUSERS /ELEVATED"
  ${If} ${Silent}
    StrCpy $1 "/S $1"
  ${EndIf}
  ${If} $CustomDir != ""
    StrCpy $1 "$1 /D=$CustomDir"
  ${EndIf}
  ClearErrors
  ExecShellWait "runas" "$EXEPATH" "$1"
  ${If} ${Errors}
    MessageBox MB_ICONEXCLAMATION "Installing for everyone needs administrator approval. You can install just for yourself instead, without it." /SD IDOK
    SetErrors
  ${EndIf}
FunctionEnd

Function ModePage
  ${If} $Upgrade == 1
  ${OrIf} $ModeGiven == 1
  ${OrIf} $Elevated == 1
    Abort
  ${EndIf}
  !insertmacro MUI_HEADER_TEXT "Install CircleBack ${VERSION}" "Who should be able to use CircleBack on this PC?"
  nsDialogs::Create 1018
  Pop $0
  ${NSD_CreateRadioButton} 0 0u 100% 12u "Just for me (recommended, no administrator rights needed)"
  Pop $RadioUser
  ${NSD_CreateLabel} 12u 13u -12u 12u "$LOCALAPPDATA\Programs\CircleBack"
  Pop $0
  ${NSD_CreateRadioButton} 0 34u 100% 12u "For everyone who uses this PC (asks for administrator approval)"
  Pop $RadioAll
  ${NSD_CreateLabel} 12u 47u -12u 12u "$PROGRAMFILES64\CircleBack"
  Pop $0
  ${NSD_CreateLabel} 0 72u 100% 36u "Either way you get a Start menu shortcut, an entry in Settings > Apps to uninstall it, and CircleBack under Open with for .zip, .7z, .rar and .tar archives. Your settings are kept when you update."
  Pop $0
  ${If} $AllUsers == 1
    ${NSD_Check} $RadioAll
  ${Else}
    ${NSD_Check} $RadioUser
  ${EndIf}
  nsDialogs::Show
FunctionEnd

Function ModePageLeave
  ${NSD_GetState} $RadioAll $0
  ${If} $0 == ${BST_CHECKED}
    StrCpy $AllUsers 1
    !insertmacro IsAdmin $0
    ${If} $0 != 1
      Call Elevate
      ${If} ${Errors}
        Abort ; stay on this page
      ${EndIf}
      Quit
    ${EndIf}
  ${Else}
    StrCpy $AllUsers 0
  ${EndIf}
  Call DefaultDir
FunctionEnd

Function DirPre
  ${If} $Upgrade == 1
    Abort
  ${EndIf}
FunctionEnd

Function FilesShow
  ${If} $Upgrade == 1
  ${AndIf} $OldVersion != ""
  ${AndIf} $OldVersion != "${VERSION}"
    !insertmacro MUI_HEADER_TEXT "Updating CircleBack" "From $OldVersion to ${VERSION}"
  ${ElseIf} $Upgrade == 1
    !insertmacro MUI_HEADER_TEXT "Updating CircleBack" "To ${VERSION}"
  ${EndIf}
FunctionEnd

Section "CircleBack" SecMain
  SectionIn RO
  !insertmacro UseMode
  SetOutPath "$INSTDIR"

  ; Close CircleBack if it runs from this folder (asking first).
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    !insertmacro RunCloseScript ""
    ${If} $0 == 10
      StrCpy $WasRunning 1
      MessageBox MB_OKCANCEL|MB_ICONINFORMATION "CircleBack is open. Setup will close it to update it, and start it again afterwards.$\r$\n$\r$\nLet copies or moves in progress finish first, then press OK." /SD IDOK IDOK +2
      Abort "Cancelled: CircleBack is still open."
      DetailPrint "Closing CircleBack..."
      !insertmacro RunCloseScript "-Close"
    ${EndIf}
  ${EndIf}

  ; Replace the exe. Windows lets a running exe be renamed but not deleted,
  ; so one that still runs (e.g. as administrator) is set aside the way
  ; CircleBack itself does it; CircleBack deletes it when it next starts.
  Delete "$INSTDIR\${EXE}"
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    StrCpy $1 ""
    StrCpy $2 1
    ${Do}
      ${IfNot} ${FileExists} "$INSTDIR\${EXE}.old$1"
        ${Break}
      ${EndIf}
      Delete "$INSTDIR\${EXE}.old$1"
      ${IfNot} ${FileExists} "$INSTDIR\${EXE}.old$1"
        ${Break}
      ${EndIf}
      IntOp $2 $2 + 1
      StrCpy $1 $2
    ${Loop}
    Rename "$INSTDIR\${EXE}" "$INSTDIR\${EXE}.old$1"
    Delete /REBOOTOK "$INSTDIR\${EXE}.old$1"
  ${EndIf}
  ClearErrors
  File "/oname=${EXE}" "${SRC_EXE}"
  ${If} ${Errors}
    MessageBox MB_ICONSTOP "Could not write $INSTDIR\${EXE}. Close CircleBack and run Setup again." /SD IDOK
    Abort "Could not write ${EXE}."
  ${EndIf}
  WriteUninstaller "$INSTDIR\${UNINST}"

  ; Start menu. (CircleBack gives the shortcut its accent-colored icon when
  ; it starts.)
  CreateShortcut "$SMPROGRAMS\CircleBack.lnk" "$INSTDIR\${EXE}" "" "$INSTDIR\${EXE}" 0 SW_SHOWNORMAL "" "CircleBack file manager"

  ; Settings > Apps.
  ${If} $AllUsers == 1
    StrCpy $1 "/ALLUSERS"
  ${Else}
    StrCpy $1 "/CURRENTUSER"
  ${EndIf}
  WriteRegStr SHCTX "${UKEY}" "DisplayName" "CircleBack"
  WriteRegStr SHCTX "${UKEY}" "DisplayVersion" "${VERSION}"
  WriteRegStr SHCTX "${UKEY}" "Publisher" "CircleBack"
  WriteRegStr SHCTX "${UKEY}" "DisplayIcon" "$INSTDIR\${EXE},0"
  WriteRegStr SHCTX "${UKEY}" "InstallLocation" "$INSTDIR"
  WriteRegStr SHCTX "${UKEY}" "UninstallString" '"$INSTDIR\${UNINST}" $1'
  WriteRegStr SHCTX "${UKEY}" "QuietUninstallString" '"$INSTDIR\${UNINST}" $1 /S'
  WriteRegDWORD SHCTX "${UKEY}" "NoModify" 1
  WriteRegDWORD SHCTX "${UKEY}" "NoRepair" 1
  ${GetSize} "$INSTDIR" "/S=0K" $0 $2 $3
  WriteRegDWORD SHCTX "${UKEY}" "EstimatedSize" "$0"

  ; Win+R "circleback".
  WriteRegStr SHCTX "${APPPATHS}" "" "$INSTDIR\${EXE}"
  WriteRegStr SHCTX "${APPPATHS}" "Path" "$INSTDIR"

  ; Open with: archives CircleBack extracts (src/archive.rs). It opens the
  ; Extract window, like a double-click in CircleBack.
  WriteRegStr SHCTX "Software\Classes\${PROGID}" "" "Archive"
  WriteRegStr SHCTX "Software\Classes\${PROGID}" "FriendlyTypeName" "Archive"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\DefaultIcon" "" "$INSTDIR\${EXE},0"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\shell" "" "open"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\shell\open" "FriendlyAppName" "CircleBack"
  WriteRegStr SHCTX "Software\Classes\${PROGID}\shell\open\command" "" '"$INSTDIR\${EXE}" --extract "%1"'
  WriteRegStr SHCTX "Software\Classes\Applications\${EXE}" "FriendlyAppName" "CircleBack"
  WriteRegStr SHCTX "Software\Classes\Applications\${EXE}\shell\open\command" "" '"$INSTDIR\${EXE}" --extract "%1"'
  WriteRegStr SHCTX "${CAPS}" "ApplicationName" "CircleBack"
  WriteRegStr SHCTX "${CAPS}" "ApplicationDescription" "File manager with Miller columns; extracts .zip, .7z, .rar and .tar archives."
  WriteRegStr SHCTX "Software\RegisteredApplications" "CircleBack" "${CAPS}"
  !insertmacro ArchiveTypes AddType
  !insertmacro AssocChanged

  ; Start it again if Setup closed it (a silent update shows no Finish page).
  ${If} ${Silent}
  ${AndIf} $WasRunning == 1
    Call StartApp
  ${EndIf}
SectionEnd

; ---------------------------------------------------------------- uninstall

Function un.onInit
  StrCpy $AllUsers 0
  ${GetParameters} $R0
  ClearErrors
  ${GetOptions} $R0 "/ALLUSERS" $0
  ${IfNot} ${Errors}
    StrCpy $AllUsers 1
  ${EndIf}
  ${If} $AllUsers == 1
    !insertmacro IsAdmin $0
    ${If} $0 != 1
      StrCpy $1 "/ALLUSERS"
      ${If} ${Silent}
        StrCpy $1 "/S $1"
      ${EndIf}
      ClearErrors
      ExecShellWait "runas" "$EXEPATH" "$1 _?=$INSTDIR"
      Quit
    ${EndIf}
  ${EndIf}
FunctionEnd

Section "Uninstall"
  !insertmacro UseMode

  !insertmacro RunCloseScript ""
  ${If} $0 == 10
    MessageBox MB_OKCANCEL|MB_ICONINFORMATION "CircleBack is open. It will be closed now." /SD IDOK IDOK +2
    Abort "Cancelled: CircleBack is still open."
    !insertmacro RunCloseScript "-Close"
  ${EndIf}

  ; If CircleBack opens folders (Settings > default file manager), give them
  ; back to File Explorer before the exe goes.
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    ExecWait '"$INSTDIR\${EXE}" --uninstall-cleanup'
  ${EndIf}

  Delete "$SMPROGRAMS\CircleBack.lnk"
  Delete "$INSTDIR\${EXE}"
  Delete "$INSTDIR\${EXE}.old*"
  Delete "$INSTDIR\${UNINST}"
  RMDir "$INSTDIR"
  ${If} ${FileExists} "$INSTDIR\${EXE}"
    Delete /REBOOTOK "$INSTDIR\${EXE}"
    RMDir /REBOOTOK "$INSTDIR"
  ${EndIf}

  !insertmacro ArchiveTypes RemoveType
  DeleteRegKey SHCTX "Software\Classes\${PROGID}"
  DeleteRegKey SHCTX "Software\Classes\Applications\${EXE}"
  DeleteRegValue SHCTX "Software\RegisteredApplications" "CircleBack"
  DeleteRegKey SHCTX "${CAPS}"
  DeleteRegKey /ifempty SHCTX "Software\CircleBack"
  DeleteRegKey SHCTX "${APPPATHS}"
  DeleteRegKey SHCTX "${UKEY}"
  !insertmacro AssocChanged
  ; Settings and the crash log stay in %LOCALAPPDATA%\CircleBack.
SectionEnd
