; OBS Next installer (Inno Setup 6). Build: iscc /DAppVersion=1.0.0 installer\obs-next.iss
; Expects a release build in target\release and, optionally, FFmpeg in
; dist\ffmpeg\ffmpeg.exe (CI downloads it; see .github/workflows/release.yml).

#ifndef AppVersion
  #define AppVersion "1.0.0"
#endif
#define AppName "OBS Next"
#define AppExe "obs-next.exe"
#define Root ".."

[Setup]
AppId={{6B0E3C1E-2F0B-4E9B-9C4E-0B5E7D1A0B5E}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher=OBS Next
AppPublisherURL=https://github.com/RedDot-3ND7355/OBS-Next
AppSupportURL=https://github.com/RedDot-3ND7355/OBS-Next/issues
AppUpdatesURL=https://github.com/RedDot-3ND7355/OBS-Next/releases
; Per-user by default (no admin prompt, updates install quietly); the user
; can choose "all users" in the first page instead.
PrivilegesRequired=lowest
PrivilegesRequiredOverridesAllowed=dialog
DefaultDirName={autopf}\{#AppName}
DefaultGroupName={#AppName}
DisableProgramGroupPage=yes
LicenseFile={#Root}\LICENSE
OutputDir={#Root}\dist
OutputBaseFilename=OBS-Next-Setup-{#AppVersion}
SetupIconFile={#Root}\assets\icon.ico
UninstallDisplayIcon={app}\{#AppExe}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
; Updates: close a running OBS Next first, reopen it afterwards.
CloseApplications=yes
RestartApplications=yes
MinVersion=10.0

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "{cm:CreateDesktopIcon}"; GroupDescription: "{cm:AdditionalIcons}"; Flags: unchecked

[Files]
Source: "{#Root}\target\release\obs-next.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\target\release\obs-next-plugin-host.exe"; DestDir: "{app}"; Flags: ignoreversion
#ifexist "..\dist\ffmpeg\ffmpeg.exe"
Source: "{#Root}\dist\ffmpeg\ffmpeg.exe"; DestDir: "{app}"; Flags: ignoreversion
#endif
Source: "{#Root}\layouts\*.json"; DestDir: "{app}\layouts"; Flags: ignoreversion skipifsourcedoesntexist
Source: "{#Root}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#Root}\assets\fonts\OFL.txt"; DestDir: "{app}\licenses"; DestName: "ChakraPetch-OFL.txt"; Flags: ignoreversion skipifsourcedoesntexist

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExe}"; Description: "{cm:LaunchProgram,{#AppName}}"; Flags: nowait postinstall skipifsilent

; Settings, scenes and profiles live in %APPDATA%\OBS-Next and are kept on
; uninstall (like OBS Studio), so reinstalling picks them up again.
