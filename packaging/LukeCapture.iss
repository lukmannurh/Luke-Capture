#ifndef AppVersion
  #define AppVersion "1.0.0-rc1"
#endif
#ifndef SourceDir
  #define SourceDir "..\dist"
#endif
#ifndef OutputDir
  #define OutputDir "..\release-assets"
#endif

#define AppName "Luke Capture"
#define AppPublisher "Lukman Nurhakim"
#define AppExeName "LukeCapture.exe"

[Setup]
AppMutex=Local\LukeCapture.Tray.SingleInstance
AppId={{7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F}
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\LukeCapture
DefaultGroupName=Luke Capture
DisableProgramGroupPage=yes
LicenseFile={#SourceDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=LukeCapture-v{#AppVersion}-windows-x64-setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
PrivilegesRequired=lowest
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
RestartApplications=no
UninstallDisplayIcon={app}\{#AppExeName}
UninstallDisplayName={#AppName} {#AppVersion}

[Languages]
Name: "english"; MessagesFile: "compiler:Default.isl"

[Tasks]
Name: "desktopicon"; Description: "Create a desktop shortcut"; GroupDescription: "Additional shortcuts:"; Flags: unchecked

[Files]
Source: "{#SourceDir}\LukeCapture.exe"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\config.example.toml"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\README.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\ARCHITECTURE.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\BENCHMARK-REPORT.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\TESTING-CHECKLIST.md"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\BUILD-INFO.txt"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\LICENSE"; DestDir: "{app}"; Flags: ignoreversion
Source: "{#SourceDir}\SHA256SUMS.txt"; DestDir: "{app}"; Flags: ignoreversion
; Existing user config.toml is never listed here, so upgrade/reinstall preserves it.

[Icons]
Name: "{userprograms}\Luke Capture\Luke Capture"; Filename: "{app}\{#AppExeName}"
Name: "{userdesktop}\Luke Capture"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch Luke Capture"; Flags: nowait postinstall skipifsilent unchecked

[Messages]
FinishedLabel=Luke Capture terpasang. Buka dari Start Menu atau ikon Luke Capture di system tray (^). Klik kiri ikon tray membuka Control Hub.
