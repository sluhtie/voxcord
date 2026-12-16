; Inno Setup script for the Voxcord Windows installer (per-user, no admin rights needed).
;
;   iscc /DAppVersion=0.1.0 /DSourceDir=<repo> packaging\windows\voxcord.iss
;
; Expects release builds in <repo>\target\release (voxcord-app.exe, voxcord.exe,
; voxcord_win_native.dll). Output: <repo>\dist\Voxcord-Setup-<version>-windows-x64.exe

#ifndef AppVersion
  #define AppVersion "0.0.0"
#endif
#ifndef SourceDir
  #define SourceDir "..\.."
#endif

[Setup]
AppId={{7C4D1F6E-3B2A-4E8F-9C1D-5A6B7C8D9E0F}
AppName=Voxcord
AppVersion={#AppVersion}
AppVerName=Voxcord {#AppVersion} (Beta)
AppPublisher=Voxcord contributors
AppPublisherURL=https://github.com/sluhtie/voxcord
AppSupportURL=https://github.com/sluhtie/voxcord/issues
DefaultDirName={localappdata}\Programs\Voxcord
DefaultGroupName=Voxcord
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
OutputDir={#SourceDir}\dist
OutputBaseFilename=Voxcord-Setup-{#AppVersion}-windows-x64
SetupIconFile={#SourceDir}\assets\app\Voxcord.ico
UninstallDisplayIcon={app}\voxcord-app.exe
UninstallDisplayName=Voxcord
LicenseFile={#SourceDir}\LICENSE
WizardStyle=modern
Compression=lzma2
SolidCompression=yes
CloseApplications=yes

[Tasks]
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\target\release\voxcord-app.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\target\release\voxcord.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\target\release\voxcord_win_native.dll"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\plugins\*"; DestDir: "{app}\plugins"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#SourceDir}\themes\*"; DestDir: "{app}\themes"; Flags: ignoreversion recursesubdirs createallsubdirs
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion

[Icons]
Name: "{autoprograms}\Voxcord"; Filename: "{app}\voxcord-app.exe"
Name: "{autodesktop}\Voxcord"; Filename: "{app}\voxcord-app.exe"; Tasks: desktopicon

[Run]
; After an update: restart the background service (only if Discord was patched).
Filename: "{app}\voxcord-app.exe"; Parameters: "--restart-service"; Flags: runhidden waituntilterminated
Filename: "{app}\voxcord-app.exe"; Parameters: "--window"; Description: "Open Voxcord"; Flags: nowait postinstall skipifsilent
; Self-update started from the Voxcord window (`/OPENAPP=1`): reopen the window afterwards.
Filename: "{app}\voxcord-app.exe"; Parameters: "--window"; Flags: nowait; Check: OpenAppAfterUpdate

[UninstallDelete]
; Web view data of older builds lived next to the app.
Type: filesandordirs; Name: "{app}\voxcord-app.exe.WebView2"

[Code]
// True for a silent self-update that was started from the Voxcord window.
function OpenAppAfterUpdate: Boolean;
begin
  Result := WizardSilent and (ExpandConstant('{param:openapp|0}') = '1');
end;

// Before files are replaced on an update: stop the background service and a running Voxcord
// session (its DLL is loaded by Discord), so no file is locked.
function PrepareToInstall(var NeedsRestart: Boolean): String;
var
  ResultCode: Integer;
begin
  if FileExists(ExpandConstant('{app}\voxcord-app.exe')) then
    Exec(ExpandConstant('{app}\voxcord-app.exe'), '--stop-service', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  if FileExists(ExpandConstant('{app}\voxcord.exe')) then
    Exec(ExpandConstant('{app}\voxcord.exe'), 'stop', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
  Result := '';
end;

// Runs right before uninstall deletes files: removes the background service, stops any running
// Voxcord session, and cleans up certificate trust / private key (skipping OS prompts when silent).
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  ResultCode: Integer;
begin
  if CurUninstallStep = usUninstall then
  begin
    if FileExists(ExpandConstant('{app}\voxcord-app.exe')) then
      Exec(ExpandConstant('{app}\voxcord-app.exe'), '--remove', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    if FileExists(ExpandConstant('{app}\voxcord.exe')) then
    begin
      if UninstallSilent then
        Exec(ExpandConstant('{app}\voxcord.exe'), 'uninstall --silent', '', SW_HIDE, ewWaitUntilTerminated, ResultCode)
      else
        Exec(ExpandConstant('{app}\voxcord.exe'), 'uninstall', '', SW_HIDE, ewWaitUntilTerminated, ResultCode);
    end;
  end;
end;
