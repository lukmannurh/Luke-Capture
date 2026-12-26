; *** Luke Capture - terjemahan Bahasa Indonesia untuk Inno Setup 6 ***
; Berkas ini dibundel di repo (packaging/Indonesian.isl) karena
; Inno Setup resmi tidak menyertakan bahasa Indonesia. Dirujuk dari
; LukeCapture.iss lewat [Languages] agar wizard tampil penuh dalam
; Bahasa Indonesia bila pengguna memilihnya di dialog bahasa awal
; (ShowLanguageDialog=yes). Terjemahan ditulis untuk Luke Capture;
; kunci pesan mengikuti Default.isl Inno Setup 6.

[LangOptions]
LanguageName=Bahasa Indonesia
LanguageID=$0421
LanguageCodePage=1252
DialogFontName=Segoe UI
DialogFontSize=9
WelcomeFontName=Segoe UI
WelcomeFontSize=12
TitleFontName=Segoe UI
TitleFontSize=29
CopyrightFontName=Segoe UI
CopyrightFontSize=8
RightToLeft=no

[Messages]

; *** Judul aplikasi
SetupAppTitle=Penyiapan
SetupWindowTitle=Penyiapan - %1
UninstallAppTitle=Pencopotan
UninstallAppFullTitle=Pencopotan %1

; *** Umum
InformationTitle=Informasi
ConfirmTitle=Konfirmasi
ErrorTitle=Galat

; *** Pesan pemuat penyiapan
SetupLdrStartupMessage=Penyiapan ini akan memasang %1. Lanjutkan?
LdrCannotCreateTemp=Penyiapan tidak dapat membuat berkas sementara. Penyiapan dibatalkan.
LdrCannotExecTemp=Penyiapan tidak dapat menjalankan berkas di folder sementara. Penyiapan dibatalkan.

; *** Pesan bantuan
HelpTextNote=
HelpText=Penggunaan:%n%n/setup [pilihan]%n%nPilihan:%n  /SILENT, /VERYSILENT  Pasang tanpa wizard%n  /DIR="folder"  Folder tujuan pemasangan%n  /LANG=indonesian|english  Bahasa wizard
MenuHelpText=
EditHelpText=

; *** Tombol dan teks wizard umum
BackButton=< &Kembali
NextButton=&Lanjut >
InstallButton=&Pasang
OKButton=OK
CancelButton=Batal
YesButton=&Ya
NoButton=&Tidak
FinishButton=&Selesai
BrowseButton=&Telusuri...
WizardBrowse=Telusuri Folder
BrowseDialogTitle=Telusuri Folder
BrowseDialogLabel=Pilih folder pada daftar di bawah, lalu klik OK.
NewFolderName=Folder Baru
ClickNext=Klik Lanjut untuk melanjutkan, atau Batal untuk keluar dari Penyiapan.
BeveledLabel=

; *** Dialog pilihan bahasa
SelectLanguageTitle=Pilih Bahasa Penyiapan
SelectLanguageLabel=Pilih bahasa yang dipakai selama pemasangan:

; *** Halaman Selamat Datang
WelcomeLabel1=Selamat datang di Wizard Penyiapan [name]
WelcomeLabel2=Wizard ini akan memasang [name/ver] di komputer Anda.%n%nDisarankan menutup aplikasi lain sebelum melanjutkan.

; *** Halaman Kata Sandi
WizardPassword=Kata Sandi
PasswordLabel1=Pemasangan ini dilindungi kata sandi.
PasswordLabel3=Masukkan kata sandi, lalu klik Lanjut untuk melanjutkan. Kata sandi peka huruf besar/kecil.
PasswordEditLabel=&Kata sandi:
IncorrectPassword=Kata sandi yang Anda masukkan salah. Coba lagi.

