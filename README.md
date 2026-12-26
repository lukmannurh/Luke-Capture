# Luke Capture

## [⬇ Download Luke Capture untuk Windows 10/11 (Installer — Direkomendasikan)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64-setup.exe)

[Versi Portable langsung jalan tanpa install (.exe)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64.exe) · [Semua Format Download](https://github.com/lukmannurh/Luke-Capture/releases/tag/v2.0.0-rc9)

Status v2.0.0-rc9: **MENUNGGU UJI FISIK** di Windows 10 LTSC / Core i3 Gen 2 — belum final, belum di-code-sign. CI hijau bukan bukti uji perangkat fisik.

### Cara Install & Pakai (Untuk Pemula)
1. Klik tombol Download di atas, lalu buka file setup. Wizard menanyakan bahasa dulu (Bahasa Indonesia / English), lalu lokasi instalasi dan folder hasil.
2. Jika layar biru SmartScreen muncul, klik **More info -> Run anyway**.
3. Selesai install, buka Luke Capture dari Start Menu atau ikon tray.
4. Klik **Ambil Area**, drag area layar, editor akan terbuka.

<details><summary>Detail teknis, arsitektur, build, dan checksum</summary>

# Luke Capture

Screenshot, screen recording, editor gambar, dan editor video ringan native Rust untuk Windows 10/11, termasuk Windows 10 LTSC dan laptop lama sekelas Intel Core i3 Gen 2 / RAM 8 GB.

Lokal/offline. Tanpa telemetri. Tanpa Electron/Tauri/WebView2. Tanpa auto-download FFmpeg.

## Fitur

- Tidak berjalan diam-diam di latar belakang: tombol X menutup Luke Capture sepenuhnya secara default (`close_to_tray = false`). System tray + hotkey global hanya aktif bila toggle "Tetap aktif di system tray" di Pengaturan dinyalakan; "Jalankan saat Windows menyala" juga default mati.
- Hotkey global dari konfigurasi (default `Ctrl+Shift+S` area, `Ctrl+Shift+F` layar penuh, `Ctrl+Shift+R` mulai/stop rekam, PrintScreen opsional), dengan deteksi konflik di Pengaturan.
- Bahasa antarmuka Indonesia / English menyeluruh (`language = "id"` / `"en"`): Hub, Pengaturan, Pre-Record, Editor Gambar, Video Editor, Overlay, Toolbar Rekam, status pembaruan, dan dialog hasil/error.
- Screenshot area dengan overlay modern: dim halus, border teal/putih, pill dimensi, loupe membulat + badge HEX/koordinat, floating pill mode bar berikon (Area/Jendela/Layar Penuh/Batal), snap tepi jendela, Esc batal; layar penuh; monitor tertentu; jendela tertentu.
- Backend capture WGC -> DXGI Desktop Duplication -> GDI BitBlt. Windows 10 LTSC 2019/build lama otomatis turun ke DXGI/GDI.
- PNG/JPEG/WebP, clipboard, toast, Recent Captures, timer tunda, toggle kursor.
- Editor gambar non-destruktif, terbuka langsung maximized: crop, resize/skala, rotate, flip, garis, panah, persegi/lingkaran, pen, highlighter, teks inline langsung di kanvas, nomor langkah, blur, pixelate, undo/redo, zoom/pan, padding/bingkai, export dan copy. Warna lewat grid 16 preset + Warna Lain... + pipet (eyedropper) akurat dari gambar.
- Recorder Media Foundation MP4 H.264/AAC dengan timestamp real-time (kecepatan hasil selalu 1x, anti slow-mo), resolusi native + bitrate tajam, hardware transform bila tersedia, fallback software, preset Hemat/Seimbang/Tajam, WASAPI system loopback + mikrofon (boost mic 0-300% + auto-boost/AGC ringan + soft limiter), floating toolbar Pause/Stop/Buang/Mic/Suara, file `.partial.mp4` dan pemulihan.
- Editor video ala CapCut (header Kembali/Menu Utama, preview lega, timeline thumbnail + playhead): play/pause, scrub, trim, potong (split) + hapus bagian, crop interaktif di preview, mute/volume, kecepatan 0.5x-2x. **Export MP4 native Windows Media Foundation — trim, potong tengah, crop, volume, dan kecepatan jalan tanpa FFmpeg sama sekali.**
- FFmpeg tetap opsional hanya untuk lossless trim, WebM, remux fragmented MP4/MKV. File sumber tidak ditimpa.

## Cara pakai

1. Ekstrak ZIP portable.
2. Jalankan `LukeCapture.exe`. Ikon muncul di system tray.
3. Klik kanan ikon tray untuk screenshot, rekam, editor, Recent Captures, atau keluar.
4. Salin `config.example.toml` menjadi `config.toml` di folder yang sama untuk mengubah folder output, format, hotkey PrintScreen, preset rekam, audio, countdown, dan kursor.

Mode CLI: `--hub` (tambah `--settings` untuk langsung ke Pengaturan, mis. `--hub --settings`; `--settings` sendiri juga langsung membuka Pengaturan), `--tray`, `--overlay`, `--fullscreen`, `--monitor N`, `--window N`, `--editor file`, `--record`, `--video-editor file.mp4`, `--list-monitors`, `--list-windows`, `--version`, `--self-check`, `--check-update [stable|pre-release]` (hanya memeriksa pembaruan, tidak memasang).

## Pembaruan dan penyimpanan

- Aplikasi dapat memeriksa pembaruan dari GitHub Releases (kanal `stable`/`pre-release`, dapat dimatikan lewat `check_updates_auto = false`). Unduhan hanya dipasang bila SHA-256-nya cocok dengan `SHA256SUMS` rilis; hash tidak cocok berarti berkas dihapus dan tidak dijalankan.
- Upgrade installer menimpa versi lama di folder yang sama (satu entri di Apps & features, tanpa UAC). `config.toml` dan hasil capture/rekaman tidak ditimpa.
- Installer wizard berbahasa Indonesia/English (dialog bahasa di awal, bahasa terpilih menjadi bahasa aplikasi pada instalasi baru; upgrade tidak menimpa `config.toml`): selamat datang, lokasi instalasi, lokasi folder hasil, tugas tambahan (pintasan Desktop opsional), ringkasan, selesai. Folder hasil default mengikuti folder instalasi (`<folder instalasi>\Captures` terpilih bila folder itu dapat ditulis dan bukan Program Files, mis. instalasi di `D:\`; `Pictures\Luke Capture` opsi kedua). Uninstall tidak menghapus screenshot/rekaman pengguna, termasuk yang disimpan di folder instalasi.
- Screenshot TIDAK auto-simpan secara default (`auto_save_screenshots = false`): hasil disalin ke clipboard dan/atau dibuka di editor; file hanya ditulis saat Anda klik Simpan / Simpan Sebagai. Dialog Save As punya filter terpisah Gambar PNG / JPEG / WebP dan nama default `LukeCapture_YYYY-MM-DD_HH-mm-ss`.
- Secara default setiap simpan menampilkan dialog Save As (`always_ask_save_location = true`) yang dibuka di folder terakhir (`last_save_folder`); matikan toggle itu untuk simpan langsung. Folder default adalah folder Pictures Windows (Known Folder, mengikuti pengalihan OneDrive) + `Luke Capture`.
- Bila `config.toml` rusak, aplikasi membuat cadangan `config.toml.bak`, menampilkan error-nya, dan tidak menimpa pengaturan Anda sebelum Anda memilih Reset ke Default secara eksplisit.
- Tema manual di Settings/config: `theme = "system" | "light" | "dark"`.

## FFmpeg opsional

Export MP4 utama (trim/potong/crop/volume/kecepatan) native dan tidak butuh FFmpeg. Luke Capture tidak membundel dan tidak mengunduh FFmpeg; FFmpeg hanya untuk lossless trim/WebM/remux:

1. Unduh FFmpeg dari sumber resmi pilihan Anda.
2. Letakkan `ffmpeg.exe` di folder yang sama dengan `LukeCapture.exe`, atau tambahkan foldernya ke PATH.
3. Buka editor video. Status akan menunjukkan FFmpeg terdeteksi.

Tanpa FFmpeg, aplikasi tidak mengklaim lossless trim; Export MP4 native tetap jalan penuh.

## Catatan Windows lama

- Manifest Per-Monitor DPI Awareness V2 tertanam.
- Static CRT: tidak membutuhkan `VCRUNTIME140.dll`.
- Font sistem dipakai; tidak ada font bundel.
- WGC interop membutuhkan Windows 10 1903/build 18362+. LTSC 2019 memakai DXGI/GDI.
- Toolbar rekam dikecualikan dari capture hanya pada Windows 10 2004/build 19041+.
- Jika OpenGL editor gagal di driver Intel HD lama, screenshot mentah tetap aman dan dapat disalin.

## Lisensi

MIT. Lihat `LICENSE`.

## Unduh v2.0.0-rc9

- [Standalone portable langsung jalan (.exe)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64.exe)
- [Installer Windows per-user tanpa UAC (setup.exe)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64-setup.exe)
- [Portable lengkap (.zip)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64.zip)
- [Portable hemat (.7z)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64.7z)
- [Portable CLI (.tar.gz)](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/LukeCapture-v2.0.0-rc9-windows-x64.tar.gz)
- [Checksum SHA256SUMS](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc9/SHA256SUMS-v2.0.0-rc9.txt)

### Code-signing (jujur)

Binary Luke Capture **belum di-code-sign** (belum ada sertifikat Authenticode), jadi Windows SmartScreen dapat menampilkan "Windows protected your PC". Itu peringatan reputasi untuk binary baru/tanpa tanda tangan, bukan bukti file berbahaya. Bila Anda mengunduh dari halaman rilis resmi di atas dan SHA-256 file cocok dengan `SHA256SUMS` rilis yang sama, klik **More info -> Run anyway** untuk melanjutkan. Jangan jalankan file dari sumber lain. Penandatanganan Authenticode direkomendasikan dan direncanakan untuk rilis stabil `v2.0.0`.

Menjalankan LukeCapture.exe tanpa argumen membuka Control Hub dan menutupnya dengan X menghentikan aplikasi sepenuhnya (default). Mode `--tray` hanya untuk yang mengaktifkan tray/hotkey global. Flag CLI tidak dikenal keluar dengan pesan error di stderr dan kode exit non-zero, tanpa dialog GUI.

</details>
