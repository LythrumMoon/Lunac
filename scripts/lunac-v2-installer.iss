; Lunac v2 installer -- Inno Setup 6.7+ (dark themed wizard)
;
; Why Inno Setup:
;   - Inno 6.7 has a built-in dark wizard style that repaints the page body,
;     the navigation buttons and the title bar (NSIS's native button bar cannot
;     be fully themed without a custom UI plugin).
;   - Custom pages / checkboxes are first-class Pascal Script, so the install
;     folder and the "start on boot" option live on the same page.
;
; Build:
;   ISCC.exe /DMyAppVersion=1.0.1 scripts\lunac-v2-installer.iss
;
; The PowerShell build script falls back to scripts\lunac-v2-installer.nsi when
; ISCC.exe is not installed.

#ifndef MyAppVersion
  #define MyAppVersion "1.0.1"
#endif
#ifndef MyAppName
  #define MyAppName "Lunac"
#endif
#ifndef MyAppId
  #define MyAppId "Lunac.Desktop.AI"
#endif
#ifndef MyOutputBaseFilename
  #define MyOutputBaseFilename "Lunac-" + MyAppVersion + "-Setup"
#endif
; 1 = normal install (launch app, stop running instance on uninstall);
; 0 = test build (no launch, no process kills, separate shortcut names).
#ifndef MyRunApp
  #define MyRunApp 1
#endif
; 1 = read the old NSIS InstallLocation; 0 = test build (always use DefaultDirName).
#ifndef MyMigrateOldDir
  #define MyMigrateOldDir 1
#endif

