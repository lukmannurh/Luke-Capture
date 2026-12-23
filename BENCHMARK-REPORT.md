# Luke Capture — Benchmark Report

## v1.0.0-rc1 CI Windows

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51246316321

| Metrik | Hasil |
|---|---:|
| `LukeCapture.exe` | 4.756.480 byte / 4,536 MiB |
| SHA-256 exe run tersebut | `a95f686812457203d0cdfac106b1fdd1327342dfc347dea77438d79e6b681324` |
| ZIP portable run tersebut | 2.411.135 byte |
| SHA-256 ZIP run tersebut | `3180a583c4387016c67dfd2c50703c99ada44d1855b1729fa0349e0a8c285583` |
| PE subsystem | Windows GUI |
| Manifest | Per-Monitor DPI Awareness V2 tertanam |
| CRT | Statis (`+crt-static`), tanpa VCRUNTIME140.dll |
| Unit test | 48 lulus |
| Smoke test CI | `--version`, `--self-check`, `--list-monitors` lulus |

DLL hanya DLL sistem Windows: advapi32, api-ms-win-core-synch-l1-2-0, api-ms-win-core-winrt-error-l1-1-0, api-ms-win-core-winrt-l1-1-0, api-ms-win-shcore-scaling-l1-1-1, bcryptprimitives, combase, d3d11, dwmapi, dwrite, dxgi, gdi32, imm32, KERNEL32, mfplat, mfreadwrite, ntdll, ole32, oleaut32, OPENGL32, shell32, uiautomationcore, user32, uxtheme.

Perbandingan M1 ke RC1: 4,116 MiB -> 4,536 MiB (+0,420 MiB, sekitar +10,2%). Kenaikan berasal dari editor gambar/video, WGC/DXGI, Media Foundation, WASAPI, ikon, dan model/test tambahan. Tetap jauh di bawah target awal 10-25 MB. Tanpa UPX. Profil release: opt-level z, fat LTO, codegen-units 1, panic abort, strip.

## MENUNGGU UJI FISIK Windows 10 LTSC / i3 Gen 2

- RAM idle tray dan startup.
- Hotkey, tray interaktif, single-instance.
- DPI 100%/125%/150%, multi-monitor, koordinat negatif.
- OpenGL/glow Intel HD lama dan glyph font sistem.
- Rekam 720p30 60 detik: CPU, FPS aktual, drop frame, sinkron audio.
- Mikrofon fisik, cabut perangkat, monitor dicabut.
- Pemulihan `.partial.mp4`.
- Editor video dan FFmpeg manual.

Lihat `TESTING-CHECKLIST.md`.

## v1.0.0-rc2 CI Windows

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51275454243

- Exe: 4.772.864 byte / 4,552 MiB
- SHA-256 exe run tersebut: `3cb801aaed5ce363b5763fe42a320e15c189b729acf3ecc07d292ffb2c379a71`
- Unit test: 49 lulus
- Perbaikan RC2: Control Hub, overlay double-buffer, editor/toast pasca-capture, second-instance focus, tray left-click hub, installer per-user tanpa UAC.
- Uji fisik ulang Windows 10 / i3 Gen 2: MENUNGGU.
