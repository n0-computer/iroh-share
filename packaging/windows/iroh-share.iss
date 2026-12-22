#ifndef AppVersion
  #error AppVersion must be supplied by the release build
#endif
#ifndef BuildDir
  #define BuildDir "..\..\target\x86_64-pc-windows-msvc\release"
#endif

[Setup]
AppId={{A4875C2E-DAE3-4BE1-A517-8B2648D88F86}
AppName=Iroh Share
AppVersion={#AppVersion}
AppPublisher=n0-computer
AppPublisherURL=https://github.com/n0-computer/iroh-share
DefaultDirName={localappdata}\Programs\Iroh Share
DefaultGroupName=Iroh Share
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0
OutputDir=..\..\dist
OutputBaseFilename=iroh-share-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
WizardStyle=modern
SetupIconFile=iroh-share.ico
UninstallDisplayIcon={app}\iroh-share.ico
CloseApplications=yes
RestartApplications=no
SetupLogging=yes
InfoBeforeFile=install-info.txt

[Files]
Source: "{#BuildDir}\iroh-share.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\iroh-share-gui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#BuildDir}\iroh-share-tui.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\..\iroh-share-proto\UI.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "iroh-share.ico"; DestDir: "{app}"; Flags: ignoreversion

[InstallDelete]
; Iroh Share 0.1.15 and older ran the daemon through this helper.
Type: files; Name: "{app}\iroh-share-background.exe"

[Registry]
; The login entry of 0.1.15 and older. The service install writes its own.
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "Iroh Share"; Flags: deletevalue

[Icons]
Name: "{group}\Iroh Share"; Filename: "{app}\iroh-share-gui.exe"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Start background daemon"; Filename: "{app}\iroh-share.exe"; Parameters: "service start --user"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Stop background daemon"; Filename: "{app}\iroh-share.exe"; Parameters: "service stop --user"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Get Iroh Link Gateway"; Filename: "https://github.com/n0-computer/iroh-content-discovery/releases/latest"
Name: "{group}\Uninstall Iroh Share"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\iroh-share-gui.exe"; Description: "Open Iroh Share"; Flags: nowait postinstall skipifsilent
Filename: "https://github.com/n0-computer/iroh-content-discovery/releases/latest"; Description: "Get Iroh Link Gateway to browse blake3.net and pkarr.net links"; Flags: shellexec nowait postinstall skipifsilent

[Code]
const
  { The exit code of `iroh-share service status` when no service is installed. }
  NotInstalled = 4;

function RunCli(Parameters: String; var Code: Integer): Boolean;
begin
  Result := Exec(ExpandConstant('{app}\iroh-share.exe'), Parameters, '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function IsServiceInstalled(): Boolean;
var
  Code: Integer;
begin
  Result := False;
  if FileExists(ExpandConstant('{app}\iroh-share.exe')) then
    Result := RunCli('service status --user', Code) and (Code <> NotInstalled);
end;

function StopDaemon(): Boolean;
var
  Code: Integer;
  Helper: String;
begin
  Result := True;
  { Iroh Share 0.1.15 and older ran the daemon through this helper. }
  Helper := ExpandConstant('{app}\iroh-share-background.exe');
  if FileExists(Helper) then
    Result := Exec(Helper, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)
  else if IsServiceInstalled() then
    Result := RunCli('service stop --user', Code) and (Code = 0);
end;

function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := '';
  if not StopDaemon() then
    Result := 'The background daemon could not be stopped. Close it and retry. Details are in %LOCALAPPDATA%\iroh-share\iroh-share.log.';
end;

function InitializeUninstall(): Boolean;
var
  Code: Integer;
begin
  Result := True;
  if IsServiceInstalled() then
    Result := RunCli('service uninstall --user --yes', Code) and (Code = 0);
  if not Result then
    SuppressibleMsgBox('The daemon could not be stopped. Close it and retry uninstalling. Your data has not been removed.', mbError, MB_OK, IDOK);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  Code: Integer;
  Ok: Boolean;
begin
  if CurStep = ssPostInstall then
  begin
    Ok := RunCli('service install --user --inplace --yes', Code) and (Code = 0);
    if Ok then
      Ok := RunCli('control pair-gui', Code) and (Code = 0);
    if not Ok then
      SuppressibleMsgBox('Iroh Share is installed, but background setup failed. Details are in %LOCALAPPDATA%\iroh-share\iroh-share.log. To retry, run iroh-share.exe service install --user --inplace, then iroh-share.exe control pair-gui.', mbError, MB_OK, IDOK);
  end;
end;
