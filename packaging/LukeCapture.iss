#ifndef AppVersion
  #define AppVersion "2.0.0-rc15"
#endif
; Versi numerik x.x.x.x untuk VersionInfoVersion (AppVersion boleh
; mengandung suffix -rcN). build-release-assets.ps1 menghitungnya:
; 2.0.0-rc10 -> 2.0.0.10.
#ifndef AppVersionNumeric
  #define AppVersionNumeric "2.0.0.15"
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
AppMutex=Local\LukeCapture.Tray.SingleInstance,Local\LukeCapture.Hub.SingleInstance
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
; saat Windows menyala" sendiri di Pengaturan. Installer TIDAK
; membuat nilai itu saat install (anti-background).
; RC12 B09-N13: pencabutan dilakukan di [Code], bukan lewat
; uninsdeletevalue, supaya nilai milik produk lain yang menunjuk
; exe yang masih ada tidak ikut terhapus. Lihat
; CurUninstallStepChanged di bawah.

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
  { RC12 B09-N8: folder yang BENAR-BENAR dibuat wizard. Hanya
    folder ini yang boleh dihapus saat wizard dibatalkan. Dulu
    dihitung ulang dari WizardDirValue, yang kosong bila halaman
    folder belum pernah tampil, sehingga hasilnya '\Captures'
    di akar drive. }
  CreatedMediaDir: String;
  { RC12 B09-N8: ssDone menandai instalasi selesai. Sesudah itu
    DeinitializeSetup tidak menghapus apa pun. }
  SetupCompleted: Boolean;

const
  RunKey = 'Software\Microsoft\Windows\CurrentVersion\Run';

function IsUpgradeInstall: Boolean;
begin
  Result := RegQueryStringValue(HKCU,
    'Software\Microsoft\Windows\CurrentVersion\Uninstall\{7F3D2E4A-9B61-4C2D-8E5A-1A2B3C4D5E6F}_is1',
    'InstallLocation', PreviousInstallLocation);
end;

function PickText(const Indonesian, English: String): String;
begin
  if ActiveLanguage = 'indonesian' then
    Result := Indonesian
  else
    Result := English;
end;

function InitializeSetup: Boolean;
var
  MsiInstalled: Cardinal;
begin
  WasUpgradeInstall := IsUpgradeInstall;
  Result := True;
  { AppMutex now lists both the tray and Hub mutexes, and
    CloseApplications closes the running app. The old manual Hub
    check aborted before CloseApplications could run, which broke
    silent updates while the Hub was open. }
  { One uninstall entry only: refuse to install over an MSI
    installation. The MSI package records Software\LukeCapture;
    the user uninstalls that first, keeping config and media. }
  if (not WasUpgradeInstall) and
     RegQueryDWordValue(HKCU, 'Software\LukeCapture', 'installed', MsiInstalled) and
     (MsiInstalled = 1) then
  begin
    MsgBox(PickText(
      'Luke Capture terpasang lewat MSI. Copot instalasi MSI dulu, lalu jalankan pemasangan ini. Konfigurasi dan hasil Anda tidak dihapus.',
      'Luke Capture is installed through MSI. Uninstall the MSI installation first, then run this installer. Your configuration and results are kept.'),
      mbError, MB_OK);
    Result := False;
  end;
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

{ Probe with a name that does not exist yet: an existing file with
  a predictable probe name is never truncated or deleted. }
function WriteProbe(const Dir: String): Boolean;
var
  ProbeFile: String;
  I: Integer;
begin
  Result := False;
  for I := 0 to 99 do
  begin
    ProbeFile := AddBackslash(Dir) + '.luke-capture-write-probe-' + IntToStr(I);
    if not FileExists(ProbeFile) then
    begin
      Result := SaveStringToFile(ProbeFile, 'probe', False);
      if Result then
        DeleteFile(ProbeFile);
      Exit;
    end;
  end;
end;

{ Uji tulis nyata pada leluhur terdekat yang sudah ada (folder
  instalasi sendiri mungkin belum dibuat pada instalasi baru). }
function InstallDirWritable(const Path: String): Boolean;
var
  Dir: String;
begin
  Dir := RemoveBackslashUnlessRoot(Path);
  while (Dir <> '') and (not DirExists(Dir)) do
    Dir := ExtractFileDir(Dir);
  Result := False;
  if Dir = '' then
    Exit;
  Result := WriteProbe(Dir);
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
begin
  Result := True;
  if (MediaPage <> nil) and (CurPageID = MediaPage.ID) and
     (MediaPage.SelectedValueIndex = 0) then
  begin
    CapturesDir := AddBackslash(WizardDirValue) + 'Captures';
    if (not ForceDirectories(CapturesDir)) or
       (not WriteProbe(CapturesDir)) then
    begin
      MsgBox(PickText(
        'Folder instalasi tidak dapat ditulis tanpa Admin, jadi Captures di folder instalasi tidak dapat dipakai. Pilih Pictures\Luke Capture atau ubah lokasi instalasi.',
        'The install folder is not writable without Admin, so Captures inside it cannot be used. Choose Pictures\Luke Capture or change the install location.'),
        mbError, MB_OK);
      Result := False;
      Exit;
    end;
    CreatedMediaDir := CapturesDir;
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