; *** Halaman Perjanjian Lisensi
WizardLicense=Perjanjian Lisensi
LicenseLabel=Baca informasi penting berikut sebelum melanjutkan.
LicenseLabel3=Baca Perjanjian Lisensi berikut. Anda harus menyetujui isinya sebelum melanjutkan pemasangan.
LicenseAccepted=Saya &menyetujui perjanjian ini
LicenseNotAccepted=Saya &tidak menyetujui perjanjian ini

; *** Halaman Informasi
WizardInfoBefore=Informasi
InfoBeforeLabel=Baca informasi penting berikut sebelum melanjutkan.
InfoBeforeClickLabel=Bila Anda siap melanjutkan Penyiapan, klik Lanjut.
WizardInfoAfter=Informasi
InfoAfterLabel=Baca informasi penting berikut sebelum melanjutkan.
InfoAfterClickLabel=Bila Anda siap keluar dari Penyiapan, klik Selesai.

; *** Halaman Informasi Pengguna
WizardUserInfo=Informasi Pengguna
UserInfoDesc=Masukkan informasi Anda.
UserInfoName=&Nama pengguna:
UserInfoOrg=&Organisasi:
UserInfoSerial=&Nomor seri:
UserInfoNameRequired=Anda harus memasukkan nama.

; *** Halaman Lokasi Instalasi
WizardSelectDir=Pilih Lokasi Instalasi
SelectDirDesc=Di mana [name] akan dipasang?
SelectDirLabel3=Penyiapan akan memasang [name] ke folder berikut.
SelectDirBrowseLabel=Untuk melanjutkan, klik Lanjut. Bila ingin memilih folder lain, klik Telusuri.
DiskSpaceGBLabel=Diperlukan ruang disk kosong minimal [gb] GB.
DiskSpaceMBLabel=Diperlukan ruang disk kosong minimal [mb] MB.
CannotInstallToNetworkDrive=Penyiapan tidak dapat memasang ke drive jaringan.
CannotInstallToUNCPath=Penyiapan tidak dapat memasang ke path UNC.
InvalidPath=Anda harus memasukkan path lengkap dengan huruf drive; contoh:%n%nC:\APP%n%natau path UNC dalam bentuk:%n%n\\server\share
InvalidDrive=Drive atau share UNC yang Anda pilih tidak ada atau tidak dapat diakses. Pilih yang lain.
DiskSpaceWarningTitle=Ruang Disk Tidak Cukup
DiskSpaceWarning=Penyiapan memerlukan ruang kosong minimal %1 KB, tetapi drive yang dipilih hanya menyediakan %2 KB.%n%nTetap lanjutkan?
DirNameTooLong=Nama folder atau path terlalu panjang.
InvalidDirName=Nama folder tidak sah.
BadDirName32=Nama folder tidak boleh memuat karakter berikut:%n%n%1
DirExistsTitle=Folder Sudah Ada
DirExists=Folder:%n%n%1%n%nsudah ada. Tetap pasang ke folder itu?
DirDoesntExistTitle=Folder Tidak Ada
DirDoesntExist=Folder:%n%n%1%n%ntidak ada. Buat folder itu?

; *** Halaman Komponen
WizardSelectComponents=Pilih Komponen
SelectComponentsDesc=Komponen apa saja yang akan dipasang?
SelectComponentsLabel2=Pilih komponen yang ingin dipasang; kosongkan komponen yang tidak ingin dipasang. Klik Lanjut bila sudah siap.
FullInstallation=Pemasangan lengkap
CompactInstallation=Pemasangan ringkas
CustomInstallation=Pemasangan kustom
NoUninstallWarningTitle=Komponen Sudah Ada
NoUninstallWarning=Penyiapan mendeteksi komponen berikut sudah terpasang di komputer Anda:%n%n%1%n%nMengosongkan pilihan komponen ini tidak akan mencopotnya.%n%nTetap lanjutkan?
ComponentSize1=%1 KB
ComponentSize2=%1 MB
ComponentsDiskSpaceGBLabel=Pilihan saat ini memerlukan ruang disk minimal [gb] GB.
ComponentsDiskSpaceMBLabel=Pilihan saat ini memerlukan ruang disk minimal [mb] MB.

