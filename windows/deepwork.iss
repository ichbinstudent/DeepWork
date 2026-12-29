; The DeepWork installer for Windows (Inno Setup 6.7). Built by
; .github/scripts/package-windows.ps1, which stages the files and runs:
;   ISCC /DVersion=0.1.0 /DArch=x64 /DSource=<staged files> /DOutput=<dir> windows\deepwork.iss
;
; Unattended use:
;   deepwork-<v>-windows-<arch>-setup.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART [/USER=<SID>] [/LOG=<file>]
;   "C:\Program Files\DeepWork\unins000.exe" /VERYSILENT /SUPPRESSMSGBOXES [/PURGE=1]
; /USER: who may control DeepWork (default: whoever started the installer).
; /PURGE=1: also delete blocks, statistics and settings.

#ifndef Version
  #error Pass /DVersion=x.y.z
#endif
#ifndef Arch
  #error Pass /DArch=x64 or /DArch=arm64
#endif
#ifndef Source
  #error Pass /DSource=<folder with the files to install>
#endif
#ifndef Output
  #define Output "."
#endif

[Setup]
; Never change the AppId: it ties updates and the uninstaller together.
AppId={{6F0E5B2A-6A8B-4D7E-9C59-2E3D1C4B7A10}
AppName=DeepWork
AppVersion={#Version}
AppVerName=DeepWork {#Version}
AppPublisher=DeepWork contributors
AppPublisherURL=https://github.com/ichbinstudent/DeepWork
AppSupportURL=https://github.com/ichbinstudent/DeepWork/issues
AppUpdatesURL=https://github.com/ichbinstudent/DeepWork/releases
VersionInfoVersion={#Version}
VersionInfoDescription=DeepWork setup
DefaultDirName={autopf}\DeepWork
DisableDirPage=auto
DisableProgramGroupPage=yes
PrivilegesRequired=admin
#if Arch == "arm64"
ArchitecturesAllowed=arm64
ArchitecturesInstallIn64BitMode=arm64
#else
; Not x64compatible: an ARM PC gets the native ARM64 installer instead.
ArchitecturesAllowed=x64os
ArchitecturesInstallIn64BitMode=x64os
#endif
; Windows 10 22H2 or later.
MinVersion=10.0.19045
OutputDir={#Output}
OutputBaseFilename=deepwork-{#Version}-windows-{#Arch}-setup
SetupIconFile=deepwork.ico
UninstallDisplayIcon={app}\deepwork.ico
UninstallDisplayName=DeepWork
#ifdef Fast
Compression=zip/1
SolidCompression=no
#else
Compression=lzma2/max
SolidCompression=yes
#endif
; Light or dark, as Windows is set.
WizardStyle=modern dynamic
; Drawn from assets/setup.svg and assets/icon.svg.
WizardImageFile=setup.png
WizardSmallImageFile=setup-small.png
SetupLogging=yes
#ifdef Sign
; Sign the installer and the uninstaller (package-windows.ps1 defines the
; "signtool" command when a certificate is configured).
SignTool=signtool
SignedUninstaller=yes
#endif
ChangesEnvironment=yes
CloseApplications=no
RestartApplications=no

[Files]
Source: "{#Source}\*"; DestDir: "{app}"; Flags: ignoreversion recursesubdirs createallsubdirs

; The extension's ID in the Chrome Web Store: the only place that Chrome and Brave add
; extensions from by themselves. Without one, the installer leaves them alone.
#ifndef StoreExtension
  #define StoreExtension "affbhkbblidmmbokjacjjbeglikdnmmf"
#endif
#if StoreExtension != ""
[Tasks]
Name: browserextension; Description: "Add DeepWork's extension to Chrome and Brave (for DeepWork's own page on blocked sites, and Focus Coach)"
#endif

[Registry]
#if StoreExtension != ""
  #define AddExtension(str Browser) \
    "Root: HKLM64; Subkey: ""Software\Policies\" + Browser + "\ExtensionInstallForcelist""; ValueName: ""7301""; "
; Lists in policies have numbers as names. This one is unlikely to be taken.
{#AddExtension("Google\Chrome")} ValueType: string; ValueData: "{#StoreExtension};https://clients2.google.com/service/update2/crx"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: browserextension
{#AddExtension("BraveSoftware\Brave")} ValueType: string; ValueData: "{#StoreExtension};https://clients2.google.com/service/update2/crx"; Flags: uninsdeletevalue uninsdeletekeyifempty; Tasks: browserextension
{#AddExtension("Google\Chrome")} ValueType: none; Flags: deletevalue; Tasks: not browserextension
{#AddExtension("BraveSoftware\Brave")} ValueType: none; Flags: deletevalue; Tasks: not browserextension
#endif
; Lets the browser extension reach the service. Brave and Vivaldi use Chrome's or Chromium's entry.
Root: HKLM64; Subkey: "Software\Google\Chrome\NativeMessagingHosts\io.github.ichbinstudent.deepwork"; ValueType: string; ValueData: "{app}\native-host-chromium.json"; Flags: uninsdeletekey
Root: HKLM64; Subkey: "Software\Chromium\NativeMessagingHosts\io.github.ichbinstudent.deepwork"; ValueType: string; ValueData: "{app}\native-host-chromium.json"; Flags: uninsdeletekey
Root: HKLM64; Subkey: "Software\Microsoft\Edge\NativeMessagingHosts\io.github.ichbinstudent.deepwork"; ValueType: string; ValueData: "{app}\native-host-chromium.json"; Flags: uninsdeletekey
Root: HKLM64; Subkey: "Software\Mozilla\NativeMessagingHosts\io.github.ichbinstudent.deepwork"; ValueType: string; ValueData: "{app}\native-host-firefox.json"; Flags: uninsdeletekey

[Icons]
Name: "{autoprograms}\DeepWork"; Filename: "{app}\deepwork.exe"; IconFilename: "{app}\deepwork.ico"; Comment: "Block distracting websites and apps"; AppUserModelID: "io.github.ichbinstudent.DeepWork"
; The tray icon at every sign-in.
Name: "{commonstartup}\DeepWork"; Filename: "{app}\deepwork.exe"; Parameters: "--background"; IconFilename: "{app}\deepwork.ico"; AppUserModelID: "io.github.ichbinstudent.DeepWork"

[UninstallDelete]
; What an update set aside and could not delete yet (see SetDaemonAside).
Type: files; Name: "{app}\deepwork-daemon-old.exe"

[Run]
Filename: "{app}\deepwork.exe"; Description: "Open DeepWork"; Flags: nowait postinstall skipifsilent runasoriginaluser

[Code]
var
  { Set once the new version is installed and its service started. }
  Finished: Boolean;
  { Where the installed deepwork-daemon.exe is for now (see SetDaemonAside), or ''. }
  DaemonAside: String;

const
  ServiceName = 'DeepWork';
  EnvKey = 'SYSTEM\CurrentControlSet\Control\Session Manager\Environment';
  UninstallKey = 'Software\Microsoft\Windows\CurrentVersion\Uninstall\{6F0E5B2A-6A8B-4D7E-9C59-2E3D1C4B7A10}_is1';
  { Where the user who started the installer leaves a token (see OriginalUserSid). }
  SetupKey = 'Software\DeepWork Setup';

function Run(const Exe, Params: String): Integer;
var
  Code: Integer;
begin
  if not Exec(Exe, Params, '', SW_HIDE, ewWaitUntilTerminated, Code) then
    Code := -1;
  Log(Format('ran %s %s: exit code %d', [Exe, Params, Code]));
  Result := Code;
end;

function Sys(const Exe, Params: String): Integer;
begin
  Result := Run(ExpandConstant('{sys}\') + Exe, Params);
end;

function ServiceExists: Boolean;
begin
  Result := Sys('sc.exe', 'query ' + ServiceName) = 0;
end;

function ServiceStopped: Boolean;
begin
  Result := Sys('cmd.exe', '/c sc query ' + ServiceName + ' | find "STOPPED"') = 0;
end;

function AppRunning: Boolean;
begin
  Result := Sys('cmd.exe', '/c tasklist /FI "IMAGENAME eq deepwork.exe" /NH | find /I "deepwork.exe"') = 0;
end;

{ Ask the app to quit (QUIT in crates/gui/src/platform/windows/tray.rs), so
  that it turns notifications back on if a block had them off. Versions
  before 0.5 ignore this and are ended by StopDeepWork. }
procedure QuitApp;
var
  Tray: HWND;
  I: Integer;
begin
  Tray := FindWindowByClassName('DeepWorkTray');
  if Tray = 0 then
    Exit;
  PostMessage(Tray, $8003, 0, 0);
  for I := 1 to 10 do begin
    if not AppRunning then
      Break;
    Sleep(200);
  end;
end;

{ Browsers run deepwork-daemon.exe as well, for their extension, and start it
  again as soon as it ends. Windows neither replaces nor deletes a program that
  runs, but it renames one, and then nobody finds it to start it. }
procedure SetDaemonAside;
var
  Daemon: String;
begin
  Daemon := ExpandConstant('{app}\deepwork-daemon.exe');
  DaemonAside := ExpandConstant('{app}\deepwork-daemon-old.exe');
  DeleteFile(DaemonAside);
  if not RenameFile(Daemon, DaemonAside) then begin
    Log('there is no ' + Daemon + ' to set aside, or it cannot be renamed');
    DaemonAside := '';
  end;
end;

{ Undo SetDaemonAside, unless a new version has taken its place. }
procedure PutDaemonBack;
var
  Daemon: String;
begin
  if DaemonAside = '' then
    Exit;
  Daemon := ExpandConstant('{app}\deepwork-daemon.exe');
  if FileExists(Daemon) then
    DeleteFile(DaemonAside)
  else
    RenameFile(DaemonAside, Daemon);
  DaemonAside := '';
end;

{ Stop the service (without it being restarted), the app, what browsers
  started, and versions that ran the service from a scheduled task. }
procedure StopDeepWork;
var
  I: Integer;
begin
  QuitApp;
  if ServiceExists then begin
    Sys('sc.exe', 'failure ' + ServiceName + ' reset= 0 actions= ""');
    Sys('sc.exe', 'stop ' + ServiceName);
    for I := 1 to 60 do begin
      if ServiceStopped then
        Break;
      Sleep(250);
    end;
  end;
  Sys('schtasks.exe', '/End /TN DeepWork');
  Sys('schtasks.exe', '/Delete /TN DeepWork /F');
  SetDaemonAside;
  Sys('taskkill.exe', '/F /IM deepwork-daemon.exe');
  Sys('taskkill.exe', '/F /IM deepwork.exe');
  Sys('taskkill.exe', '/F /IM deepwork-semantic.exe');
  Sleep(500);
end;

{ The installed version, or '' if there is none. }
function InstalledVersion: String;
begin
  if not RegQueryStringValue(HKLM64, UninstallKey, 'DisplayVersion', Result) then
    Result := '';
end;

function InitializeSetup: Boolean;
var
  Old: String;
  OldV, NewV: Int64;
begin
  Result := True;
  Old := InstalledVersion;
  if (Old <> '') and StrToVersion(Old, OldV) and StrToVersion('{#Version}', NewV)
    and (ComparePackedVersion(OldV, NewV) > 0) then begin
    SuppressibleMsgBox('DeepWork ' + Old + ' is installed, which is newer than this version ({#Version}). '
      + 'To go back, uninstall it first.', mbError, MB_OK, IDOK);
    Result := False;
  end;
end;

{ The SID of the user who started the installer (before it asked for
  administrator rights), or the one given with /USER=. That user writes a
  random token into their own part of the registry (HKEY_CURRENT_USER),
  which only they and administrators can change, and the part it turns up
  in names them. (A file in a shared folder could be swapped by another
  user before it is read.) }
function OriginalUserSid: String;
var
  Token, Value: String;
  Users: TArrayOfString;
  Code, I: Integer;
begin
  Result := ExpandConstant('{param:USER|}');
  if Result <> '' then
    Exit;
  { Setup's own temporary folder has a random name nobody else can see. }
  Token := GetSHA256OfString(ExpandConstant('{tmp}') + '|'
    + GetDateTimeString('yyyymmddhhnnsszzz', #0, #0) + '|' + ExpandConstant('{computername}'));
  if ExecAsOriginalUser(ExpandConstant('{sys}\reg.exe'),
      'add "HKCU\' + SetupKey + '" /v Token /d ' + Token + ' /f',
      '', SW_HIDE, ewWaitUntilTerminated, Code)
    and (Code = 0) and RegGetSubkeyNames(HKU, '', Users) then begin
    for I := 0 to GetArrayLength(Users) - 1 do begin
      { Users' own hives, not their "_Classes" parts. }
      if (Pos('S-1-', Users[I]) = 1) and (Pos('_', Users[I]) = 0)
        and RegQueryStringValue(HKU, Users[I] + '\' + SetupKey, 'Token', Value)
        and (Value = Token) then begin
        if Result <> '' then begin
          Log('the setup token turned up for more than one user');
          Result := '';
          Break;
        end;
        Result := Users[I];
      end;
    end;
  end;
  ExecAsOriginalUser(ExpandConstant('{sys}\reg.exe'), 'delete "HKCU\' + SetupKey + '" /f',
    '', SW_HIDE, ewWaitUntilTerminated, Code);
  Log('original user: ' + Result);
end;

procedure AddToPath(const Dir: String);
var
  Path: String;
begin
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    Path := '';
  if Pos(';' + Uppercase(Dir) + ';', ';' + Uppercase(Path) + ';') > 0 then
    Exit;
  if (Path <> '') and (Copy(Path, Length(Path), 1) <> ';') then
    Path := Path + ';';
  RegWriteExpandStringValue(HKLM, EnvKey, 'Path', Path + Dir);
end;

procedure RemoveFromPath(const Dir: String);
var
  Path, Rest, Part, Kept: String;
  P: Integer;
begin
  if not RegQueryStringValue(HKLM, EnvKey, 'Path', Path) then
    Exit;
  Rest := Path + ';';
  Kept := '';
  while Rest <> '' do begin
    P := Pos(';', Rest);
    Part := Copy(Rest, 1, P - 1);
    Rest := Copy(Rest, P + 1, Length(Rest));
    if (Part <> '') and (CompareText(Part, Dir) <> 0) then begin
      if Kept <> '' then
        Kept := Kept + ';';
      Kept := Kept + Part;
    end;
  end;
  if Kept <> Path then
    RegWriteExpandStringValue(HKLM, EnvKey, 'Path', Kept);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  StopDeepWork;
  Result := '';
end;

procedure StartService;
var
  App, Daemon, Sid: String;
  I: Integer;
  Running: Boolean;
begin
  App := ExpandConstant('{app}');
  Daemon := App + '\deepwork-daemon.exe';
  Sid := OriginalUserSid;
  if Sid <> '' then
    Run(Daemon, '--allow-user ' + Sid)
  else
    Log('could not tell who started the installer; only administrators may control DeepWork');
  if ServiceExists then
    Sys('sc.exe', 'config ' + ServiceName + ' binPath= "\"' + Daemon + '\" --service" start= auto')
  else
    Sys('sc.exe', 'create ' + ServiceName + ' binPath= "\"' + Daemon + '\" --service" start= auto DisplayName= DeepWork');
  Sys('sc.exe', 'description ' + ServiceName + ' "Blocks distracting websites on this computer (DeepWork)."');
  { Restart after a crash, or after being killed. }
  Sys('sc.exe', 'failure ' + ServiceName + ' reset= 86400 actions= restart/1000/restart/5000/restart/10000');
  Sys('sc.exe', 'failureflag ' + ServiceName + ' 1');
  Sys('sc.exe', 'start ' + ServiceName);
  Running := False;
  for I := 1 to 40 do begin
    Running := Run(App + '\deepworkctl.exe', 'status') = 0;
    if Running then
      Break;
    Sleep(250);
  end;
  AddToPath(App);
  if not Running then
    SuppressibleMsgBox('DeepWork is installed, but its service did not start, so nothing is blocked yet. '
      + 'Restart the computer. If DeepWork still says that the service is not running, install it again.',
      mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then begin
    PutDaemonBack;
    StartService;
    Finished := True;
  end;
end;

{ If installing failed or was cancelled after the old service was stopped,
  Setup has put the old files back; start the old service again. }
procedure DeinitializeSetup;
begin
  PutDaemonBack;
  if not Finished and ServiceExists then begin
    Log('setup did not finish; starting the previous service again');
    Sys('sc.exe', 'failure ' + ServiceName + ' reset= 86400 actions= restart/1000/restart/5000/restart/10000');
    Sys('sc.exe', 'start ' + ServiceName);
  end;
end;

function InitializeUninstall: Boolean;
var
  Code, I: Integer;
begin
  Code := Run(ExpandConstant('{app}\deepworkctl.exe'), 'locked');
  if (Code <> 0) and (Code <> 1) and ServiceExists then begin
    { The service may have been stopped: start it and ask again. }
    Sys('sc.exe', 'start ' + ServiceName);
    for I := 1 to 10 do begin
      Code := Run(ExpandConstant('{app}\deepworkctl.exe'), 'locked');
      if (Code = 0) or (Code = 1) then
        Break;
      Sleep(1000);
    end;
  end;
  { If the service still doesn't answer, "deepwork-daemon --cleanup" looks at
    the saved blocks (CurUninstallStepChanged): it refuses while a lock is on. }
  Result := Code <> 0;
  if not Result then
    SuppressibleMsgBox('A block is locked, or the computer is frozen. DeepWork can be uninstalled once it has ended.',
      mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  App, Daemon: String;
begin
  App := ExpandConstant('{app}');
  if CurUninstallStep = usUninstall then begin
    StopDeepWork;
    Daemon := DaemonAside;
    if Daemon = '' then
      Daemon := App + '\deepwork-daemon.exe';
    { Take the blocks out of the hosts file and the browsers. }
    if Run(Daemon, '--cleanup') <> 0 then begin
      Log('cleanup failed or was refused; restarting service and aborting uninstall');
      PutDaemonBack;
      if ServiceExists then begin
        Sys('sc.exe', 'failure ' + ServiceName + ' reset= 86400 actions= restart/1000/restart/5000/restart/10000');
        Sys('sc.exe', 'start ' + ServiceName);
      end;
      SuppressibleMsgBox('DeepWork could not remove its blocks (a lock may still be active). Uninstall aborted.',
        mbError, MB_OK, IDOK);
      Abort;
    end;
    DeleteFile(Daemon);
    Sys('sc.exe', 'delete ' + ServiceName);
    { How the service recognises a restart (volatile_boot_id_in in
      crates/daemon/src/platform/windows/session.rs). }
    RegDeleteKeyIncludingSubkeys(HKLM64, 'Software\DeepWork');
    RemoveFromPath(App);
  end;
  if CurUninstallStep = usPostUninstall then begin
    if (ExpandConstant('{param:PURGE|0}') = '1')
      or (not UninstallSilent and (MsgBox('Also delete your blocks, statistics and settings?',
        mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES)) then
      DelTree(ExpandConstant('{commonappdata}\DeepWork'), True, True, True);
  end;
end;
