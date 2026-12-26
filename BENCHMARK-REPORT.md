# Luke Capture — Benchmark Report

## v1.0.0-rc1 CI Windows

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51246316321

| Metrik | Hasil |
|---|---:|
| `LukeCapture.exe` | 4.756.480 byte / 4,536 MiB |
| SHA-256 exe run tersebut | `a7f004eb...` (dikoreksi audit RC5; nilai lama `a95f6868...` SALAH, jangan dipakai) |
| ZIP portable run tersebut | ukuran lama 2.411.135 byte meleset 13.423 byte menurut audit RC5; angka pasti menunggu verifikasi aset rilis, jangan dipakai untuk checksum |
| SHA-256 ZIP run tersebut | tidak terverifikasi ulang (nilai lama dicabut) |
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

## Koreksi audit RC5 (S4)

- SHA-256 exe `v1.0.0-rc1` yang benar berawalan `a7f004eb...`; nilai
  `a95f6868...` yang pernah tertulis di laporan ini salah dan dicabut.
- Ukuran ZIP portable `rc1`/`rc2` yang pernah dicatat meleset 13.423
  byte. Arah dan angka pasti tidak dapat diverifikasi dari pohon kode
  lokal, jadi laporan ini tidak lagi menyajikan angka itu sebagai
  fakta; verifikasi selalu terhadap `SHA256SUMS` aset rilis resmi.

## v2.0.0-rc6

Metrik nyata RC6 (ukuran exe, SHA-256, RAM/CPU idle, hasil
`--check-update` CI, uji shutdown 0 proses tersisa, MSI
`ProductVersion`, `VS_FIXEDFILEINFO`) diisi dari run CI
`windows-latest` rilis RC6 — MENUNGGU CI, belum diklaim di sini.
Target pembanding: RC5 4,74 MiB.


## v2.0.0-rc7

- Exe: 5.164.544 byte / 4,93 MiB (naik 0,10 MiB dari RC6).
- CI: 143 unit test lulus, clippy bersih; upgrade in-place
  RC6->RC7 config utuh 1 entri uninstall; dummy Run key hilang
  saat uninstall Inno dan MSI; MSI ProductVersion 2.0.0.7.
- Thumbnail Review gagal di runner CI RC7 (diperbaiki RC8).

## v2.0.0-rc8

CI `windows-latest` run 51746501975 (25 Des 2026), commit
32c4327 + perbaikan toolbar 420px:

- Exe: 5.197.312 byte = 4,957 MiB (+0,03 MiB dari RC7 4,93 MiB).
- SHA-256 exe CI: 501616ca3ffe9cb85755d56620f2abea123c27c384cf658e7eed657caa36a02a
  (hash rilis final ada di SHA256SUMS.txt aset rilis).
- Unit test Windows: 150 lulus, 0 gagal (+2 test bin).
- Thumbnail Review: 640x360 Rgb32, 222.438 piksel non-hitam,
  PNG 307.899 byte, tanpa 0xC00D36B4 (video-only dan video+audio).
- Trim: frame di dalam rentang 750ms..2,25s terbaca, tanpa error.
- Shutdown close_to_tray=false: 0 proses setelah 0,13 dtk.
- Tray Working Set 16,58 MiB, Private Bytes 4,67 MiB.
- In-place upgrade RC7 -> RC8: config utuh, 1 entri uninstall.
- Fresh install: config.toml hanya `language = "id"`.
Uji fisik Windows 10 LTSC / i3 Gen 2: MENUNGGU.

## v2.0.0-rc9

Status: MENUNGGU UJI FISIK Windows 10 LTSC / Core i3 Gen 2.
Angka final diisi koordinator rilis dari aset resmi rc9;
placeholder di bawah BUKAN angka rilis dan jangan dipakai
untuk checksum.

- Exe: PLACEHOLDER — ukuran byte/MiB final menyusul koordinator
  (pembanding rc8: 4,957 MiB menurut master prompt rc9).
- SHA-256 exe: PLACEHOLDER — menyusul `SHA256SUMS` aset rilis
  final rc9.
- Perubahan performa rc9: repaint egui tidak continuous saat
  idle (Hub/Video Editor hanya repaint berkala saat ada kerja
  latar: cek update, meter level, toast, playback, export,
  thumbnail/preview belum selesai); paint overlay tidak lagi
  meng-clone buffer background/dimmed/clean layar-penuh tiap
  WM_PAINT; tekstur Editor Gambar/Video tetap di-cache dan
  hanya diperbarui saat dokumen/frame berubah.
