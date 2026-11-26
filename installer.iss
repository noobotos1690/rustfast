; RustFast Remote Desktop — Inno Setup installer
; Build first:  cargo build --release -p client-gui
; Compile:      "C:\Program Files (x86)\Inno Setup 6\ISCC.exe" installer.iss

#define AppName "RustFast Remote Desktop"
#define AppVersion "0.1.0"
#define AppExe "client-gui.exe"

[Setup]
AppId={{8F3E2A1B-4C5D-4E6F-9A0B-1C2D3E4F5A6B}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher=RustFast
DefaultDirName={autopf}\RustFast
DefaultGroupName=RustFast
OutputDir=installer_output
OutputBaseFilename=RustFast-Setup-{#AppVersion}
Compression=lzma2/ultra64
SolidCompression=yes
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
PrivilegesRequired=admin
WizardStyle=modern

[Files]
Source: "target\release\{#AppExe}"; DestDir: "{app}"; Flags: ignoreversion
; FFmpeg shared DLLs required by the streaming encoder at runtime.
Source: "third_party\ffmpeg\btbn-81\ffmpeg-n8.1-latest-win64-gpl-shared-8.1\bin\*.dll"; DestDir: "{app}"; Flags: ignoreversion

[Icons]
Name: "{group}\{#AppName}"; Filename: "{app}\{#AppExe}"
Name: "{group}\Uninstall {#AppName}"; Filename: "{uninstallexe}"
Name: "{autodesktop}\{#AppName}"; Filename: "{app}\{#AppExe}"; Tasks: desktopicon

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional icons:"

[Run]
Filename: "{app}\{#AppExe}"; Description: "Launch {#AppName}"; Flags: nowait postinstall skipifsilent
