#ifndef AppVersion
  #error AppVersion is required
#endif

[Setup]
AppId=Moiren
AppName=Moiren
AppVersion={#AppVersion}
AppPublisher=Moiren
DefaultDirName={localappdata}\Programs\Moiren
DefaultGroupName=Moiren
DisableProgramGroupPage=yes
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.22000
SetupIconFile={#AppIcon}
UninstallDisplayIcon={app}\moiren-app.exe
OutputDir={#PackageDir}
OutputBaseFilename=Moiren-{#AppVersion}-windows-x64-setup
Compression=lzma2
SolidCompression=yes
CloseApplications=yes
CloseApplicationsFilter=moiren-app.exe
RestartApplications=no
WizardStyle=modern

[Files]
Source: "{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
; Moiren's own MIT license and the generated dependency notices
; (scripts/generate-third-party-licenses.py). The licenses\ folder is the
; complete set; the top-level LICENSE.txt is the conventional entry point.
Source: "..\..\LICENSE"; DestDir: "{app}"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\..\LICENSE"; DestDir: "{app}\licenses"; DestName: "LICENSE-Moiren.txt"; Flags: ignoreversion
Source: "..\..\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "..\..\crates\moiren-app\assets\fonts\OFL-Inter.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "..\..\crates\moiren-app\assets\icons\LICENSE.tabler.txt"; DestDir: "{app}\licenses"; Flags: ignoreversion
Source: "..\..\vendor\gpui-pre\LICENSE-APACHE"; DestDir: "{app}\licenses"; DestName: "LICENSE.gpui-pre.txt"; Flags: ignoreversion

[Icons]
Name: "{group}\Moiren"; Filename: "{app}\moiren-app.exe"; WorkingDir: "{app}"

[Run]
Filename: "{app}\moiren-app.exe"; WorkingDir: "{app}"; Description: "{cm:LaunchProgram,Moiren}"; Flags: nowait postinstall skipifsilent unchecked