; *** Halaman Tugas Tambahan
WizardSelectTasks=Pilih Tugas Tambahan
SelectTasksDesc=Tugas tambahan apa yang akan dilakukan?
SelectTasksLabel2=Pilih tugas tambahan yang ingin dilakukan Penyiapan saat memasang [name], lalu klik Lanjut.

; *** Halaman Folder Start Menu
WizardSelectProgramGroup=Pilih Folder Start Menu
SelectStartMenuFolderDesc=Di mana Penyiapan menaruh pintasan program?
SelectStartMenuFolderLabel3=Penyiapan akan membuat pintasan program di folder Start Menu berikut.
SelectStartMenuFolderBrowseLabel=Untuk melanjutkan, klik Lanjut. Bila ingin memilih folder lain, klik Telusuri.
MustEnterGroupName=Anda harus memasukkan nama folder.
GroupNameTooLong=Nama folder atau path terlalu panjang.
InvalidGroupName=Nama folder tidak sah.
BadGroupName=Nama folder tidak boleh memuat karakter berikut:%n%n%1
NoProgramGroupCheck2=&Jangan buat folder Start Menu

; *** Halaman Siap Memasang (Ringkasan)
WizardReady=Siap Memasang
ReadyLabel1=Penyiapan siap memasang [name] di komputer Anda.
ReadyLabel2a=Klik Pasang untuk melanjutkan pemasangan, atau klik Kembali bila ingin meninjau atau mengubah pengaturan.
ReadyLabel2b=Klik Pasang untuk melanjutkan pemasangan.
ReadyMemoUserInfo=Informasi pengguna:
ReadyMemoDir=Lokasi tujuan:
ReadyMemoType=Jenis penyiapan:
ReadyMemoComponents=Komponen terpilih:
ReadyMemoGroup=Folder Start Menu:
ReadyMemoTasks=Tugas tambahan:

; *** Halaman Menyiapkan Pemasangan
WizardPreparing=Menyiapkan Pemasangan
PreparingDesc=Penyiapan sedang bersiap memasang [name] di komputer Anda.
PreviousInstallNotCompleted=Pemasangan/pencopotan program sebelumnya belum selesai. Anda perlu memulai ulang komputer untuk menyelesaikannya.%n%nSetelah komputer dimulai ulang, jalankan Penyiapan lagi untuk menyelesaikan pemasangan [name].
CannotContinue=Penyiapan tidak dapat dilanjutkan. Klik Batal untuk keluar.
ApplicationsFound=Aplikasi berikut sedang memakai berkas yang perlu diperbarui Penyiapan. Disarankan membiarkan Penyiapan menutup aplikasi ini secara otomatis.
ApplicationsFound2=Aplikasi berikut sedang memakai berkas yang perlu diperbarui Penyiapan. Disarankan membiarkan Penyiapan menutup aplikasi ini secara otomatis. Setelah pemasangan selesai, Penyiapan akan mencoba menjalankan lagi aplikasi tersebut.
CloseApplications=&Tutup aplikasi secara otomatis
DontCloseApplications=&Jangan tutup aplikasi
ErrorCloseApplications=Penyiapan tidak dapat menutup semua aplikasi secara otomatis. Disarankan menutup semua aplikasi yang memakai berkas yang perlu diperbarui sebelum melanjutkan.
PrepareToInstallNeedsRestart=Penyiapan harus memulai ulang komputer Anda. Setelah komputer dimulai ulang, jalankan Penyiapan lagi untuk menyelesaikan pemasangan [name].%n%nMulai ulang sekarang?

; *** Halaman Memasang
WizardInstalling=Memasang
InstallingLabel=Tunggu sebentar, Penyiapan sedang memasang [name] di komputer Anda.

