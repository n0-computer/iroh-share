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

[Icons]
Name: "{group}\Iroh Share"; Filename: "{app}\iroh-share-gui.exe"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Start background daemon"; Filename: "{app}\iroh-share.exe"; Parameters: "service start --user"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Stop background daemon"; Filename: "{app}\iroh-share.exe"; Parameters: "service stop --user"; WorkingDir: "{app}"; IconFilename: "{app}\iroh-share.ico"
Name: "{group}\Get Iroh Link Gateway"; Filename: "https://github.com/n0-computer/iroh-content-discovery/releases/latest"
Name: "{group}\Uninstall Iroh Share"; Filename: "{uninstallexe}"

[Run]
Filename: "{app}\iroh-share-gui.exe"; Description: "Open Iroh Share"; Flags: nowait postinstall skipifsilent
Filename: "https://github.com/n0-computer/iroh-content-discovery/releases/latest"; Description: "Get Iroh Link Gateway to browse blake3.net and pkarr.net links"; Flags: shellexec nowait postinstall skipifsilent

; The service's lifecycle comes from n0-daemon: build.ps1 writes the include
; with `iroh-share service package-files`. Its own events would run the stop
; command with the binary of 0.1.15, which does not have it, so these events
; stop that version's helper first.
; TODO: drop these events once n0-daemon's include stops a pre-n0-daemon version itself.
#define N0DaemonOwnEvents
#include "generated\n0-daemon.iss"

[Code]
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  Code: Integer;
  Helper: String;
begin
  Helper := ExpandConstant('{app}\iroh-share-background.exe');
  if FileExists(Helper) then
  begin
    Result := '';
    if not (Exec(Helper, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)) then
      Result := 'The background daemon could not be stopped. Close it and retry.';
  end
  else
    Result := N0DaemonPrepareToInstall();
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
    if not N0DaemonInstall() then
      Log('The service did not start.');
end;

function InitializeUninstall(): Boolean;
begin
  Result := N0DaemonUninstall();
end;
