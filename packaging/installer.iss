; Inno Setup script for netctl-setup.exe.
;
; Program: C:\Program Files\netctl. Settings, encryption key and backups: C:\ProgramData\netctl, which only
; administrators, SYSTEM and the service account can open. Installs and starts the "netctl" service.
;
; Build:            ISCC.exe /DAppVersion=0.0.12 packaging\installer.iss
; Silent install:   netctl-setup.exe /VERYSILENT /SUPPRESSMSGBOXES [/PASSWORD=...] [/TASKS=lan]
;                   (without /PASSWORD a random one is saved in C:\ProgramData\netctl\data\access-token)

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif

[Setup]
AppId={{C1D6B0A7-52F3-4D0E-9E57-7B1C3A9F6E21}
AppName=netctl
AppVersion={#AppVersion}
AppVerName=netctl {#AppVersion}
AppPublisher=meowserkat
DefaultDirName={autopf}\netctl
DisableDirPage=yes
DisableProgramGroupPage=yes
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\target\installer
OutputBaseFilename=netctl-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
UninstallDisplayIcon={app}\netctl.exe
SetupLogging=yes
CloseApplications=no

[Tasks]
Name: lan; Description: "Let other computers on my network open the dashboard"; Flags: unchecked; Check: IsNewInstall

[Files]
Source: "..\target\release\netctl.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\THIRD-PARTY.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\netctl.example.toml"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\netctl dashboard"; Filename: "{app}\netctl dashboard.url"; IconFilename: "{sys}\shell32.dll"; IconIndex: 18
Name: "{autodesktop}\netctl dashboard"; Filename: "{app}\netctl dashboard.url"; IconFilename: "{sys}\shell32.dll"; IconIndex: 18

[Run]
Filename: "{app}\netctl dashboard.url"; Description: "Open the netctl dashboard"; Flags: postinstall shellexec nowait skipifsilent; Check: Installed

[UninstallDelete]
Type: files; Name: "{app}\netctl dashboard.url"

[Code]
var
  PwPage: TInputQueryWizardPage;
  ServiceOk: Boolean;

function DataDir: String;
begin
  Result := ExpandConstant('{commonappdata}\netctl');
end;

function TokenFile: String;
begin
  Result := DataDir + '\data\access-token';
end;

function IsNewInstall: Boolean;
begin
  Result := not FileExists(DataDir + '\netctl.toml');
end;

function Installed: Boolean;
begin
  Result := ServiceOk;
end;

{ Empty when the password is fine. Same rules as check_password in src/setup.rs. }
function PasswordProblem(S: String): String;
var
  I: Integer;
begin
  Result := '';
  if (Length(S) < 10) or (Trim(S) <> S) then
    Result := 'The password must have at least 10 characters and not start or end with a space.'
  else
    for I := 1 to Length(S) do
      if (Ord(S[I]) < 32) or (Ord(S[I]) > 126) then
        Result := 'The password can only contain English letters, digits, spaces and symbols.';
end;

{ Runs netctl.exe hidden, with its output saved to LogFile. }
function RunNetctl(Params, LogFile: String): Integer;
begin
  if not Exec(ExpandConstant('{cmd}'),
      '/C ""' + ExpandConstant('{app}\netctl.exe') + '" ' + Params + ' <NUL >"' + LogFile + '" 2>&1"',
      '', SW_HIDE, ewWaitUntilTerminated, Result) then
    Result := -1;
end;

function InitializeSetup: Boolean;
var
  Pw, Problem: String;
begin
  Result := True;
  Pw := ExpandConstant('{param:PASSWORD|}');
  if WizardSilent and (Pw <> '') then
  begin
    Problem := PasswordProblem(Pw);
    if Problem <> '' then
    begin
      SuppressibleMsgBox(Problem, mbError, MB_OK, IDOK);
      Result := False;
    end;
  end;
end;

procedure InitializeWizard;
begin
  PwPage := CreateInputQueryPage(wpWelcome, 'Choose a password',
    'You will use this password to open the netctl dashboard.',
    'Use at least 10 characters and keep it somewhere safe.');
  PwPage.Add('Password:', True);
  PwPage.Add('Type it again:', True);
  PwPage.Values[0] := ExpandConstant('{param:PASSWORD|}');
  PwPage.Values[1] := PwPage.Values[0];
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  { Updates keep the existing settings and password. }
  Result := (PageID = PwPage.ID) and not IsNewInstall;
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Problem: String;
begin
  Result := True;
  if WizardSilent or (CurPageID <> PwPage.ID) then
    Exit;
  Problem := PasswordProblem(PwPage.Values[0]);
  if (Problem = '') and (PwPage.Values[0] <> PwPage.Values[1]) then
    Problem := 'The two passwords are not the same.';
  if Problem <> '' then
  begin
    MsgBox(Problem, mbError, MB_OK);
    Result := False;
  end;
end;

{ Update: remove the old service so that the program file can be replaced. }
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if FileExists(ExpandConstant('{app}\netctl.exe')) then
    RunNetctl('service uninstall', ExpandConstant('{tmp}\netctl-update.log'));
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Params, LogFile: String;
  Code: Integer;
  Output: AnsiString;
begin
  if CurStep <> ssPostInstall then
    Exit;

  { Lock the folder before anything secret goes into it; netctl adds its service account afterwards. }
  if IsNewInstall then
  begin
    ForceDirectories(DataDir);
    Exec(ExpandConstant('{sys}\icacls.exe'),
      '"' + DataDir + '" /inheritance:r /grant:r *S-1-5-32-544:(OI)(CI)F *S-1-5-18:(OI)(CI)F /Q',
      '', SW_HIDE, ewWaitUntilTerminated, Code);
    ForceDirectories(DataDir + '\data');
    if PwPage.Values[0] <> '' then
      SaveStringToFile(TokenFile, AnsiString(PwPage.Values[0]), False);
  end;

  Params := '-c "' + DataDir + '\netctl.toml" service install';
  if WizardIsTaskSelected('lan') then
    Params := Params + ' --lan';
  LogFile := DataDir + '\install.log';
  Code := RunNetctl(Params, LogFile);
  ServiceOk := Code = 0;
  if not LoadStringFromFile(LogFile, Output) then
    Output := '(no output)';
  Log('netctl service install: exit code ' + IntToStr(Code) + #13#10 + String(Output));
  if not ServiceOk then
    SuppressibleMsgBox('netctl was copied but could not be started:' + #13#10#13#10 + String(Output), mbError, MB_OK, IDOK);
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then
    RunNetctl('service uninstall', ExpandConstant('{tmp}\netctl-uninstall.log'));
  if (CurUninstallStep = usPostUninstall) and DirExists(DataDir) and (not UninstallSilent) then
    if MsgBox('Also delete all netctl settings, saved devices, graphs and configuration backups?' + #13#10#13#10 +
        'Choose No to keep them for a later install.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
      DelTree(DataDir, True, True, True);
end;