; *** Halaman Selesai
FinishedHeadingLabel=Menyelesaikan Wizard Penyiapan [name]
FinishedLabelNoIcons=Penyiapan selesai memasang [name] di komputer Anda.
FinishedLabel=Penyiapan selesai memasang [name] di komputer Anda. Aplikasi dapat dibuka lewat pintasan yang terpasang.
ClickFinish=Klik Selesai untuk keluar dari Penyiapan.
FinishedRestartLabel=Untuk menyelesaikan pemasangan [name], Penyiapan harus memulai ulang komputer Anda. Mulai ulang sekarang?
FinishedRestartMessage=Untuk menyelesaikan pemasangan [name], Penyiapan harus memulai ulang komputer Anda.%n%nMulai ulang sekarang?
ShowReadmeCheck=Ya, saya ingin melihat berkas README
YesRadio=&Ya, mulai ulang komputer sekarang
NoRadio=&Tidak, saya akan memulai ulang komputer nanti
RunEntryExec=Jalankan %1
RunEntryShellExec=Lihat %1

; *** Disk berikutnya
ChangeDiskTitle=Penyiapan Membutuhkan Disk Berikutnya
SelectDiskLabel2=Masukkan Disk %1 lalu klik OK.%n%nBila berkas pada disk ini ada di folder lain, masukkan path yang benar atau klik Telusuri.
PathLabel=&Path:
FileNotInDir2=Berkas "%1" tidak ditemukan di "%2". Masukkan disk yang benar atau pilih folder lain.
SelectDirectoryLabel=Tentukan lokasi disk berikutnya.

; *** Pesan fase pemasangan
SetupAborted=Penyiapan tidak selesai.%n%nPerbaiki masalahnya lalu jalankan Penyiapan lagi.
EntryAbortRetryIgnore=Klik Coba Lagi untuk mencoba lagi, Abaikan untuk melewati berkas ini (tidak disarankan), atau Batalkan untuk membatalkan pemasangan.
AbortRetryIgnoreSelectAction=Pilih tindakan
AbortRetryIgnoreRetry=&Coba Lagi
AbortRetryIgnoreIgnore=&Abaikan berkas ini
AbortRetryIgnoreCancel=Batalkan pemasangan
SourceIsCorrupted=Berkas sumber rusak
SourceDoesntExist=Berkas sumber "%1" tidak ada
ExistingFileReadOnly=Berkas yang sudah ada ditandai hanya-baca.%n%nKlik Coba Lagi untuk menghapus atribut hanya-baca dan mencoba lagi, Abaikan untuk melewati berkas ini, atau Batalkan untuk membatalkan pemasangan.
ErrorReadingExistingDest=Terjadi galat saat mencoba membaca berkas yang sudah ada:
FileExists=Berkas sudah ada.%n%nTimpa berkas itu?
ExistingFileNewer=Berkas yang sudah ada lebih baru daripada yang akan dipasang Penyiapan. Disarankan mempertahankan berkas yang sudah ada.%n%nPertahankan berkas yang sudah ada?
ErrorChangingAttr=Terjadi galat saat mencoba mengubah atribut berkas yang sudah ada:
ErrorCreatingTemp=Terjadi galat saat mencoba membuat berkas di folder tujuan:
ErrorReadingSource=Terjadi galat saat mencoba membaca berkas sumber:
ErrorCopying=Terjadi galat saat mencoba menyalin berkas:
ErrorReplacingExistingFile=Terjadi galat saat mencoba mengganti berkas yang sudah ada:
ErrorRestartReplace=RestartReplace gagal:
ErrorRenamingTemp=Terjadi galat saat mencoba mengganti nama berkas di folder tujuan:
ErrorRegisterServer=Tidak dapat mendaftarkan DLL/OCX: %1
ErrorRegSvr32Failed=RegSvr32 gagal dengan kode keluar %1
ErrorRegisterTypeLib=Tidak dapat mendaftarkan pustaka tipe: %1
ErrorRegistering=Terjadi galat saat mendaftarkan %1

