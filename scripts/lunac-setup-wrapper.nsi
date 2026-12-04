; Lunac setup compatibility wrapper -- NSIS 3.x
;
; The visible installer is the Inno Setup dark wizard (scripts\lunac-v2-installer.iss).
; This tiny wrapper exists for one reason: old Lunac builds auto-update by running
; `Setup.exe /S /D=<dir>` (NSIS flags). Inno Setup only understands `/SILENT` and
; `/DIR=`. The wrapper is silent, embeds the Inno installer, translates the flags
; and waits for it, so both old updaters and manual installs work with one filename.
;
; Build (from build-release-v2.ps1):
;   makensis /DINNER_SETUP=<inner-inno.exe> /DOUTER_SETUP=<final.exe> ^
;            /DPRODUCT_VERSION=<x.y.z> scripts\lunac-setup-wrapper.nsi

!include "StrFunc.nsh"
!include "LogicLib.nsh"
${Using:StrFunc} StrStr

!ifndef INNER_SETUP
  !error "INNER_SETUP is required (the compiled Inno Setup exe)"
!endif
!ifndef OUTER_SETUP
  !error "OUTER_SETUP is required (the final Setup.exe path)"
!endif
!ifndef PRODUCT_VERSION
  !define PRODUCT_VERSION "1.0.1"
!endif

Name "Lunac Setup"
OutFile "${OUTER_SETUP}"
InstallDir "$LOCALAPPDATA\Lunac"
RequestExecutionLevel user
; SetCompress off (CMD-025): the inner Inno setup is already lzma2/max solid
; compressed, so compressing the wrapper again paid the LZMA cost twice for no
; size gain.
SetCompress off
SilentInstall silent
ShowInstDetails nevershow
Icon "${__FILEDIR__}\..\app-flutter\windows\runner\resources\app_icon.ico"

VIProductVersion "${PRODUCT_VERSION}.0"
VIAddVersionKey /LANG=1033 "ProductName" "Lunac"
VIAddVersionKey /LANG=1033 "FileDescription" "Lunac Setup"
VIAddVersionKey /LANG=1033 "FileVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${PRODUCT_VERSION}"
VIAddVersionKey /LANG=1033 "LegalCopyright" "Lunac"

Var InnoArgs
Var InnerExe
Var Flag
Var Scanned
Var Rest
Var ScanLen
Var ScanCut

; Blank every double-quoted segment of $CMDLINE into $Scanned, so a switch-like
; substring inside a path (`/DIR="C:\a /S b"`) can never be read as a switch.
; Strict token matching below then only has to deal with spaces.
Function LunacStripQuotes
  StrCpy $Scanned ""
  StrCpy $Rest "$CMDLINE"
  lunac_strip_loop:
  ${StrStr} $R1 "$Rest" '"'
  ${If} $R1 == ""
    StrCpy $Scanned "$Scanned$Rest"
    Goto lunac_strip_done
  ${EndIf}
  StrLen $ScanLen "$Rest"
  StrLen $R3 "$R1"
  IntOp $ScanCut $ScanLen - $R3          ; characters before the opening quote
  StrCpy $R2 "$Rest" $ScanCut
  StrCpy $R1 "$R1" "" 1                  ; drop the opening quote
  ${StrStr} $R1 "$R1" '"'
  ${If} $R1 == ""
    StrCpy $Scanned "$Scanned$R2"        ; unterminated quote: keep the text
    Goto lunac_strip_done
  ${EndIf}
  StrCpy $R1 "$R1" "" 1                  ; drop the closing quote
  StrCpy $Scanned "$Scanned$R2 "
  StrCpy $Rest "$R1"
  Goto lunac_strip_loop
  lunac_strip_done:
FunctionEnd

