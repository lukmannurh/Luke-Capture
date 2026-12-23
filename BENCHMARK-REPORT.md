# Luke Capture — Benchmark Report

Status: belum ada binary Windows yang diukur. Angka target bukan hasil benchmark.

## Target

| Metrik | Target |
|---|---:|
| Binary inti | 10–25 MB |
| RAM tray idle | 15–40 MB |
| Startup tray | <1 detik di perangkat modern |
| Rekam hemat | 720p 24/30 FPS |

## Hasil M1 lokal Linux

- Rust stable 1.100.1.
- eframe/egui 0.38.1 terverifikasi dari crates.io, MSRV 1.95.
- windows crate 0.101.0 terverifikasi dari crates.io, MSRV 1.85.
- `cargo test --all-targets`: 9 test lulus.
- `cargo check --all-targets --target x86_64-pc-windows-msvc`: lulus.
- `cargo clippy --all-targets -- -D warnings`: lulus.
- `cargo clippy --all-targets --target x86_64-pc-windows-msvc -- -D warnings`: lulus.
- Build release `.exe` belum dijalankan karena mesin Flint Linux tidak memiliki linker MSVC/Windows SDK.
- GitHub Actions Windows disiapkan untuk menghasilkan artefak asli.

## Yang wajib diukur setelah artefak CI tersedia

1. Ukuran `LukeCapture.exe`.
2. RAM proses `--tray` setelah 60 detik idle.
3. Waktu startup sampai ikon tray dan hotkey aktif.
4. Screenshot area dan fullscreen pada skala 100%, 125%, 150%.
5. Perilaku overlay pada multi-monitor dan monitor dengan koordinat negatif.
6. Clipboard PNG/DIB di Paint, Word, browser, dan aplikasi chat.
7. Editor glow pada Intel HD Graphics 2000/3000.
8. Fallback pesan error bila OpenGL gagal.
9. Screenshot GDI pada Windows 10 LTSC lama.
