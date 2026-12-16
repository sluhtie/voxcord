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
Name: "desktopicon"; Description: "Create a &desktop shortcut"; GroupDescription: "Shortcuts:"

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
Filename: "{app}\voxcord-app.exe"; Description: "Open Voxcord"; Flags: nowait postinstall skipifsilent

[UninstallRun]
; Stops a running session and removes Voxcord's certificate trust (Windows asks to confirm).
Filename: "{app}\voxcord.exe"; Parameters: "uninstall"; Flags: runhidden waituntilterminated; RunOnceId: "VoxcordUninstall"