{ RC12 B09-N13: ambil path exe dari nilai Run. Nilai boleh dikutip
  ("C:\Apps\LukeCapture.exe" --tray) atau tidak. }
function RunValueTarget(const Value: String): String;
var
  Tail: String;
  Lower: String;
  EndQuote: Integer;
  SearchFrom: Integer;
  ExePos: Integer;
begin
  Result := '';
  if Length(Value) = 0 then
    Exit;
  if Value[1] = '"' then
  begin
    Tail := Copy(Value, 2, Length(Value) - 1);
    EndQuote := Pos('"', Tail);
    if EndQuote > 0 then
      Result := Copy(Tail, 1, EndQuote - 1);
    Exit;
  end;
  { Unquoted with spaces: the target ends at its .exe, not at the
    first space. Truncating at the first space made another
    program's value look like a missing file and deleted it. }
  Lower := Lowercase(Value);
  SearchFrom := 1;
  while SearchFrom <= Length(Lower) do
  begin
    ExePos := Pos('.exe', Copy(Lower, SearchFrom, Length(Lower) - SearchFrom + 1));
    if ExePos = 0 then
      Break;
    ExePos := SearchFrom + ExePos - 1;
    if (ExePos + 4 > Length(Value)) or (Value[ExePos + 4] = ' ') then
    begin
      Result := Copy(Value, 1, ExePos + 3);
      Exit;
    end;
    SearchFrom := ExePos + 4;
  end;
  Result := Value;
end;

{ Remove Run\LukeCapture only when it belongs to this install:
  it points at this exe, or at a LukeCapture.exe that no longer
  exists. Another program's value is kept, existing or not. }
procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
var
  RunValue: String;
  Target: String;
begin
  if CurUninstallStep <> usPostUninstall then
    Exit;
  if not RegQueryStringValue(HKCU, RunKey, 'LukeCapture', RunValue) then
    Exit;
  Target := RunValueTarget(RunValue);
  if (CompareText(Target, ExpandConstant('{app}\{#AppExeName}')) = 0) or
     ((CompareText(ExtractFileName(Target), '{#AppExeName}') = 0) and
      (not FileExists(Target))) then
  begin
    if RegDeleteValue(HKCU, RunKey, 'LukeCapture') then
      Log('Run\LukeCapture dicabut: ' + RunValue)
    else
      Log('Run\LukeCapture gagal dicabut: ' + RunValue);
  end
  else
    Log('Run\LukeCapture dibiarkan, menunjuk exe lain: ' + Target);
end;

{ RC10: wizard dibatalkan -> folder Captures kosong yang
  sempat dibuat halaman media dihapus lagi.
  RC11: jangan hapus bila instalasi selesai (MediaFolderKept).
  RC12 B09-N8: hanya folder yang dicatat CreatedMediaDir. }
procedure DeinitializeSetup;
begin
  { Hanya folder yang dibuat wizard ini, hanya bila instalasi tidak
    selesai, dan hanya bila folder itu kosong. RemoveDir tidak
    menghapus folder berisi, jadi rekaman pengguna aman. }
  if SetupCompleted then
    Exit;
  if WasUpgradeInstall then
    Exit;
  if MediaFolderKept then
    Exit;
  if CreatedMediaDir = '' then
    Exit;
  if DirExists(CreatedMediaDir) then
    RemoveDir(CreatedMediaDir);
end;

procedure CurStepChanged(CurStep: TSetupStep);
var
  ConfigPath: String;
  MediaDir: String;
  EscapedDir: String;
  LanguageCode: String;
  ConfigText: String;
begin
  if CurStep = ssDone then
  begin
    SetupCompleted := True;
    Exit;
  end;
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
    CreatedMediaDir := MediaDir;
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
  if not SaveStringToFile(ConfigPath, ConfigText, False) then
  begin
    Log('LukeCapture media config: GAGAL menulis ' + ConfigPath);
    MsgBox(PickText(
      'Konfigurasi awal tidak dapat ditulis ke folder instalasi. Luke Capture tetap terpasang dan akan memakai pengaturan bawaan; periksa izin folder instalasi.',
      'The initial configuration could not be written to the install folder. Luke Capture is installed and will use default settings; check the install folder permissions.'),
      mbError, MB_OK);
  end;
end;
