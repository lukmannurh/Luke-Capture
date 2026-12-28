#ifndef AppVersion
  #define AppVersion "2.0.0-rc10"
#endif
; Versi numerik x.x.x.x untuk VersionInfoVersion (AppVersion boleh
; mengandung suffix -rcN). build-release-assets.ps1 menghitungnya:
; 2.0.0-rc10 -> 2.0.0.10.
#ifndef AppVersionNumeric
  #define AppVersionNumeric "2.0.0.10"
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
; RC9 (master 4): urutan wizard rapi bahasa -> selamat datang ->
; lokasi instalasi -> lokasi media -> tugas tambahan -> ringkasan
; (Ready) -> progress -> selesai. Halaman lisensi/grup dimatikan
; agar urutan itu persis; LICENSE tetap dikirim sebagai berkas.
DisableWelcomePage=no
DisableReadyPage=no
DisableFinishedPage=no
; Bahasa wizard dipilih pengguna sejak awal (bukan auto): dialog
; Bahasa Indonesia / English selalu tampil pada instalasi manual.
ShowLanguageDialog=yes
SetupIconFile=..\assets\luke-capture.ico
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
; RC9 (master 4, audit S071/R5): Indonesian.isl DIBUNDEL di repo
; (packaging/Indonesian.isl, terjemahan lengkap wizard) karena
; Inno Setup resmi tidak menyertakannya. Bahasa terpilih menjadi
; bahasa wizard DAN bahasa antarmuka aplikasi: ditulis ke
; config.toml hanya pada instalasi baru (upgrade tidak menimpa).
; Indonesia pertama: instalasi senyap tanpa /LANG memakai
; Indonesia, sama seperti default aplikasi.
Name: "indonesian"; MessagesFile: "Indonesian.isl"
Name: "english"; MessagesFile: "compiler:Default.isl"

[CustomMessages]
indonesian.DesktopIcon=Buat pintasan di Desktop
english.DesktopIcon=Create a desktop shortcut
indonesian.AdditionalShortcuts=Pintasan tambahan:
english.AdditionalShortcuts=Additional shortcuts:
indonesian.LaunchApp=Jalankan Luke Capture sekarang
english.LaunchApp=Launch Luke Capture now
indonesian.NameAndVersion=%1 versi %2
indonesian.AdditionalIcons=Pintasan tambahan:
indonesian.CreateDesktopIcon=Buat pintasan di Desktop
indonesian.CreateQuickLaunchIcon=Buat pintasan di &Quick Launch
indonesian.ProgramOnTheWeb=%1 di Web
indonesian.UninstallProgram=Copot %1
indonesian.LaunchProgram=Jalankan %1
indonesian.AssocFileExtension=Kaitkan %1 dengan ekstensi berkas %2
indonesian.AssocingFileExtension=Mengaitkan %1 dengan ekstensi berkas %2...
indonesian.AutoStartProgramGroupDescription=Mulai:
indonesian.AutoStartProgram=Mulai %1 otomatis
indonesian.AddonHostProgramNotFound=%1 tidak ditemukan di folder yang Anda pilih.%n%nTetap lanjutkan?

; RC6 anti-background: installer TIDAK membuat entri Startup/Run,
; Scheduled Task, atau Windows Service. Opsi "Jalankan saat Windows
; menyala" default OFF dan hanya dibuat aplikasi bila pengguna
; mengaktifkannya sendiri di Pengaturan.
[Tasks]
Name: "desktopicon"; Description: "{cm:DesktopIcon}"; GroupDescription: "{cm:AdditionalShortcuts}"; Flags: unchecked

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
Filename: "{app}\{#AppExeName}"; Description: "{cm:LaunchApp}"; Flags: nowait postinstall skipifsilent unchecked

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
indonesian.FinishedLabel=Luke Capture terpasang. Buka dari Start Menu, atau centang "Jalankan Luke Capture sekarang" di bawah. Hasil screenshot/rekaman tidak dihapus saat pencopotan.
english.FinishedLabel=Luke Capture is installed. Open it from the Start Menu, or tick "Launch Luke Capture now" below. Screenshots and recordings are kept when uninstalling.

