# Luke Capture

Luke Capture adalah utilitas desktop native Windows untuk screenshot, screen recording, dan editor ringan. Aplikasi dirancang lokal/offline, tanpa telemetri, tanpa Electron, dan tanpa WebView2.

Status saat ini: **M1 foundation**.

## Fitur M1

- Proses tray Win32 ringan dengan single-instance guard.
- Hotkey global:
  - `Ctrl+Shift+S`: screenshot area.
  - `Ctrl+Shift+F`: screenshot layar penuh.
  - `Ctrl+Shift+R`: mode rekam, implementasi penuh masuk M3.
- Overlay seleksi area Win32/GDI, batal dengan `Esc` atau klik kanan.
- Screenshot GDI untuk kompatibilitas Windows lama.
- Simpan PNG, JPEG, atau WebP.
- Salin screenshot ke clipboard.
- Konfigurasi TOML portable.
- Enumerasi monitor dan jendela untuk fondasi capture berikutnya.
- Mode proses terpisah: `--tray`, `--overlay`, `--fullscreen`, `--editor`, `--record`.
- Editor egui/eframe renderer glow sebagai fondasi M2.

## Build Windows

```powershell
cargo test --all-targets --target x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

Binary hasil build:

```text
target\x86_64-pc-windows-msvc\release\LukeCapture.exe
```

GitHub Actions workflow `.github/workflows/windows.yml` menjalankan format check, check, clippy, test, build release, lalu mengunggah artefak `LukeCapture-windows-x64`.

## Konfigurasi

Salin `config.example.toml` menjadi `config.toml` di samping executable untuk mode portable. Bila folder executable tidak dapat ditulis, aplikasi memakai `%APPDATA%\LukeCapture\config.toml`.

Folder output kosong berarti `Pictures\Luke Capture`.

## Kebutuhan sistem

- Windows 10 atau Windows 11 x64.
- Windows 10 LTSC lama memakai jalur GDI/DXGI karena interop Windows.Graphics.Capture untuk HWND/HMONITOR membutuhkan Windows 10 1903+.
- Editor membutuhkan OpenGL melalui glow. Screenshot dan tray tetap memakai Win32/GDI bila OpenGL gagal.
- Tidak membutuhkan Microsoft Store, Xbox Game Bar, atau WebView2.

## Privasi

- Tidak ada telemetri.
- Tidak ada upload layar.
- Tidak ada unduhan FFmpeg otomatis.
- Log tidak boleh mencatat isi layar atau clipboard.

Lihat `ARCHITECTURE.md` untuk keputusan teknis dan `BENCHMARK-REPORT.md` untuk status pengukuran.
