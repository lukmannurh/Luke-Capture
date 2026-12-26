# Luke Capture — Architecture Decision Record (M0)

Status: dokumen keputusan awal (M0) + status implementasi; struktur modul di bawah mengikuti pohon kode aktual RC6.
Tanggal audit: 23 Desember 2026.
Nama “Luke Capture” masih provisional.

## 1. Hasil audit environment Flint

Mesin kerja Flint saat ini adalah Linux x86_64, bukan Windows.

| Item | Hasil |
|---|---|
| OS | Linux x86_64 |
| CPU yang terlihat | 4 vCPU |
| RAM | 7,8 GiB |
| Disk bebas home | sekitar 137 GiB |
| Git | 2.43.0 |
| FFmpeg | 9.1, hanya untuk pengujian media di Linux |
| Clang/GCC | tersedia |
| rustc/cargo/rustup | belum terpasang |
| target MSVC | belum tersedia |
| Windows SDK | belum tersedia |
| MinGW-w64 | belum tersedia |
| Wine | belum tersedia |
| winget | tidak tersedia di Linux |
| cargo-bloat | belum tersedia |

Konsekuensi:

1. Kode inti dan unit test dapat dikembangkan di Linux.
2. Build `.exe` membutuhkan toolchain Rust dan linker Windows.
3. Uji tray, hotkey, WGC, DXGI, GDI, WASAPI, Media Foundation, DPI, dan multi-monitor yang sahih membutuhkan Windows asli.
4. Mesin benchmark Intel Core i3 Gen 2 milik Lukman adalah target uji akhir, bukan mesin build utama yang ideal.

Skill yang relevan dan sudah tersedia:

- `antislop`, `antislop-ui`, `antislop-code`, `antislop-human`
- `frontend-design`
- `ui-ux-pro-max`
- `security-audit`
- `unslop`

Tidak ada skill khusus Rust Windows native yang terpasang.

## 2. Keputusan stack final yang direkomendasikan

### Bahasa dan target

- Rust stable.
- Target rilis utama: `x86_64-pc-windows-msvc`.
- Build resmi dilakukan di Windows atau CI Windows agar linker, Windows SDK, resource compiler, dan pengujian API sesuai target.
- Cross-compile dari Linux hanya jalur cadangan untuk pemeriksaan compile, bukan bukti aplikasi berjalan benar di Windows.

Alasan MSVC dipilih:

- Paling selaras dengan Windows SDK dan Media Foundation.
- Menghindari perbedaan ABI/linker MinGW pada COM dan WinRT.
- Binary tidak membutuhkan runtime MinGW tambahan.
- Resource `.rc`, manifest DPI, ikon, dan version info lebih lurus.

### UI

Pilihan: **egui + eframe, renderer glow/OpenGL**.

Konfigurasi awal:

```toml
eframe = { version = "0.38", default-features = false, features = ["glow", "default_fonts", "accesskit"] }
```

Versi persis dikunci di `Cargo.lock` setelah toolchain tersedia. Fitur `wgpu`, `wayland`, dan `x11` tidak diaktifkan untuk build Windows.

Alasan:

- Canvas anotasi vektor mudah dikendalikan langsung.
- Tidak membutuhkan WebView2.
- Renderer glow lebih ringan daripada wgpu untuk utilitas 2D.
- Immediate mode cocok untuk overlay, editor, timeline, dan kontrol padat.
- Aksesibilitas tetap dipertahankan melalui AccessKit.

Risiko:

- iGPU Intel lama dan driver OpenGL dapat bermasalah.
- egui yang selalu hidup di tray dapat melewati target RAM idle.
- Font bawaan menambah ukuran binary.

Mitigasi arsitektur:

- Satu binary, beberapa mode proses:
  - `--tray`: proses resident kecil berbasis Win32, tanpa membuat konteks egui/OpenGL.
  - `--overlay`: proses overlay seleksi, hidup hanya selama pemilihan area.
  - `--editor <file>`: proses editor gambar/video, hidup hanya saat editor dibuka.
  - `--record`: proses perekaman dan floating toolbar.
  - tanpa argumen: membuka Control Hub; tombol X menutup total secara default (`close_to_tray = false`, RC6). Mode tray hanya bila pengguna mengaktifkan toggle itu atau menjalankan `--tray`.
