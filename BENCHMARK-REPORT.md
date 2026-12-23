# Luke Capture — Benchmark Report

## Hasil CI Windows M1

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51239889621

| Metrik | Hasil |
|---|---:|
| `LukeCapture.exe` | 4.316.160 byte / 4,116 MiB |
| SHA-256 exe | `02a097bce9b31c2ad2fd2ecae2e4848bb098cb82cc1acb651a3685f4d1d931a1` |
| Artefak portable | 2.160.598 byte |
| PE subsystem | Windows GUI |
| Manifest | Per-Monitor DPI Awareness V2 tertanam |
| CRT | Statis (`+crt-static`) |
| VCRUNTIME140.dll | Tidak dibutuhkan |
| Smoke test CI | `--list-monitors` lulus |

Dependensi DLL hanya DLL sistem Windows: `api-ms-win-core-synch-l1-2-0.dll`, `api-ms-win-core-winrt-error-l1-1-0.dll`, `api-ms-win-shcore-scaling-l1-1-1.dll`, `bcryptprimitives.dll`, `combase.dll`, `dwmapi.dll`, `dwrite.dll`, `gdi32.dll`, `imm32.dll`, `KERNEL32.dll`, `ntdll.dll`, `ole32.dll`, `oleaut32.dll`, `OPENGL32.dll`, `shell32.dll`, `uiautomationcore.dll`, `user32.dll`, dan `uxtheme.dll`.

Ukuran binary 4,116 MiB berada di bawah target awal 10–25 MB. Font sistem dipakai; `default_fonts` tidak diaktifkan.

## Target runtime

| Metrik | Target |
|---|---:|
| RAM tray idle | 15–40 MB |
| Startup tray | <1 detik di perangkat modern |
| Rekam hemat | 720p 24/30 FPS |

## Menunggu uji fisik Windows 10 LTSC / i3 Gen 2

- RAM idle proses `--tray` setelah 60 detik.
- Waktu startup sampai ikon tray dan hotkey aktif.
- Single-instance dan tidak ada jendela terminal hitam.
- Hotkey area/fullscreen dan menu tray.
- Screenshot PNG/JPEG/WebP dan clipboard.
- DPI scaling 100%, 125%, dan 150%.
- Multi-monitor dan monitor koordinat negatif.
- Editor glow/OpenGL pada Intel HD Graphics lama.
- Glyph font sistem tanpa kotak kosong.
- Screenshot GDI pada Windows 10 LTSC lama.

## Verifikasi kode

- Rust stable 1.100.1 di mesin Flint.
- eframe/egui 0.38.1, MSRV 1.95.
- windows crate 0.101.0, MSRV 1.85.
- Format, check, clippy `-D warnings`, dan 9 unit test lulus di Linux dan Windows CI.