Section "Install"
  InitPluginsDir
  SetOutPath "$PLUGINSDIR"
  File /oname=$PLUGINSDIR\LunacInnoSetup.exe "${INNER_SETUP}"
  StrCpy $InnerExe "$PLUGINSDIR\LunacInnoSetup.exe"

  ; Old Lunac builds hand off with "/S" (NSIS flag); new builds send Inno's own
  ; /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DIR=<dir>. Translate the old form,
  ; then forward every Inno switch we understand -- the wrapper only runs the
  ; inner setup, so anything not copied into $InnoArgs would be lost.
  Call LunacStripQuotes
  StrCpy $Scanned " $Scanned "          ; pad so whole tokens match

  StrCpy $InnoArgs "/NORESTART /SUPPRESSMSGBOXES"

  ; Whole-token match only (never ${StrStr} on the raw line): "/S" padded with
  ; spaces cannot match /SILENT, /SUPPRESSMSGBOXES, /SP- or a path fragment.
  StrCpy $R0 0
  ${StrStr} $Flag "$Scanned" " /S "
  ${If} $Flag != ""
    StrCpy $R0 1
  ${EndIf}
  ${StrStr} $Flag "$Scanned" " /VERYSILENT "
  ${If} $Flag != ""
    StrCpy $R0 1
  ${EndIf}
  ; Old /S only showed a progress window (Inno /SILENT); an update handoff
  ; should show nothing at all, so both forms map to /VERYSILENT.
  ${If} $R0 = 1
    StrCpy $InnoArgs "$InnoArgs /VERYSILENT"
  ${EndIf}
  ${StrStr} $Flag "$Scanned" " /SILENT "
  ${If} $Flag != ""
    StrCpy $InnoArgs "$InnoArgs /SILENT"
  ${EndIf}
  ${StrStr} $Flag "$Scanned" " /SP- "
  ${If} $Flag != ""
    StrCpy $InnoArgs "$InnoArgs /SP-"
  ${EndIf}

  ; Install dir: a new-style Inno /DIR= wins. Its value has to be cleaned and
  ; re-quoted here (CMD-025R) because the callers hand it over three different
  ; ways:
  ;   - our own updater passes the raw path, so with spaces Process.start emits
  ;     `/DIR=C:\Program Files\Lunac` and the closing quote of the whole
  ;     argument lands in $R1 as a trailing `"`;
  ;   - a hand-typed / cmd line usually sends `/DIR="C:\a b"`, so $R1 carries
  ;     both quotes, often with a trailing space (or a switch after it);
  ;   - a bare `/DIR=C:\Lunac` carries none.
  ; Inno accepts exactly one balanced pair, so: drop the leading quotes/spaces,
  ; cut the value at the first quote that is left (a path never contains one --
  ; anything there belongs to a trailing switch), trim the trailing spaces, and
  ; quote the result exactly once. Old `/D=<dir>` is consumed by NSIS into
  ; $INSTDIR itself; the default value means no /D= was given, so let Inno use
  ; its own migration/default in that case.
  ${StrStr} $R1 "$CMDLINE" "/DIR="
  ${If} $R1 != ""
    StrCpy $R1 "$R1" "" 5                ; drop "/DIR=", keep the raw remainder
    ; Leading quotes / spaces (8 passes is just a stop for garbage).
    StrCpy $R2 0
    ${Do}
      StrCpy $R3 "$R1" 1
      ${If} $R3 != '"'
      ${AndIf} $R3 != ' '
        ${ExitDo}
      ${EndIf}
      StrCpy $R1 "$R1" "" 1
      IntOp $R2 $R2 + 1
    ${LoopUntil} $R2 >= 8
    ; The path ends at the first leftover quote.
    StrCpy $R4 ""
    ${StrStr} $R4 "$R1" '"'
    ${If} $R4 != ""
      StrLen $R5 "$R4"
      StrLen $R6 "$R1"
      IntOp $R5 $R6 - $R5                ; characters before that quote
      ${If} $R5 > 0
        StrCpy $R1 "$R1" $R5
      ${Else}
        StrCpy $R1 ""
      ${EndIf}
    ${EndIf}
    ; Trailing spaces.
    StrCpy $R2 0
    ${Do}
      StrCpy $R3 "$R1" 1 -1
      ${If} $R3 != ' '
        ${ExitDo}
      ${EndIf}
      StrCpy $R1 "$R1" -1
      IntOp $R2 $R2 + 1
    ${LoopUntil} $R2 >= 8
    ${If} $R1 != ""
      StrCpy $InnoArgs "$InnoArgs /DIR=$\"$R1$\""
    ${EndIf}
  ${Else}
    StrCpy $R1 "$LOCALAPPDATA\Lunac"
    ${If} $INSTDIR != $R1
      StrCpy $InnoArgs "$InnoArgs /DIR=$\"$INSTDIR$\""
    ${EndIf}
  ${EndIf}

  DetailPrint "Starting Lunac setup..."
  ExecWait '"$InnerExe" $InnoArgs' $Flag
  SetErrorLevel $Flag
SectionEnd