- Proses tray hanya memegang tray icon, hotkey, konfigurasi, dan message loop Win32.
- Editor dan overlay dibuat sebagai proses anak dari binary yang sama. Ini bukan aplikasi terpisah dari sisi pengguna.
- Bila OpenGL gagal, overlay dan toolbar memakai jalur Win32/GDI sederhana. Editor menampilkan pesan pemulihan yang jelas dan tetap menyediakan export hasil screenshot tanpa anotasi.
- Font sistem Windows dipakai bila memungkinkan. Font bawaan hanya dipertahankan bila hasil uji menunjukkan masalah glyph yang nyata.

### Alternatif UI yang ditolak

| Opsi | Keputusan | Alasan |
|---|---|---|
| iced | Ditolak | Renderer utama wgpu lebih berat untuk target iGPU lama; canvas dan overlay membutuhkan lebih banyak pekerjaan khusus. |
| Slint | Ditolak | Software renderer menarik, tetapi lisensi dan model UI deklaratif kurang cocok untuk editor vektor bebas serta overlay Win32 tingkat rendah. |
| Tauri/WebView2 | Ditolak | Bertentangan dengan target LTSC dan RAM idle. |
| Win32 murni untuk semua UI | Ditolak sebagai UI utama | Paling ringan, tetapi editor vektor, timeline, zoom/pan, dan aksesibilitas akan jauh lebih lambat dibangun dan dirawat. Win32 tetap dipakai untuk tray, hotkey, overlay darurat, dan toolbar. |

## 3. Arsitektur proses dan modul

```text
LukeCapture.exe --tray
  ├─ tray icon + menu
  ├─ global hotkey
  ├─ config watcher
  ├─ spawn --overlay
  ├─ spawn --editor
  └─ spawn --record

--overlay
  ├─ enumerasi monitor/jendela
  ├─ seleksi region
  ├─ capture backend
  └─ clipboard / save / kirim ke editor

--record
  ├─ capture thread
  ├─ audio thread WASAPI
  ├─ bounded frame queue
  ├─ encoder thread Media Foundation
  └─ floating toolbar Win32

--editor
  ├─ editor gambar egui
  └─ editor video egui + Media Foundation / FFmpeg opsional
```

Modul Rust (struktur aktual pohon kode saat ini):

```text
src/
  main.rs            (validasi CLI, mode headless, delegasi Windows)
  lib.rs
  config.rs          (config TOML, K1 .bak, bahasa ID/EN, parser hotkey,
                      Known Folder Pictures)
  paths.rs           (sanitasi nama file, filter Save As, batas MAX_PATH)
  logging.rs         (log lokal berotasi)
  self_check.rs
  updater.rs         (GitHub Releases, WinHTTP, SHA-256, fallback proxy)
  utils.rs
  geometry.rs
  handoff.rs
  image_buffer.rs
  telemetry.rs
  app/
    mod.rs           (definisi hotkey/zoom marker bersama)
    windows.rs       (Hub, tray, overlay, Settings, dialog native)
    record.rs        (pre-record, toolbar rekam, sesi rekaman)
  capture/
    mod.rs           (kebijakan fallback backend)
    windows.rs       (WGC -> DXGI -> GDI)
  audio/
    mod.rs           (PCM/mix/resample)
    windows.rs       (WASAPI loopback + mikrofon)
  encode/
    mod.rs           (argumen FFmpeg, preset, NV12)
    windows.rs       (Media Foundation IMFSinkWriter/Source Reader)
  editor_image/
    mod.rs           (model dokumen + operasi)
    windows_ui.rs    (UI egui editor gambar)
  editor_video/
    mod.rs           (model trim/operasi)
    windows_reader.rs (preview Media Foundation Source Reader)
    windows_ui.rs    (UI egui editor video)
build.rs             (generate .rc VERSIONINFO + manifest dari versi Cargo)
packaging/           (LukeCapture.iss Inno Setup, LukeCapture.wxs WiX/MSI)
```