; *** Pesan pencopotan
UninstallOpenError=Penyiapan tidak dapat membuka berkas log "%1". Tidak dapat mencopot.
UninstallUnsupportedVer=Berkas log pencopotan "%1" berformat yang tidak dikenali pencopot versi ini. Tidak dapat mencopot.
UninstallUnknownEntry=Entri tak dikenal (%1) ditemukan pada log pencopotan
ConfirmUninstall=Anda yakin ingin menghapus %1 beserta semua komponennya secara tuntas?
UninstallOnlyOnWin64=Pemasangan ini hanya dapat dicopot pada Windows 64-bit.
OnlyAdminCanUninstall=Pemasangan ini hanya dapat dicopot oleh pengguna dengan hak administrator.
UninstallStatusLabel=Tunggu sebentar, %1 sedang dihapus dari komputer Anda.
UninstalledAll=%1 berhasil dihapus dari komputer Anda.
UninstalledMost=** Pencopotan %1 selesai.%n%nSebagian elemen tidak dapat dihapus. Elemen itu dapat dihapus manual.
UninstalledAndNeedsRestart=Untuk menyelesaikan pencopotan %1, komputer Anda harus dimulai ulang.%n%nMulai ulang sekarang?
UninstallDataCorrupted=Berkas "%1" rusak. Tidak dapat mencopot.

; *** Berkas bersama
ConfirmDeleteSharedFileTitle=Hapus Berkas Bersama?
ConfirmDeleteSharedFile2=Sistem menunjukkan berkas bersama berikut tidak lagi dipakai program apa pun. Hapus berkas bersama ini?%n%nBila masih ada program yang memakai berkas ini dan berkas dihapus, program itu mungkin tidak berfungsi dengan benar. Bila ragu, pilih Tidak. Membiarkan berkas ini di sistem Anda tidak berbahaya.
SharedFileNameLabel=Nama berkas:
SharedFileLocationLabel=Lokasi:
WizardUninstalling=Status Pencopotan
StatusUninstalling=Mencopot %1...

; *** Alasan blokir shutdown
ShutdownBlockReasonInstallingApp=Memasang %1.
ShutdownBlockReasonUninstallingApp=Mencopot %1.

; *** Pesan status
StatusCreateDirs=Membuat folder...
StatusExtractFiles=Mengekstrak berkas...
StatusCreateIcons=Membuat pintasan...
StatusCreateIniEntries=Membuat entri INI...
StatusCreateRegistryEntries=Membuat entri registry...
StatusRegisterFiles=Mendaftarkan berkas...
StatusSavingUninstall=Menyimpan informasi pencopotan...
StatusRunProgram=Menyelesaikan pemasangan...
StatusRestartingApplications=Menjalankan lagi aplikasi...
StatusRollback=Membatalkan perubahan...

; *** Galat lain-lain
ErrorInternal2=Galat internal: %1
ErrorFunctionFailedNoCode=%1 gagal
ErrorFunctionFailed=%1 gagal; kode %2
ErrorFunctionFailedWithMessage=%1 gagal; kode %2.%n%3
ErrorExecutingProgram=Tidak dapat menjalankan berkas:%n%1%n%n%2

; *** Galat registry
ErrorRegOpenKey=Galat membuka kunci registry:%n%1\%2
ErrorRegCreateKey=Galat membuat kunci registry:%n%1\%2
ErrorRegWriteKey=Galat menulis ke kunci registry:%n%1\%2

; *** Galat INI
ErrorIniEntry=Galat membuat entri INI pada berkas "%1".

; *** Galat penyalinan berkas
FileAbortRetryIgnore=Klik Coba Lagi untuk mencoba lagi, Abaikan untuk melewati berkas ini (tidak disarankan), atau Batalkan untuk membatalkan pemasangan.
WaitForFileInUse=Berkas berikut sedang dipakai. Tunggu hingga berkas bebas, atau klik Batal untuk keluar dari Penyiapan.%n%n%1