; RC9 (master 4): halaman lokasi media setelah lokasi instalasi.
; Default ter-select mengikuti folder instalasi: bila folder
; instalasi dapat ditulis tanpa Admin dan bukan Program Files
; (mis. D:\Luke Capture atau folder per-user), opsi pertama
; <InstallDir>\Captures ter-select; Pictures\Luke Capture
; (FOLDERID_Pictures aplikasi) adalah opsi kedua dan menjadi
; default bila folder instalasi tidak writable / Program Files.
; Pilihan + bahasa wizard ditulis ke config.toml HANYA pada
; instalasi baru tanpa config.toml; upgrade tidak pernah menimpa
; config pengguna dan halaman media dilewati pada upgrade.
; Uninstall tidak menghapus media (tidak ada [UninstallDelete]).
[Code]
var
  MediaPage: TInputOptionWizardPage;
  { Ditangkap di InitializeSetup SEBELUM installer menulis entri
    uninstall-nya sendiri; memeriksa registry di ssPostInstall
    akan selalu terlihat seperti upgrade. }
  WasUpgradeInstall: Boolean;
  PreviousInstallLocation: String;
  { Folder instalasi saat pilihan media terakhir di-auto-select;
    kembali ke halaman media tanpa mengubah folder tidak menimpa
    pilihan manual pengguna. }
  MediaAutoDir: String;
  { RC11: folder Captures di bawah folder instalasi hanya dihapus
    bila instalasi TIDAK selesai. Tanpa flag ini, DeinitializeSetup
    menghapus folder yang baru ditulis ke config.toml pada instalasi
    yang berhasil. }
  MediaFolderKept: Boolean;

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

function PickText(const Indonesian, English: String): String;
begin
  if ActiveLanguage = 'indonesian' then
    Result := Indonesian
  else
    Result := English;
end;

procedure InitializeWizard;
begin
  MediaPage := CreateInputOptionPage(wpSelectDir,
    PickText('Lokasi Penyimpanan Hasil', 'Where Results Are Saved'),
    PickText('Di mana hasil screenshot dan rekaman disimpan?',
      'Where are screenshots and recordings saved?'),
    PickText('Pilihan ini hanya menulis folder hasil awal dan dapat diubah kapan pun di Pengaturan. Mencopot Luke Capture tidak menghapus hasil Anda.',
      'This only sets the initial results folder and can be changed anytime in Settings. Uninstalling Luke Capture never deletes your results.'),
    True, False);
  MediaPage.Add(PickText('Folder instalasi\Captures (disarankan bila folder instalasi dapat ditulis)',
    'Install folder\Captures (recommended when the install folder is writable)'));
  MediaPage.Add(PickText('Pictures\Luke Capture (folder Pictures Windows)',
    'Pictures\Luke Capture (the Windows Pictures folder)'));
  MediaPage.Values[1] := True;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := WasUpgradeInstall and (MediaPage <> nil) and
    (PageID = MediaPage.ID);
end;

function IsProgramFilesPath(const Path: String): Boolean;
var
  Lower: String;