Kode khusus Windows diisolasi dengan `#[cfg(windows)]`. Logika murni seperti koordinat, undo/redo, sanitasi nama file, preset, dan builder argumen FFmpeg tetap dapat diuji di Linux.

## 4. DPI dan koordinat

- Manifest aplikasi memakai Per-Monitor DPI Awareness V2.
- Semua koordinat capture disimpan dalam piksel fisik virtual desktop.
- Konversi ke koordinat logis hanya terjadi di batas UI.
- Setiap monitor dicatat sebagai:
  - rectangle fisik,
  - rectangle kerja,
  - DPI X/Y,
  - skala,
  - primary flag,
  - device name.
- Region yang melewati dua monitor dengan skala berbeda tetap dihitung dalam ruang fisik.
- Overlay dibuat per monitor atau satu jendela virtual desktop yang diuji khusus pada kombinasi skala 100%, 125%, dan 150%.

## 5. Matriks fallback capture

| Prioritas | Backend | Syarat | Kegunaan | Fallback bila gagal |
|---|---|---|---|---|
| 1 | Windows.Graphics.Capture | Windows 10 1903+ untuk `CreateForWindow`/`CreateForMonitor` | Monitor dan jendela, frame D3D11 | DXGI |
| 2 | DXGI Desktop Duplication | D3D11 dan driver mendukung output duplication | Monitor, performa tinggi | GDI |
| 3 | GDI BitBlt | Hampir semua Windows desktop | Screenshot dan recording darurat | Error manusiawi |

Catatan penting:

- WGC sendiri diperkenalkan lebih awal, tetapi interop Win32 untuk HWND/HMONITOR membutuhkan Windows 10 1903.
- Windows 10 LTSC 2019 berbasis versi 1809 tidak dapat memakai jalur interop WGC tersebut. DXGI/GDI adalah jalur utama di sana.
- WGC dapat menampilkan border kuning pada Windows 10. Penghapusan border bergantung versi Windows dan izin capture; aplikasi tidak boleh menjanjikan border hilang di semua sistem.
- `WDA_EXCLUDEFROMCAPTURE` baru didukung Windows 10 versi 2004. Di versi lebih lama, toolbar dapat muncul sebagai kotak hitam atau tetap terlihat bergantung backend.
- Capture jendela tertentu paling baik melalui WGC. DXGI dan GDI pada dasarnya menangkap desktop/monitor lalu memotong rectangle jendela, sehingga jendela yang tertutup jendela lain tidak dapat dipulihkan secara ajaib.

## 6. Encoding dan crash safety

### Jalur utama

- Windows Media Foundation `IMFSinkWriter`.
- Output MP4 H.264 + AAC.
- Input video NV12.
- Hardware transform diaktifkan bila tersedia.
- D3D11 device manager dipakai agar frame GPU tidak selalu turun ke CPU.
- Fallback software H.264 bawaan Windows bila hardware encoder tidak tersedia.

### Batasan crash-safe

MP4 biasa membutuhkan finalisasi. `IMFSinkWriter` tidak boleh diasumsikan menghasilkan fragmented MP4 yang tahan crash pada semua Windows.

Strategi yang jujur:

1. Rekam ke file sementara `.partial.mp4`.
2. Flush berkala sejauh API mengizinkan.
3. Saat stop normal, panggil `Finalize`, verifikasi file, lalu rename atomik ke nama akhir.
4. Bila proses mati sebelum finalisasi, aplikasi menawarkan pemulihan file parsial, tetapi tidak menjamin semua player dapat membukanya.
5. Bila FFmpeg tersedia, mode crash-safe kuat dapat memakai fragmented MP4 atau MKV sementara lalu remux stream-copy.
6. Segmentasi berkala dapat dipertimbangkan setelah M3 bila hasil uji menunjukkan file parsial Media Foundation tidak dapat dipulihkan.

Jadi, “crash-safe penuh tanpa FFmpeg” adalah target uji, bukan klaim M0.

