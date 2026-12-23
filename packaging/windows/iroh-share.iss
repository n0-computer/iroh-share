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
; Iroh Share 0.1.15 and older ran the daemon through this helper. Upgrades from
; them need this. Remove it a few releases after the switch to n0-daemon.
Type: files; Name: "{app}\iroh-share-background.exe"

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
function RunCli(Parameters: String; var Code: Integer): Boolean;
begin
  Result := Exec(ExpandConstant('{app}\iroh-share.exe'), Parameters, '', SW_HIDE, ewWaitUntilTerminated, Code);
end;

function StopDaemon(): Boolean;
var
  Code: Integer;
  Helper: String;
begin
  Result := True;
  { Iroh Share 0.1.15 and older ran the daemon through this helper. Upgrades from
    them need this branch. Remove it a few releases after the switch to n0-daemon. }
  Helper := ExpandConstant('{app}\iroh-share-background.exe');
  if FileExists(Helper) then
    Result := Exec(Helper, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)
  else if FileExists(ExpandConstant('{app}\iroh-share.exe')) then
    Result := RunCli('service stop --user --if-installed', Code) and (Code = 0);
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
  Result := RunCli('service uninstall --user --yes --if-installed', Code) and (Code = 0);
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
    Ok := RunCli('service install --user --in-place --yes', Code) and (Code = 0);
    if Ok then
      Ok := RunCli('control pair-gui', Code) and (Code = 0);
    if not Ok then
      SuppressibleMsgBox('Iroh Share is installed, but background setup failed. Details are in %LOCALAPPDATA%\iroh-share\iroh-share.log. To retry, run iroh-share.exe service install --user --in-place, then iroh-share.exe control pair-gui.', mbError, MB_OK, IDOK);
  end;
end;