begin
  Lower := Lowercase(Path);
  Result := (Pos('\program files\', Lower) > 0) or
    (Pos('\program files (x86)\', Lower) > 0) or
    (Copy(Lower, Length(Lower) - 13, 14) = '\program files') or
    (Copy(Lower, Length(Lower) - 19, 20) = '\program files (x86)');
end;

{ Uji tulis nyata pada leluhur terdekat yang sudah ada (folder
  instalasi sendiri mungkin belum dibuat pada instalasi baru). }
function InstallDirWritable(const Path: String): Boolean;
var
  Dir: String;
  ProbeFile: String;
begin
  Dir := RemoveBackslashUnlessRoot(Path);
  while (Dir <> '') and (not DirExists(Dir)) do
    Dir := ExtractFileDir(Dir);
  Result := False;
  if Dir = '' then
    Exit;
  ProbeFile := AddBackslash(Dir) + '.luke-capture-write-probe';
  Result := SaveStringToFile(ProbeFile, 'probe', False);
  if Result then
    DeleteFile(ProbeFile);
end;

procedure CurPageChanged(CurPageID: Integer);
begin
  if (MediaPage = nil) or (CurPageID <> MediaPage.ID) then
    Exit;
  { Tampilkan path Captures yang sebenarnya sesuai folder
    instalasi yang baru dipilih pengguna. RC11: pakai
    ItemCaption, BUKAN CheckListBox.Items[0] -- mutasi langsung
    Items merusak sinkronisasi daftar internal halaman opsi dan
    memicu "List index out of bounds (1)" saat halaman tampil
    (terbukti di CI wizard interaktif, opsi kedua hilang). }
  MediaPage.CheckListBox.ItemCaption[0] :=
    AddBackslash(WizardDirValue) + 'Captures' +
    PickText(' (folder instalasi)', ' (install folder)');
  if MediaAutoDir = WizardDirValue then
    Exit;
  MediaAutoDir := WizardDirValue;
  if (not IsProgramFilesPath(WizardDirValue)) and
     InstallDirWritable(WizardDirValue) then
    MediaPage.Values[0] := True
  else
    MediaPage.Values[1] := True;
  Log('LukeCapture media default: dir=' + WizardDirValue +
    ' selected=' + IntToStr(MediaPage.SelectedValueIndex));
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  CapturesDir: String;
  ProbeFile: String;
begin
  Result := True;
  if (MediaPage <> nil) and (CurPageID = MediaPage.ID) and
     (MediaPage.SelectedValueIndex = 0) then
  begin
    CapturesDir := AddBackslash(WizardDirValue) + 'Captures';
    ProbeFile := CapturesDir + '\.luke-capture-write-probe';
    if (not ForceDirectories(CapturesDir)) or
       (not SaveStringToFile(ProbeFile, 'probe', False)) then
    begin
      MsgBox(PickText(
        'Folder instalasi tidak dapat ditulis tanpa Admin, jadi Captures di folder instalasi tidak dapat dipakai. Pilih Pictures\Luke Capture atau ubah lokasi instalasi.',
        'The install folder is not writable without Admin, so Captures inside it cannot be used. Choose Pictures\Luke Capture or change the install location.'),
        mbError, MB_OK);
      Result := False;
      Exit;
    end;
    DeleteFile(ProbeFile);
  end;
end;

{ Ringkasan halaman Ready: memo bawaan + bahasa + folder hasil,
  agar pengguna melihat semua pilihan sebelum memasang. }
function UpdateReadyMemo(Space, NewLine, MemoUserInfoInfo, MemoDirInfo,
  MemoTypeInfo, MemoComponentsInfo, MemoGroupInfo,
  MemoTasksInfo: String): String;
var
  Memo: String;
  MediaText: String;
begin
  Memo := '';
  if MemoDirInfo <> '' then
    Memo := Memo + MemoDirInfo + NewLine + NewLine;
  if not WasUpgradeInstall then
  begin
    if (MediaPage <> nil) and (MediaPage.SelectedValueIndex = 0) then
      MediaText := AddBackslash(WizardDirValue) + 'Captures'
    else
      MediaText := 'Pictures\Luke Capture';
    Memo := Memo + PickText('Folder hasil:', 'Results folder:') + NewLine +
      Space + MediaText + NewLine + NewLine;
    Memo := Memo + PickText('Bahasa:', 'Language:') + NewLine + Space +
      PickText('Bahasa Indonesia', 'English') + NewLine + NewLine;
  end;
  if MemoTasksInfo <> '' then
    Memo := Memo + MemoTasksInfo + NewLine;
  Result := Memo;
end;

{ RC10: wizard dibatalkan -> folder Captures kosong yang
  sempat dibuat halaman media dihapus lagi.
  RC11: jangan hapus bila instalasi selesai (MediaFolderKept). }
procedure DeinitializeSetup;
var
  CapturesDir: String;
begin
  if (not WasUpgradeInstall) and (not MediaFolderKept) then
  begin
    CapturesDir := AddBackslash(WizardDirValue) + 'Captures';
    if DirExists(CapturesDir) then
      RemoveDir(CapturesDir);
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
  { Bahasa wizard terpilih (dialog bahasa awal, atau /LANG= pada
    instalasi senyap; tanpa itu Indonesia) menjadi bahasa
    antarmuka aplikasi. Hanya instalasi pertama ini. }
  if ActiveLanguage = 'english' then
    LanguageCode := 'en'
  else
    LanguageCode := 'id';
  ConfigText := 'language = "' + LanguageCode + '"' + #13#10;
  if (not WizardSilent) and (MediaPage <> nil) and
     (MediaPage.SelectedValueIndex = 0) then
  begin
    MediaDir := ExpandConstant('{app}\Captures');
    ForceDirectories(MediaDir);
    { RC11: folder ini milik pengguna dan sudah dirujuk config.toml.
      Tandai supaya DeinitializeSetup tidak menghapusnya. }
    MediaFolderKept := True;
    EscapedDir := MediaDir;
    StringChangeEx(EscapedDir, '\', '\\', True);
    ConfigText := ConfigText + 'output_directory = "' + EscapedDir + '"' + #13#10;
  end
  else
    { Pilihan Pictures TIDAK menulis output_directory hardcode
      USERPROFILE\Pictures. Aplikasi me-resolve FOLDERID_Pictures
      sendiri via SHGetKnownFolderPath, mengikuti pengalihan
      Known Folder/OneDrive. }
    Log('LukeCapture media config: output default diserahkan ke FOLDERID_Pictures aplikasi');
  Log('LukeCapture media config: menulis ' + ConfigPath +
    ' language=' + LanguageCode);
  SaveStringToFile(ConfigPath, ConfigText, False);
end;
