; NSIS installer for Flint.
;
; Per-user install (no admin prompt): a launcher should not need to escalate
; just to exist, and $LOCALAPPDATA is writable without elevation.

!include "MUI2.nsh"

!ifndef VERSION
  !define VERSION "0.1.0"
!endif
!ifndef SRCDIR
  !define SRCDIR "target/release"
!endif
!ifndef OUTDIR
  !define OUTDIR "dist"
!endif

Name "Flint"
OutFile "${OUTDIR}\Flint-${VERSION}-windows-x64-setup.exe"
InstallDir "$LOCALAPPDATA\Programs\Flint"
RequestExecutionLevel user
SetCompressor /SOLID lzma

!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "SimpChinese"
!insertmacro MUI_LANGUAGE "English"

Section "Flint" SecMain
  SetOutPath "$INSTDIR"
  File "${SRCDIR}\flint.exe"

  CreateShortcut "$SMPROGRAMS\Flint.lnk" "$INSTDIR\flint.exe"
  CreateShortcut "$DESKTOP\Flint.lnk" "$INSTDIR\flint.exe"

  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flint" \
      "DisplayName" "Flint"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flint" \
      "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flint" \
      "UninstallString" "$INSTDIR\uninstall.exe"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flint" \
      "Publisher" "jiangnan"
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\flint.exe"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"

  Delete "$SMPROGRAMS\Flint.lnk"
  Delete "$DESKTOP\Flint.lnk"

  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Flint"
  ; The index and config live under %APPDATA%\Flint and are deliberately kept:
  ; reinstalling should not throw away the user's index.
SectionEnd
