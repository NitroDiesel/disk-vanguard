; Disk Vanguard Windows installer (Inno Setup 6).
; Build: iscc /DAppVersion=0.6.0 /DBinDir=..\target\release installer\diskvanguard.iss
; The release workflow (.github/workflows/release.yml) does this for every v* tag.

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef BinDir
  #define BinDir "..\target\release"
#endif
#define MonitorTask "Disk Vanguard Monitor"

[Setup]
AppId={{6F1B8C52-3D7A-4E1B-9A5C-2D8E4F7A1B90}
AppName=Disk Vanguard
AppVersion={#AppVersion}
AppVerName=Disk Vanguard {#AppVersion}
AppPublisher=Disk Vanguard contributors
AppPublisherURL=https://github.com/NitroDiesel/disk-vanguard
DefaultDirName={autopf}\Disk Vanguard
DefaultGroupName=Disk Vanguard
DisableProgramGroupPage=yes
; Raw drive access and the background monitor need Administrator rights, so the app is installed for all users.
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
ChangesEnvironment=yes
LicenseFile=..\LICENSE
OutputDir=..\target\installer
OutputBaseFilename=DiskVanguard-{#AppVersion}-setup-x64
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
SetupIconFile=..\assets\icons\diskvanguard.ico
WizardSmallImageFile=..\assets\installer\wizard-small-55.bmp,..\assets\installer\wizard-small-64.bmp,..\assets\installer\wizard-small-83.bmp,..\assets\installer\wizard-small-110.bmp
UninstallDisplayIcon={app}\diskvanguard.exe
UninstallDisplayName=Disk Vanguard {#AppVersion}
VersionInfoVersion={#AppVersion}
VersionInfoProductName=Disk Vanguard

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; Flags: unchecked
Name: "addtopath"; Description: "Add the dvg command line tool to PATH"; Flags: unchecked
; Sleeping disks are a setting of the monitor itself, changed in the app (Alerts page) or with "dvg service install
; --sleeping-disks". It is not asked here, because an upgrade would then overwrite what the user chose there.
Name: "monitor"; Description: "Check drive health in the background every 10 minutes, leaving sleeping hard disks asleep (starts with Windows)"; Flags: unchecked
; The tray shows what the monitor records, so choosing it sets up the monitor as well (see [Run]).
Name: "tray"; Description: "Show drive status in the notification area (starts with Windows)"; Flags: unchecked

[Files]
Source: "{#BinDir}\diskvanguard.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\dvg.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BinDir}\diskvanguard-tray.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
; Installed as .txt so Windows opens it with a double-click.
Source: "..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\THIRD_PARTY.md"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
; The app asks for Administrator rights itself every time it starts.
Name: "{group}\Disk Vanguard"; Filename: "{app}\diskvanguard.exe"
Name: "{autodesktop}\Disk Vanguard"; Filename: "{app}\diskvanguard.exe"; Tasks: desktopicon

[Registry]
Root: HKLM; Subkey: "SYSTEM\CurrentControlSet\Control\Session Manager\Environment"; ValueType: expandsz; ValueName: "Path"; ValueData: "{olddata};{app}"; Tasks: addtopath; Check: NotOnPath(ExpandConstant('{app}'))
; Starts the tray for every user at sign-in. A user can turn it off for themselves from the tray menu.
Root: HKLM; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: string; ValueName: "Disk Vanguard Tray"; ValueData: """{app}\diskvanguard-tray.exe"" --autostart"; Flags: uninsdeletevalue; Tasks: tray

[Run]
Filename: "{app}\dvg.exe"; Parameters: "service install"; StatusMsg: "Setting up the background monitor..."; Flags: runhidden; Tasks: monitor or tray
; Start the tray now, as the signed-in user rather than elevated like the installer.
Filename: "{app}\diskvanguard-tray.exe"; Flags: nowait runasoriginaluser; Tasks: tray
; The installer already runs elevated, so the app started here has S.M.A.R.T. access.
Filename: "{app}\diskvanguard.exe"; Description: "Start Disk Vanguard"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Close running trays (every session) so the program file can be removed. Harmless when none runs.
Filename: "{sys}\taskkill.exe"; Parameters: "/F /IM diskvanguard-tray.exe"; Flags: runhidden; RunOnceId: "StopTray"
; Stop and remove the background monitor if it was set up, so its files can be removed. Harmless when it was not.
Filename: "{sys}\schtasks.exe"; Parameters: "/End /TN ""{#MonitorTask}"""; Flags: runhidden; RunOnceId: "EndMonitor"
Filename: "{sys}\schtasks.exe"; Parameters: "/Delete /TN ""{#MonitorTask}"" /F"; Flags: runhidden; RunOnceId: "DeleteMonitor"

[Code]
const
  EnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';

var
  MonitorStopped, TrayStopped: Boolean;

function RunHidden(FileName, Params: string): Integer;
begin
  if not Exec(ExpandConstant('{sys}\') + FileName, Params, '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := -1;
end;

{ Waits until nothing runs the program any more, so it can be replaced. A running program cannot be opened for writing. }
procedure WaitUntilUnused(FileName: string);
var
  Attempt: Integer;
  Stream: TFileStream;
begin
  for Attempt := 1 to 50 do begin
    if not FileExists(FileName) then
      exit;
    try
      Stream := TFileStream.Create(FileName, fmOpenReadWrite or fmShareExclusive);
      Stream.Free;
      exit;
    except
      Sleep(200);
    end;
  end;
end;

{ An upgrade over a running monitor or tray would fail on the locked program files, or go on running the old version.
  Neither has a window Windows could ask to close. Stop them here and start them again afterwards; the scheduled task
  itself, with the interval and options the user chose, is not changed. This runs again when the user goes back and
  presses Install once more. Nothing is left to stop then, so the flags are only ever set here. }
function PrepareToInstall(var NeedsRestart: Boolean): string;
begin
  Result := '';
  if RunHidden('schtasks.exe', '/Query /TN "{#MonitorTask}"') = 0 then begin
    if RunHidden('schtasks.exe', '/End /TN "{#MonitorTask}"') = 0 then
      MonitorStopped := True;
    WaitUntilUnused(ExpandConstant('{app}\dvg.exe'));
  end;
  { taskkill returns 0 only when it ended a running tray. }
  if RunHidden('taskkill.exe', '/F /IM diskvanguard-tray.exe') = 0 then begin
    TrayStopped := True;
    WaitUntilUnused(ExpandConstant('{app}\diskvanguard-tray.exe'));
  end;
end;

procedure StartAgain;
var
  Code: Integer;
begin
  { Does nothing when "service install" has already started the monitor: the task allows one instance. }
  if MonitorStopped then
    RunHidden('schtasks.exe', '/Run /TN "{#MonitorTask}"');
  MonitorStopped := False;
  if TrayStopped then
    ExecAsOriginalUser(ExpandConstant('{app}\diskvanguard-tray.exe'), '', '', SW_SHOWNORMAL, ewNoWait, Code);
  TrayStopped := False;
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep <> ssPostInstall then
    exit;
  { With the tray task selected, [Run] has started it. }
  if WizardIsTaskSelected('tray') then
    TrayStopped := False;
  StartAgain;
end;

{ Also runs when the user cancels after the programs were stopped. }
procedure DeinitializeSetup;
begin
  if MonitorStopped or TrayStopped then
    StartAgain;
end;

function NotOnPath(Dir: string): Boolean;
var
  Path: string;
begin
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    Result := True
  else
    Result := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') = 0;
end;

{ Removes the install folder from the system PATH again (only the entry this installer added). History and settings
  in ProgramData are kept, so a reinstall picks them up. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  Path, Dir: string;
  P: Integer;
begin
  { The tray's own "Start at login" value for the user who uninstalls; the all-users value goes with [Registry]. }
  if CurUninstallStep = usUninstall then
    RegDeleteValue(HKCU, 'Software\Microsoft\Windows\CurrentVersion\Run', 'Disk Vanguard Tray');
  if CurUninstallStep <> usPostUninstall then
    exit;
  RegDeleteValue(HKLM64, 'SOFTWARE\DiskVanguard\Monitor', 'Webhook');
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    exit;
  Dir := ExpandConstant('{app}');
  P := Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';');
  if P = 0 then
    exit;
  { P points at the ';' before the entry in ';' + Path + ';', which is where the entry itself starts in Path. Remove it
  with the ';' after it; a trailing ';' left by removing the last entry is trimmed below. }
  Delete(Path, P, Length(Dir) + 1);
  if (Length(Path) > 0) and (Path[Length(Path)] = ';') then
    Delete(Path, Length(Path), 1);
  RegWriteExpandStringValue(HKLM, EnvKey, 'Path', Path);
end;