[Setup]
AppId={#MyAppId}
AppName={#MyAppName}
AppVersion={#MyAppVersion}
AppPublisher=Lunac
AppPublisherURL=https://github.com/LythrumMoon/Lunac
AppSupportURL=https://github.com/LythrumMoon/Lunac
DefaultDirName={localappdata}\{#MyAppName}
DefaultGroupName={#MyAppName}
DisableProgramGroupPage=yes
DisableWelcomePage=no
PrivilegesRequired=lowest
OutputDir=..\release
OutputBaseFilename={#MyOutputBaseFilename}
SetupIconFile=..\app-flutter\windows\runner\resources\app_icon.ico
UninstallDisplayIcon={app}\lunac.exe
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern dark includetitlebar
WizardImageFile=installer-welcome.bmp
WizardSmallImageFile=installer-small.bmp
WizardImageBackColor=$001B1816
WizardBackColor=$001B1816
WizardImageStretch=no
UsePreviousAppDir=yes
CloseApplications=no

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[InstallDelete]
; Migrate from the NSIS installer: its uninstaller is replaced by Inno's.
Type: files; Name: "{app}\uninstall.exe"
; Legacy NSIS start-menu entry (the old layout had no group folder).
Type: files; Name: "{autoprograms}\{#MyAppName}\Uninstall.lnk"

[Files]
Source: "..\release\LunacV2\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

[Icons]
Name: "{autoprograms}\{#MyAppName}"; Filename: "{app}\lunac.exe"
Name: "{autoprograms}\Uninstall {#MyAppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#MyAppName}"; Filename: "{app}\lunac.exe"; Check: DesktopIconChecked

[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "{#MyAppName}"; ValueData: """{app}\lunac.exe"" --background"; Flags: uninsdeletevalue; Check: AutoStartChecked

#if MyRunApp
[Run]
Filename: "{app}\lunac.exe"; Description: "Open {#MyAppName} now"; Flags: postinstall nowait skipifsilent
Filename: "{app}\lunac.exe"; Parameters: "--background"; Flags: nowait runhidden; Check: IsSilentMode
#endif

; Process termination lives in [Code] (StopLunacProcesses): the old
; `taskkill /f /im agent.exe` killed every unrelated agent.exe on the machine.

; P0-15 (CMD-025) / CMD-091: never delete "{app}" wholesale. The 5+1 layout
; keeps config\ , state\ , extensions\ and workspace\ -- they hold what the user
; installed, configured and worked on. Only the pure Flutter runtime (data\) and
; rebuildable caches (cache\) are auto-wiped.
[UninstallDelete]
Type: filesandordirs; Name: "{app}\data"
Type: filesandordirs; Name: "{app}\cache"

[Code]
var
  AutoStartCheckBox: TNewCheckBox;
  DesktopIconCheckBox: TNewCheckBox;

// P0-15 (CMD-025): scoped process termination.
//
// `taskkill /f /im agent.exe` killed EVERY agent.exe on the machine, including
// unrelated ones (agent.exe is a common name). Only processes whose image lives
// under this {app} are ours, and lunac.exe gets a graceful CloseMainWindow first
// so the tray app can flush its state before we force the rest.
procedure StopLunacProcesses;
var
  ResultCode: Integer;
  Dir: String;
  Script: String;
begin
  // Two traps this code has to dodge (CMD-025R):
  //   - Get-Process hands back System.Diagnostics.Process, whose image path is
  //     .Path. .ExecutablePath only exists on Win32_Process, so the old filter
  //     compared $null and matched nothing -- no lunac.exe was ever stopped.
  //   - A trailing backslash just before a closing double quote breaks the
  //     -Command line, and "" is PowerShell's own escape for one quote. So the
  //     path goes in a single-quoted PowerShell string (with '' doubling) and
  //     the whole -Command script stays on one line, no #13#10.
  Dir := AddBackslash(ExpandConstant('{app}'));
  StringChangeEx(Dir, '''', '''''', True);
  Script :=
    '$dir = ''' + Dir + '''; ' +
    '$ours = @(Get-Process -ErrorAction SilentlyContinue | Where-Object { ' +
    '$path = ''''; try { $path = [string]$_.Path } catch {}; ' +
    '($path.Length -gt 0) -and $path.StartsWith($dir, [StringComparison]::OrdinalIgnoreCase) }); ' +
    'foreach ($p in $ours) { if ($p.ProcessName -ne ''lunac'') { continue }; ' +
    'try { [void]$p.CloseMainWindow(); [void]$p.WaitForExit(5000) } catch {} }; ' +
    'foreach ($p in $ours) { try { if (-not $p.HasExited) { $p.Kill(); [void]$p.WaitForExit(3000) } } catch {} }';
  Exec(ExpandConstant('{sys}\WindowsPowerShell\v1.0\powershell.exe'),
    '-NoProfile -NonInteractive -ExecutionPolicy Bypass -Command "' + Script + '"',
    '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Sleep(500);
end;

// 1 when a Lunac install already exists (registry entry or the exe itself).
//
// P0 (CMD-031): this runs from InitializeWizard, and {app} is NOT initialized
// yet at that point -- expanding it there aborts setup with
// `Internal error: An attempt was made to expand the "app" constant before it
// was initialized.` The caller therefore passes the directory the wizard is
// currently showing (WizardForm.DirEdit.Text) instead.
//
// The exe probe uses the literal 'lunac.exe', not '{#MyAppName}.exe': the
// shipped binary is lunac.exe for every build name (a probe / renamed build
// would otherwise look for an exe that never exists).
//
// Inno writes its uninstall entry as `Uninstall\<AppId>_is1`; the bare AppId
// key is only the legacy NSIS entry we migrate away from in CurStepChanged.
function HasExistingInstall(const TargetDir: String): Boolean;
var
  Existing: String;
begin
  Result := RegValueExists(HKCU,
      'Software\Microsoft\Windows\CurrentVersion\Run', '{#MyAppName}') or
    RegQueryStringValue(HKCU,
      'Software\Microsoft\Windows\CurrentVersion\Uninstall\{#MyAppId}_is1',
      'InstallLocation', Existing) or
    ((CompareText('{#MyAppName}', 'Lunac') = 0) and
      RegQueryStringValue(HKCU,
        'Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac',
        'InstallLocation', Existing)) or
    ((TargetDir <> '') and FileExists(AddBackslash(TargetDir) + 'lunac.exe'));
end;

// Remove one subdirectory of {app}, and only that one: the path is rebuilt from
// {app} + a literal name here, never taken from the user or the environment.
procedure RemoveUserDataDir(const Name: String);
var
  Target: String;
begin
  Target := AddBackslash(ExpandConstant('{app}')) + Name;
  if DirExists(Target) then
    DelTree(Target, True, True, True);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  // A running lunac.exe / agent.exe under {app} locks its own files. Stop them
  // first (scoped, see StopLunacProcesses); silent uninstalls included, because
  // nobody is there to close the app by hand.
  if CurUninstallStep = usUninstall then
  begin
    StopLunacProcesses;
    exit;
  end;

  // Silent runs are updater/downgrade handoffs: they must not touch user data.
  if (CurUninstallStep <> usPostUninstall) or WizardSilent then
    exit;

  if MsgBox('Also delete your Lunac data?' + #13#10 + #13#10 +
      'This removes config, state, extensions and workspace from ' +
      ExpandConstant('{app}') + '.' + #13#10 +
      'Keep it if you plan to reinstall Lunac later.', mbConfirmation,
      MB_YESNO or MB_DEFBUTTON2) <> IDYES then
    exit;

  // Exactly these subdirectories -- never the parent, never a wildcard.
  // The first four are the 5+1 user data buckets; the rest are pre-v3
  // leftovers that only an upgraded install can still have.
  RemoveUserDataDir('config');
  RemoveUserDataDir('state');
  RemoveUserDataDir('extensions');
  RemoveUserDataDir('workspace');
  RemoveUserDataDir('plugins');
  RemoveUserDataDir('plugin-data');
  RemoveUserDataDir('runtime');
  RemoveUserDataDir('sandbox');
  RemoveUserDataDir('Modules');
  RemoveUserDataDir('ModuleData');
  RemoveUserDataDir('skills');
  RemoveUserDataDir('tools');
  RemoveUserDataDir('prompts');
end;

procedure InitializeWizard;
var
  OldDir: String;
  HadExisting: Boolean;
begin
  // Migrate the directory chosen by the old NSIS installer, if present.
  // Skip when the wrapper already passed an explicit /DIR (old updater /D=).
  if (Pos('/DIR', Uppercase(GetCmdTail)) = 0) and ({#MyMigrateOldDir} = 1) and
     RegQueryStringValue(HKCU,
       'Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac',
       'InstallLocation', OldDir) and (OldDir <> '') then
    WizardForm.DirEdit.Text := OldDir;

  // An upgrade must land on the choices the user already made. Defaulting to
  // False/True here silently deleted the auto-start Run value and resurrected a
  // desktop shortcut the user had removed.
  // Pass the DirEdit text, never {app}: this runs before {app} is initialized
  // (CMD-031).
  HadExisting := HasExistingInstall(WizardForm.DirEdit.Text);

  AutoStartCheckBox := TNewCheckBox.Create(WizardForm);
  AutoStartCheckBox.Parent := WizardForm.DirEdit.Parent;
  AutoStartCheckBox.Left := WizardForm.DirEdit.Left;
  AutoStartCheckBox.Top := WizardForm.DirEdit.Top + WizardForm.DirEdit.Height + ScaleY(30);
  AutoStartCheckBox.Width := WizardForm.DirEdit.Parent.ClientWidth - AutoStartCheckBox.Left;
  AutoStartCheckBox.Height := ScaleY(18);
  AutoStartCheckBox.Caption := 'Start {#MyAppName} on boot (runs in the tray at login)';
  AutoStartCheckBox.Checked := False;
  if HadExisting then
    AutoStartCheckBox.Checked := RegValueExists(HKCU,
      'Software\Microsoft\Windows\CurrentVersion\Run', '{#MyAppName}');

  DesktopIconCheckBox := TNewCheckBox.Create(WizardForm);
  DesktopIconCheckBox.Parent := WizardForm.DirEdit.Parent;
  DesktopIconCheckBox.Left := AutoStartCheckBox.Left;
  DesktopIconCheckBox.Top := AutoStartCheckBox.Top + ScaleY(24);
  DesktopIconCheckBox.Width := AutoStartCheckBox.Width;
  DesktopIconCheckBox.Height := ScaleY(18);
  DesktopIconCheckBox.Caption := 'Create a desktop shortcut';
  DesktopIconCheckBox.Checked := True;
  if HadExisting then
    DesktopIconCheckBox.Checked :=
      FileExists(ExpandConstant('{autodesktop}\{#MyAppName}.lnk'));
end;

function AutoStartChecked: Boolean;
begin
  // Silent installs do not create the wizard; keep the existing Run value
  // instead of deleting it.
  Result := (AutoStartCheckBox <> nil) and AutoStartCheckBox.Checked;
end;

function DesktopIconChecked: Boolean;
begin
  if WizardSilent then
    // Silent runs are updater handoffs: preserve the user's current choice.
    // In particular, do not recreate a shortcut they intentionally removed.
    Result := FileExists(ExpandConstant('{autodesktop}\{#MyAppName}.lnk'))
  else
    Result := (DesktopIconCheckBox = nil) or DesktopIconCheckBox.Checked;
end;

function IsSilentMode: Boolean;
begin
  Result := WizardSilent;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if (CurStep = ssInstall) and ({#MyRunApp} = 1) then
    StopLunacProcesses;

  if CurStep = ssPostInstall then
  begin
    // Only a real (interactive) install may clear the auto-start value: a silent
    // run is an updater handoff. The guard lives inside the condition below, and
    // AutoStartChecked repeats it for the [Registry] entry.
    if (not WizardSilent) and (AutoStartCheckBox <> nil) and (not AutoStartCheckBox.Checked) then
      RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', '{#MyAppName}');
    // Same for the desktop shortcut: silent runs keep DesktopIconChecked's
    // FileExists(ExpandConstant('{autodesktop}\{#MyAppName}.lnk')) answer.
    if (not WizardSilent) and (DesktopIconCheckBox <> nil) and (not DesktopIconCheckBox.Checked) then
      DeleteFile(ExpandConstant('{autodesktop}\{#MyAppName}.lnk'));

    // One-time migration from the old NSIS uninstall entry. Only for the real
    // Lunac build; test builds use their own AppId and shortcuts.
    if CompareText('{#MyAppName}', 'Lunac') = 0 then
      RegDeleteKeyIncludingSubkeys(HKCU,
        'Software\Microsoft\Windows\CurrentVersion\Uninstall\Lunac');
  end;
end;
