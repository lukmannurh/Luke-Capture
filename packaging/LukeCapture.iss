#ifndef AppVersion
  #define AppVersion "2.0.0-rc8"
#endif
; Versi numerik x.x.x.x untuk VersionInfoVersion (AppVersion boleh
; mengandung suffix -rcN). build-release-assets.ps1 menghitungnya:
; 2.0.0-rc8 -> 2.0.0.8.
#ifndef AppVersionNumeric
  #define AppVersionNumeric "2.0.0.8"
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
; AppId STABIL selamanya: in-place upgrade menimpa instalasi lama dan
; Apps & features tetap satu entri (tanpa duplikat). Jangan ganti GUID.
AppId={{7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F}
; Sama persis dengan mutex single-instance di aplikasi; installer tahu
; aplikasi sedang berjalan dan CloseApplications menutupnya dengan rapi.
AppMutex=Local\LukeCapture.Tray.SingleInstance
AppName={#AppName}
AppVersion={#AppVersion}
AppPublisher={#AppPublisher}
DefaultDirName={localappdata}\Programs\LukeCapture
DefaultGroupName=Luke Capture
; Upgrade in-place: pakai folder, grup Start Menu, dan pilihan task
; (mis. shortcut desktop) dari instalasi sebelumnya.
UsePreviousAppDir=yes
UsePreviousGroup=yes
UsePreviousTasks=yes
; RC7 Tahap 4 (master 3.7): halaman lokasi instalasi SELALU
; tampil pada instalasi baru; pada upgrade UsePreviousAppDir
; mengisi folder lama sebagai pilihan awal (tanpa uninstall
; manual), pengguna tetap bebas mengubahnya.
DisableDirPage=no
DisableProgramGroupPage=yes
LicenseFile={#SourceDir}\LICENSE
OutputDir={#OutputDir}
OutputBaseFilename=LukeCapture-v{#AppVersion}-windows-x64-setup
Compression=lzma2/ultra64
SolidCompression=yes
WizardStyle=modern
; Per-user tanpa UAC: instalasi hanya untuk pengguna saat ini.
PrivilegesRequired=lowest
; PrivilegesRequiredOverridesAllowed sengaja kosong (default): tidak ada
; override commandline/dialog, selalu per-user. Nilai "none" tidak sah
; di Inno Setup 6 (hanya commandline/dialog) dan menggagalkan ISCC.
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
CloseApplications=yes
CloseApplicationsFilter={#AppExeName}
; Updater membuka aplikasi lagi sendiri setelah upgrade senyap;
; installer manual tidak memaksa restart aplikasi.
RestartApplications=no
RestartIfNeededByRun=no
SetupLogging=yes
VersionInfoVersion={#AppVersionNumeric}
VersionInfoProductName={#AppName}
VersionInfoProductVersion={#AppVersionNumeric}
UninstallDisplayIcon={app}\{#AppExeName}
; Tanpa nomor versi: nama entri Apps & features stabil antar-upgrade,
; versi tampil dari DisplayVersion (= AppVersion).
UninstallDisplayName={#AppName}

[Languages]
; RC8 3.3: pilihan bahasa Indonesia/English ada di halaman
; khusus wizard (bahasa antarmuka aplikasi), ditulis ke
; config.toml pada instalasi pertama. Indonesian.isl tidak
; dibundel Inno Setup resmi, jadi tidak dirujuk di sini agar
; ISCC tidak gagal di mesin tanpa berkas itu.
Name: "english"; MessagesFile: "compiler:Default.isl"

; RC6 anti-background: installer TIDAK membuat entri Startup/Run,
; Scheduled Task, atau Windows Service. Opsi "Jalankan saat Windows
; menyala" default OFF dan hanya dibuat aplikasi bila pengguna
; mengaktifkannya sendiri di Pengaturan.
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
; config.toml pengguna dan hasil capture/rekaman TIDAK PERNAH terdaftar
; di sini, jadi upgrade/reinstall tidak menimpa atau menghapusnya.
; Folder hasil pengguna juga tidak disentuh uninstaller.
; WAJIB (master 3.7): TIDAK ada [UninstallDelete] untuk media —
; uninstall hanya mencabut berkas yang dipasang installer, jadi
; screenshot/rekaman di {app} atau {app}\Captures tetap aman.
; Dibuktikan langkah CI "media aman saat uninstall".

[Icons]
Name: "{userprograms}\Luke Capture\Luke Capture"; Filename: "{app}\{#AppExeName}"
Name: "{userdesktop}\Luke Capture"; Filename: "{app}\{#AppExeName}"; Tasks: desktopicon

[Run]
Filename: "{app}\{#AppExeName}"; Description: "Launch Luke Capture"; Flags: nowait postinstall skipifsilent unchecked

; RC7 Tahap 1 (audit RC6 1.1): cabut nilai Run\LukeCapture saat
; uninstall, termasuk bila pengguna pernah mengaktifkan "Jalankan
; saat Windows menyala" sendiri di Pengaturan. ValueType: none =
; installer TIDAK membuat NILAI Run\LukeCapture saat install
; (anti-background: tidak ada entri Startup default); kunci Run
; standar Windows boleh dibuat kosong bila belum ada, agar entri
; uninsdeletevalue pasti tercatat di uninstall log (dontcreatekey
; akan melewatkan entri ini di mesin tanpa kunci Run, terbukti di
; CI runner). Dibuktikan langkah CI "dummy Run -> uninstall".
[Registry]
Root: HKCU; Subkey: "Software\Microsoft\Windows\CurrentVersion\Run"; ValueType: none; ValueName: "LukeCapture"; Flags: uninsdeletevalue noerror

[Messages]
FinishedLabel=Luke Capture terpasang. Buka dari Start Menu atau ikon Luke Capture di system tray (^). Klik kiri ikon tray membuka Control Hub.

; RC7 Tahap 4 (master 3.7): opsi folder media default di wizard.
; Default Pictures\Luke Capture (FOLDERID_Pictures via konstanta
; {userpictures}, mengikuti pengalihan Known Folder/OneDrive);
; alternatif FolderInstalasi\Captures hanya bila writable tanpa
; Admin (diuji tulis nyata saat Next). Pilihan ditulis ke
; config.toml HANYA pada instalasi baru tanpa config.toml —
; upgrade tidak pernah menimpa output_directory pengguna, dan
; halaman ini dilewati pada upgrade.
[Code]
var
  LanguagePage: TInputOptionWizardPage;
  MediaPage: TInputOptionWizardPage;
  { Ditangkap di InitializeSetup SEBELUM installer menulis entri
    uninstall-nya sendiri; memeriksa registry di ssPostInstall
    akan selalu terlihat seperti upgrade. }
  WasUpgradeInstall: Boolean;
  PreviousInstallLocation: String;

function IsUpgradeInstall: Boolean;
begin
  Result := RegQueryStringValue(HKCU,
    'Software\Microsoft\Windows\CurrentVersion\Uninstall\{7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F}_is1',
    'InstallLocation', PreviousInstallLocation);
end;

function InitializeSetup: Boolean;
begin
  WasUpgradeInstall := IsUpgradeInstall;
  Result := True;
end;

procedure InitializeWizard;
begin
  { RC8 3.3: bahasa antarmuka dipilih di installer dan ditulis
    ke config.toml instalasi pertama (language = "id"/"en"). }
  LanguagePage := CreateInputOptionPage(wpWelcome,
    'Bahasa / Language',
    'Pilih bahasa Luke Capture / Choose the Luke Capture language',
    'Pilihan disimpan di config.toml dan dapat diubah kapan pun di Pengaturan. / Saved to config.toml; change it anytime in Settings.',
    True, False);
  LanguagePage.Add('Indonesia');
  LanguagePage.Add('English');
  LanguagePage.SelectedValueIndex := 0;
  MediaPage := CreateInputOptionPage(wpSelectDir,
    'Folder media / Media folder',
    'Di mana hasil screenshot dan rekaman disimpan secara default? / Where are screenshots and recordings saved by default?',
    'Pilihan ini hanya menulis output_directory awal di config.toml dan dapat diubah kapan pun di Pengaturan. / This only writes the initial output_directory in config.toml.',
    True, False);
  MediaPage.Add('Pictures\Luke Capture (default, mengikuti folder Pictures Windows / follows the Windows Pictures folder)');
  MediaPage.Add('Folder instalasi\Captures (hanya bila dapat ditulis tanpa Admin / only if writable without Admin)');
  MediaPage.SelectedValueIndex := 0;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := WasUpgradeInstall and
    (((MediaPage <> nil) and (PageID = MediaPage.ID)) or
     ((LanguagePage <> nil) and (PageID = LanguagePage.ID)));
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  CapturesDir: String;
  ProbeFile: String;
begin
  Result := True;
  if (MediaPage <> nil) and (CurPageID = MediaPage.ID) and (MediaPage.SelectedValueIndex = 1) then
  begin
    CapturesDir := AddBackslash(WizardDirValue) + 'Captures';
    ProbeFile := CapturesDir + '\.luke-capture-write-probe';
    if (not ForceDirectories(CapturesDir)) or
       (not SaveStringToFile(ProbeFile, 'probe', False)) then
    begin
      MsgBox('Folder instalasi tidak dapat ditulis tanpa Admin, jadi Captures di folder instalasi tidak dapat dipakai. Pilih Pictures\Luke Capture atau ubah lokasi instalasi.',
        mbError, MB_OK);
      Result := False;
      Exit;
    end;
    DeleteFile(ProbeFile);
  end;
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigPath: String;
  MediaDir: String;
  EscapedDir: String;
  LanguageCode: String;
  ConfigText: String;
begin
  if CurStep <> ssPostInstall then
    Exit;
  Log('LukeCapture media config: WasUpgrade=' + IntToStr(Ord(WasUpgradeInstall)) +
    ' Previous=' + PreviousInstallLocation + ' App=' + ExpandConstant('{app}'));
  ConfigPath := ExpandConstant('{app}\config.toml');
  { Upgrade folder yang sama / config yang sudah ada: jangan
    pernah ditimpa. Entri uninstall lama di folder LAIN (mis.
    sisa uninstall CI) bukan upgrade folder ini. }
  if FileExists(ConfigPath) then
    Exit;
  if WasUpgradeInstall and
     (CompareText(RemoveBackslashUnlessRoot(PreviousInstallLocation),
        RemoveBackslashUnlessRoot(ExpandConstant('{app}'))) = 0) then
    Exit;
  { Bahasa pilihan installer (silent = Indonesia, default
    aplikasi). Ditulis hanya pada instalasi pertama ini. }
  if (not WizardSilent) and (LanguagePage <> nil) and
     (LanguagePage.SelectedValueIndex = 1) then
    LanguageCode := 'en'
  else
    LanguageCode := 'id';
  ConfigText := 'language = "' + LanguageCode + '"' + #13#10;
  if (not WizardSilent) and (MediaPage <> nil) and (MediaPage.SelectedValueIndex = 1) then
  begin
    MediaDir := ExpandConstant('{app}\Captures');
    ForceDirectories(MediaDir);
    EscapedDir := MediaDir;
    StringChangeEx(EscapedDir, '\', '\\', True);
    ConfigText := ConfigText + 'output_directory = "' + EscapedDir + '"' + #13#10;
  end
  else
    { RC8 3.3: pilihan default TIDAK menulis output_directory
      hardcode USERPROFILE\Pictures. Aplikasi me-resolve
      FOLDERID_Pictures sendiri via SHGetKnownFolderPath,
      mengikuti pengalihan Known Folder/OneDrive. }
    Log('LukeCapture media config: output default diserahkan ke FOLDERID_Pictures aplikasi');
  Log('LukeCapture media config: menulis ' + ConfigPath +
    ' language=' + LanguageCode);
  SaveStringToFile(ConfigPath, ConfigText, False);
end;