### Audio

- WASAPI loopback untuk system audio.
- WASAPI capture untuk mikrofon.
- Resample dan mix ke PCM float/stereo sebelum AAC.
- Gain dan mute terpisah.
- Device hilang ditangani sebagai stream sunyi sementara, bukan crash.
- Timestamp memakai clock monotonik yang sama dengan video.

## 7. Threading dan backpressure

- UI thread tidak melakukan encode atau capture berat.
- Capture thread menghasilkan frame dengan timestamp.
- Audio thread menghasilkan blok PCM dengan timestamp.
- Encoder thread adalah satu-satunya pemilik `IMFSinkWriter`.
- Kanal frame dibatasi, misalnya 3–5 frame.
- Bila encoder tertinggal:
  - frame video tertua yang belum diproses dapat dibuang,
  - timestamp frame berikutnya tetap dipertahankan,
  - statistik drop diperbarui,
  - audio tidak dibuang sembarangan karena merusak sinkronisasi.
- Texture dan buffer dipakai ulang melalui pool kecil.
- Dimensi encoder selalu genap. Region ganjil dipotong atau di-pad satu piksel sesuai preset, dan pilihan itu dicatat dalam metadata sesi.

## 8. Editor gambar

Model dokumen non-destruktif:

```text
Document
  base_image
  crop
  transform
  objects[]
  selection
  undo_stack
  redo_stack
```

Objek vektor:

- garis,
- panah,
- persegi,
- lingkaran/elips,
- pen bebas,
- highlighter,
- teks,
- nomor langkah,
- blur region,
- pixelate region.

Blur dan pixelate disimpan sebagai objek region. Saat export, efek diterapkan dari gambar dasar agar dapat dipindah sebelum export.

Export:

- PNG melalui encoder PNG cepat.
- JPEG dengan kualitas dapat diatur.
- WebP lossless/lossy.
- Clipboard memakai format bitmap Windows dan PNG bila aplikasi tujuan mendukungnya.

Crate gambar dipilih setelah uji ukuran binary. Hindari crate `image` dengan semua format aktif.

## 9. Editor video

Tahap awal:

- Preview melalui Media Foundation Source Reader.
- Timeline trim dan cut non-destruktif.
- Lossless trim hanya dijanjikan bila FFmpeg tersedia dan stream-copy berhasil diverifikasi.
- Tanpa FFmpeg, trim melalui Media Foundation berarti re-encode.
- Crop, speed, volume, dan GIF selalu re-encode.
- GIF memakai palette generation bila FFmpeg tersedia; fallback internal hanya bila ukuran dan kualitas terbukti layak.

Operasi eksternal:

- `std::process::Command` dengan `.arg()` terpisah.
- Tidak memakai shell.
- Path FFmpeg divalidasi.
- Checksum wajib untuk unduhan opsional.
- File sementara hanya dihapus setelah output lolos probe/verifikasi.

## 10. Konfigurasi dan keamanan

- Konfigurasi TOML portable di samping executable bila folder dapat ditulis.
- Fallback ke `%APPDATA%\LukeCapture\config.toml` bila folder aplikasi read-only.
- Nama file disanitasi untuk karakter ilegal Windows, reserved names, path traversal, dan tabrakan nama.
- Log lokal berotasi, tanpa konten layar, clipboard, nama jendela sensitif, atau path pribadi berlebihan.
- Tidak ada telemetri.
- Tidak ada upload.
- Tidak ada auto-download FFmpeg tanpa persetujuan eksplisit dan checksum.

## 11. Budget performa dan cara membuktikannya

Target berikut adalah budget, bukan klaim:

| Metrik | Target |
|---|---:|
| Binary inti | 10–25 MB |
| RAM tray idle | 15–40 MB |
| Startup tray | <1 detik di perangkat modern |
| Rekam hemat | 720p 24/30 FPS, UI tetap responsif |

Pengukuran wajib:

- Ukuran `.exe` dan DLL pendamping.
- Working set dan private bytes proses tray setelah 60 detik idle.
- Waktu dari proses dimulai sampai tray dan hotkey aktif.
- CPU rata-rata dan puncak selama rekam 720p30 selama 60 detik.
- FPS aktual, frame drop, ukuran file per menit.
- RAM puncak screenshot, editor, dan record.
- Verifikasi PNG/JPEG/WebP/MP4/GIF dengan decoder independen.

Profil rilis awal:

```toml
[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

Profil `opt-level = "s"` dan override kecepatan untuk modul pixel/encode hanya dipakai bila benchmark menunjukkan kebutuhan nyata.

## 12. Urutan implementasi

### M1 — Foundation dan screenshot

1. Skeleton workspace dan mode proses.
2. Manifest DPI V2, ikon, version info.
3. Tray Win32 dan hotkey.
4. Konfigurasi TOML.
5. Enumerasi monitor/jendela.
6. GDI screenshot sebagai jalur paling kompatibel.
7. DXGI screenshot.
8. WGC screenshot.
9. Overlay region.
10. Clipboard dan save PNG/JPEG/WebP.
11. Unit test koordinat, sanitasi path, dan dimensi genap.

GDI dikerjakan lebih dulu untuk membuktikan alur ujung-ke-ujung di Windows lama, walaupun prioritas runtime tetap WGC → DXGI → GDI.

### M2 — Editor gambar

Model objek, canvas, tools, blur/pixelate, undo/redo, crop/resize/rotate/flip, export.

### M3 — Recorder

Capture video, WASAPI, Media Foundation, preset, toolbar, statistik drop, pemulihan file parsial.

### M4 — Editor video

Preview, timeline, trim/cut, crop, audio, speed, export MP4/GIF/WebM opsional.

### M5 — Hardening

Benchmark, audit dependency, cargo bloat, uji LTSC, uji i3 Gen 2, dokumentasi rilis portable.

## 13. Keputusan yang masih membutuhkan persetujuan Lukman

1. Memasang Rust toolchain di mesin Flint dan/atau menyiapkan build Windows.
2. Menentukan mesin build resmi:
   - PC Windows Lukman,
   - GitHub Actions Windows,
   - cross-compile Linux sebagai jalur sementara.
3. Nama final aplikasi.
4. Mode antislop untuk UI: `during` atau `after`.
5. Apakah proses tray terpisah dari editor diterima. Rekomendasi teknis: diterima, karena itu cara paling realistis mencapai RAM idle rendah.

## 14. Rekomendasi M0

Rating stack yang direkomendasikan: **8,5/10**.

Kekuatan:

- Native Rust.
- Tanpa WebView2.
- Tray benar-benar ringan.
- Fallback capture realistis untuk LTSC dan iGPU lama.
- Media Foundation menghindari bundle FFmpeg besar.

Kelemahan yang harus diakui:

- Multi-proses menambah kompleksitas IPC dan pengujian.
- OpenGL lama tetap berisiko.
- Crash-safe MP4 tanpa FFmpeg belum terbukti.
- Editor video lossless bergantung FFmpeg opsional.
- Semua klaim performa menunggu build dan benchmark Windows asli.

## 15. Verifikasi M1

- Rust stable terpasang di mesin Flint: rustc/cargo 1.100.1, clippy dan rustfmt tersedia.
- Target `x86_64-pc-windows-msvc` ditambahkan untuk `cargo check` dan clippy lintas platform.
- eframe/egui stabil terbaru yang terverifikasi melalui cargo/crates.io: 0.38.1, MSRV 1.95.
- windows crate stabil terbaru yang terverifikasi: 0.101.0, MSRV 1.85.
- eframe dikonfigurasi `default-features = false`, fitur `glow`, `accesskit`, dan `system_fonts`. `default_fonts` tidak diaktifkan pada M1 agar binary tidak membawa font bawaan sebelum benchmark membuktikan kebutuhannya.
- egui_glow 0.38.1 memiliki jalur shader GLSL 120 dan fallback VAO untuk OpenGL lama. Intel HD Graphics 2000/3000 secara spesifikasi berada di atas kebutuhan shader tersebut, tetapi kualitas driver Windows lama tetap wajib diuji di perangkat asli.
- Tray memakai Named Mutex `Local\LukeCapture.Tray.SingleInstance`.
- Serah-terima capture ke editor memakai file state TOML sementara. Guard cleanup menghapus state dan media sementara bila editor gagal dibuka atau proses editor berakhir sebelum mengambil kepemilikan.
- Workflow GitHub Actions Windows disiapkan, tetapi belum berjalan sampai proyek di-push ke repository GitHub.

## 16. Agenda M2 yang dicatat, belum dikerjakan

- (Selesai) Kode Windows dipecah ke submodul `app/`, `capture/`, `editor_image/`, dan modul terkait.
- Tambahkan ikon `.ico` untuk executable dan system tray.
- Gunakan ikon vektor egui, bukan simbol atau emoji Unicode, agar aman di Windows 10 LTSC tanpa `default_fonts`.
- Evaluasi ulang ukuran binary dan glyph font sistem setelah hasil uji fisik M1.
- Pastikan fallback OpenGL/glow pada driver Intel HD lama jelas dan tidak crash.

## 17. Status implementasi v1.0.0-rc1

- Kode Windows sudah dipecah: `src/app/` (tray/overlay/record), `src/capture/` (kebijakan + WGC/DXGI/GDI), `src/editor_image/` (model + UI egui), `src/editor_video/` (model + Source Reader + UI), `src/audio/` (PCM/mix/resample + WASAPI), `src/encode/` (argumen FFmpeg + Media Foundation writer).
- Ikon `.ico` tertanam lewat `build.rs`/`embed-resource`; toolbar editor memakai ikon vektor painter egui.
- Capture screenshot dan video memakai rantai WGC -> DXGI -> GDI dengan deteksi build OS.
- Recorder: thread capture/audio/encoder terpisah, bounded channel 4 packet, drop frame terkontrol, timestamp monotonik aktif, NV12, Media Foundation H.264/AAC, WASAPI loopback/mikrofon, floating toolbar.
- Editor video: Media Foundation Source Reader untuk preview; FFmpeg opsional tanpa bundle/auto-download untuk lossless trim/GIF/WebM/remux.
- Keamanan: argumen proses eksternal terpisah, sanitasi nama file, log lokal berotasi tanpa konten layar/clipboard, static CRT, manifest Per-Monitor DPI V2, tanpa telemetri.
- Batas jujur: CI membuktikan compile, unit test, smoke test, dan audit binary. Tray interaktif, hotkey, DPI fisik, OpenGL iGPU lama, mikrofon fisik, multi-monitor, dan performa i3 Gen 2 tetap MENUNGGU UJI FISIK.

## 18. Status implementasi v2.0.0-rc6 (bagian config/updater/CLI/packaging)

- Anti-background: `close_to_tray = false` (default), `run_at_startup = false`
  (default, tanpa entri Startup/Run/Service/Task dari installer), dan
  `auto_save_screenshots = false` (default) di `config.rs`.
- K1: config TOML rusak menghasilkan `config.toml.bak` + dialog error;
  `Config::save` menolak menimpa file rusak, hanya Reset eksplisit yang
  boleh menulis ulang (`Config::load_or_report`, `reset_to_default`).
- T3: seluruh hotkey config di-parse + deteksi konflik di `config.rs`
  (`Hotkeys::parsed_all`, ID unik per aksi); bahasa ID/EN dengan tabel
  terjemahan exhaustive (`Language`, `TextKey`, `translate`).
- Updater: fallback proxy WinHTTP AUTOMATIC -> DEFAULT -> NO_PROXY,
  header tanpa NUL (akar dugaan 0x80070057), User-Agent eksplisit,
  redirect manual tervalidasi HTTPS + allowlist host GitHub, nama
  langkah API yang gagal dicatat ke log.
- R2/R3: folder Pictures dari Known Folder (`FOLDERID_Pictures`);
  judul jendela dipotong agar path di bawah batas aman MAX_PATH;
  filter Save As PNG/JPEG/WebP terpisah (`paths.rs`).
- T2/S1: rotasi log menghapus `.log.1` sebelum rename; CLI tidak
  dikenal/rusak keluar lewat stderr + exit non-zero tanpa dialog GUI.
- T4/T5: MSI `ProductVersion` 2.0.0.6; `build.rs` mengenerate
  `VS_FIXEDFILEINFO` FileVersion/ProductVersion dan menyamakan
  `assemblyIdentity` manifest dari versi Cargo (2.0.0-rc.6 -> 2.0.0.6).


## 19. Status implementasi v2.0.0-rc8

- Source Reader video memakai `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING`
  dengan fallback NV12/YUY2 + konversi BT.601 sendiri; thumbnail Review
  dan trim diverifikasi CI (`--thumbnail-test`, `--trim-test`).
- Audio: resampler stateful 44,1->48 kHz, antrean sampel hasil mix,
  timestamp dari sampel kumulatif, soft limiter, dropdown perangkat
  mikrofon/loopback, peringatan sinyal kosong/akses ditolak.
- Slider volume dan meter level (VU) terpisah berlabel; tanda 100%.
- Kursor rekaman default ON (WGC `IsCursorCaptureEnabled`, gambar
  manual hotspot-correct untuk DXGI/GDI).
- Hotkey key-capture bebas, langsung aktif tanpa restart (event
  reload ke tray); huruf biasa butuh konfirmasi.
- Toolbar rekam minimalis 408x48 semi-transparan auto-dim, drag di
  area non-tombol, `WDA_EXCLUDEFROMCAPTURE`; Zoom disembunyikan
  sampai live zoom nyata ada.
- `.lcmeta.json` default internal `%APPDATA%\LukeCapture\meta`.
- Installer: pilihan bahasa Indonesia/English ditulis ke config
  instalasi pertama; folder Pictures di-resolve aplikasi via
  `SHGetKnownFolderPath(FOLDERID_Pictures)`, tanpa hardcode
  `USERPROFILE`.

## 20. Status implementasi v2.0.0-rc9

Status: MENUNGGU UJI FISIK Windows 10 LTSC / Core i3 Gen 2.

- Editor Gambar/Video/Preview terbuka maximized; teks inline
  stabil (Id tetap + suppress outside-click); warna grid 16
  preset + Warna Lain... + eyedropper 1:1 dari buffer asli.
- Video Editor 3 zona (Kembali/Menu Utama, preview + crop
  interaktif, timeline thumbnail/playhead/trim) dan Export MP4
  native Media Foundation (trim, potong tengah, crop, volume,
  kecepatan) tanpa FFmpeg; FFmpeg opsional hanya
  lossless/WebM/remux.
- Rekam: PTS real-time QueryPerformanceCounter (hasil 1x),
  resolusi native + bitrate H.264 4-8 Mbps, reopen sesi DXGI
  saat ACCESS_LOST; mic boost 0-300% + AGC ringan + soft
  limiter, downmix surround, fallback perangkat default.
- Hotkey global hidup saat Hub normal maupun tray, refresh
  tanpa restart.
- Installer Inno: `packaging/Indonesian.isl` dibundel,
  `ShowLanguageDialog=yes`, bahasa terpilih ke `config.toml`
  instalasi baru saja; default folder hasil
  `<InstallDir>\Captures` bila writable/bukan Program Files,
  `Pictures\Luke Capture` opsi kedua; uninstall tidak
  menghapus media. MSI MajorUpgrade diuji CI RC8 -> RC9.
- Overlay modern: dim halus, border teal/putih tipis, handle
  sudut membulat, pill dimensi, loupe membulat + crosshair +
  badge HEX/koordinat, floating pill mode bar berikon vektor.
- Performa: repaint egui tidak continuous saat idle; paint
  overlay tanpa clone buffer layar-penuh per frame; tekstur
  editor di-cache (diperbarui hanya saat berubah).
- Helper pembaruan (`--update-helper`/`--portable-swap`)
  memvalidasi path argumen (.exe, absolut, lokasi valid) dan
  helper lama di %TEMP% dibersihkan setelah sukses/start
  berikutnya.
