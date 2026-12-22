;; The parts of the installer that n0-daemon's packaging does not write.

[InstallDelete]
; Iroh Share 0.1.15 and older ran the daemon through this helper. Upgrades from
; them need this. Remove it a few releases after the switch to n0-daemon.
Type: files; Name: "{app}\iroh-share-background.exe"

[Code]
// The helper of 0.1.15 and older stops before Setup replaces the files. Upgrades
// from them need this. Remove it a few releases after the switch to n0-daemon.
function N0DaemonBeforeStop(): String;
var
  Code: Integer;
  Helper: String;
begin
  Result := '';
  Helper := ExpandConstant('{app}\iroh-share-background.exe');
  if FileExists(Helper) then
    if not (Exec(Helper, 'stop', '', SW_HIDE, ewWaitUntilTerminated, Code) and (Code = 0)) then
      Result := 'The background daemon could not be stopped. Close it and retry.';
end;

#define N0DaemonBeforeStop
