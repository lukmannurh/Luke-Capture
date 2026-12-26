# Luke Capture v2.0.0-rc9 — Checklist Uji Fisik

Status: MENUNGGU UJI FISIK Windows 10 LTSC / Core i3 Gen 2 (rc9 belum diuji di perangkat fisik; CI hijau bukan bukti fisik).

Target: Windows 10 LTSC, Intel Core i3 Gen 2, RAM 8 GB. Catat hasil dan screenshot bila gagal.

## A. Paket dan tray
- [ ] Verifikasi SHA-256 ZIP dan `LukeCapture.exe` dengan `Get-FileHash`.
- [ ] Jalankan exe: tidak ada terminal hitam, ikon tray muncul <1 detik.
- [ ] Jalankan lagi: tidak ada proses tray ganda.
- [ ] Diamkan 60 detik: catat RAM idle Task Manager (target 15-40 MB).
- [ ] Menu tray terbuka; Recent Captures benar.

## B. Screenshot
- [ ] Ctrl+Shift+S: loupe, dimensi, snap, Esc batal.
- [ ] Ctrl+Shift+F, monitor tertentu, jendela tertentu.
- [ ] PNG/JPEG/WebP terbuka; paste clipboard ke Paint/browser.
- [ ] Scaling 100%, 125%, 150%: seleksi tepat, tidak bergeser.
- [ ] Multi-monitor/koordinat negatif bila tersedia.
- [ ] Kursor tampil/hilang sesuai konfigurasi; timer tunda bekerja.

## C. Editor gambar
- [ ] Editor terbuka di Intel HD lama; tidak ada glyph kotak.
- [ ] Panah/garis/persegi/lingkaran/pen/highlighter/teks/nomor.
- [ ] Blur dan pixelate benar-benar menutup data sensitif.
- [ ] Pilih/pindah/ubah warna/tebal/hapus objek; Ctrl+Z/Ctrl+Y.
- [ ] Crop, rotate, flip, skala, padding; export PNG/JPEG/WebP dan Salin.

## D. Rekam
- [ ] Ctrl+Shift+R mulai; toolbar Pause/Stop/Buang/Mic/Suara bekerja.
- [ ] Rekam Hemat 720p30 selama 60 detik: catat CPU, FPS, drop frame.
- [ ] Suara sistem dan mikrofon sinkron; mute/gain benar.
- [ ] Cabut mikrofon saat rekam: tidak crash, stream sunyi.
- [ ] Stop menghasilkan MP4 dapat diputar; file partial hilang.
- [ ] Buat/kill proses saat rekam: pemulihan `.partial.mp4` ditawarkan jujur.
- [ ] Toolbar tidak ikut terekam bila Windows >=2004; catat perilaku LTSC lama.

## E. Editor video dan FFmpeg
- [ ] Buka MP4 dari Recent Captures; preview/play/pause/scrub/frame step.
- [ ] Trim, potong tengah, crop, mute/volume, speed; export MP4.
- [ ] Tanpa FFmpeg: pesan jujur, tidak ada klaim lossless.
- [ ] Tambahkan `ffmpeg.exe` manual: lossless trim, GIF, WebM, remux.
- [ ] Batalkan export: child process bersih, file sumber utuh.

## F. Ketahanan
- [ ] Folder output read-only/disk penuh: error jelas, tidak panic.
- [ ] Monitor dicabut saat rekam: tidak crash.
- [ ] `LukeCapture.exe --version` dan `--self-check` dari terminal.

## RC2 regression
- [ ] Buka standalone .exe: Control Hub muncul, bukan diam di tray.
- [ ] Klik shortcut kedua kali: Control Hub yang sama difokuskan.
- [ ] Klik kiri tray: Control Hub; klik kanan: menu lengkap.
- [ ] Drag overlay: tidak ada jejak/ghosting, satu border dan satu label.
- [ ] Lepas drag: editor muncul dan toast tersimpan terlihat.
- [ ] Setup.exe: tanpa UAC, terpasang di %LOCALAPPDATA%, shortcut Start Menu per-user, desktop tidak tercentang default.
