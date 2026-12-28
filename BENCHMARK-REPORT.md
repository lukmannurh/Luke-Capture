# Luke Capture — Benchmark Report

## v1.0.0-rc1 Windows CI

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51246316321

| Metric | Result |
|---|---:|
| `LukeCapture.exe` | 4,756,480 bytes / 4.536 MiB |
| SHA-256 of that run's exe | `a7f004eb...` (corrected in the RC5 audit; the old value `a95f6868...` is WRONG, do not use) |
| Portable ZIP of that run | old size 2,411,135 bytes was off by 13,423 bytes per the RC5 audit; exact figure awaits release-asset verification, do not use for checksums |
| SHA-256 of that run's ZIP | not re-verified (old value withdrawn) |
| PE subsystem | Windows GUI |
| Manifest | Per-Monitor DPI Awareness V2 embedded |
| CRT | Static (`+crt-static`), no VCRUNTIME140.dll |
| Unit tests | 48 passed |
| CI smoke tests | `--version`, `--self-check`, `--list-monitors` passed |

DLLs are Windows system DLLs only: advapi32, api-ms-win-core-synch-l1-2-0, api-ms-win-core-winrt-error-l1-1-0, api-ms-win-core-winrt-l1-1-0, api-ms-win-shcore-scaling-l1-1-1, bcryptprimitives, combase, d3d11, dwmapi, dwrite, dxgi, gdi32, imm32, KERNEL32, mfplat, mfreadwrite, ntdll, ole32, oleaut32, OPENGL32, shell32, uiautomationcore, user32, uxtheme.

M1 to RC1 comparison: 4.116 MiB -> 4.536 MiB (+0.420 MiB, about +10.2%). The increase comes from the image/video editors, WGC/DXGI, Media Foundation, WASAPI, icons, and additional models/tests. Still far below the initial 10–25 MB target. No UPX. Release profile: opt-level z, fat LTO, codegen-units 1, panic abort, strip.

## AWAITING PHYSICAL TEST — Windows 10 LTSC / i3 Gen 2

- Tray idle RAM and startup.
- Hotkeys, interactive tray, single-instance.
- DPI 100%/125%/150%, multi-monitor, negative coordinates.
- OpenGL/glow on old Intel HD and system-font glyphs.
- Record 720p30 for 60 seconds: CPU, actual FPS, dropped frames, audio sync.
- Physical microphone, device unplug, monitor unplug.
- `.partial.mp4` recovery.
- Video editor and manual FFmpeg.

See `TESTING-CHECKLIST.md`.

## v1.0.0-rc2 Windows CI

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51275454243

- Exe: 4,772,864 bytes / 4.552 MiB
- SHA-256 of that run's exe: `3cb801aaed5ce363b5763fe42a320e15c189b729acf3ecc07d292ffb2c379a71`
- Unit tests: 49 passed
- RC2 fixes: Control Hub, double-buffered overlay, post-capture editor/toast, second-instance focus, tray left-click hub, per-user installer without UAC.
- Physical re-test on Windows 10 / i3 Gen 2: PENDING.

## RC5 audit correction (S4)

- The correct SHA-256 of the `v1.0.0-rc1` exe starts with `a7f004eb...`; the `a95f6868...` value once written in this report was wrong and is withdrawn.
- The recorded portable ZIP sizes for `rc1`/`rc2` were off by 13,423 bytes. Direction and exact figures cannot be verified from the local code tree, so this report no longer presents those numbers as fact; always verify against the official release assets' `SHA256SUMS`.

## v2.0.0-rc6

Real RC6 metrics (exe size, SHA-256, idle RAM/CPU, CI `--check-update` result, shutdown test with 0 processes left, MSI `ProductVersion`, `VS_FIXEDFILEINFO`) are filled in from the RC6 release `windows-latest` CI run — AWAITING CI, not claimed here. Comparison target: RC5 4.74 MiB.

## v2.0.0-rc7

- Exe: 5,164,544 bytes / 4.93 MiB (up 0.10 MiB from RC6).
- CI: 143 unit tests passed, clippy clean; in-place upgrade RC6->RC7 with config intact and 1 uninstall entry; dummy Run key removed on Inno and MSI uninstall; MSI ProductVersion 2.0.0.7.
- Review thumbnail failed on the RC7 CI runner (fixed in RC8).

## v2.0.0-rc8

CI `windows-latest` run 51746501975 (25 Dec 2026), commit 32c4327 + 420px toolbar fix:

- Exe: 5,197,312 bytes = 4.957 MiB (+0.03 MiB from RC7's 4.93 MiB).
- CI exe SHA-256: 501616ca3ffe9cb85755d56620f2abea123c27c384cf658e7eed657caa36a02a (final release hash is in the release assets' SHA256SUMS.txt).
- Windows unit tests: 150 passed, 0 failed (+2 bin tests).
- Review thumbnail: 640x360 Rgb32, 222,438 non-black pixels, PNG 307,899 bytes, no 0xC00D36B4 (video-only and video+audio).
- Trim: frames within the 750ms..2.25s range readable, no errors.
- Shutdown with close_to_tray=false: 0 processes after 0.13 s.
- Tray Working Set 16.58 MiB, Private Bytes 4.67 MiB.
- In-place upgrade RC7 -> RC8: config intact, 1 uninstall entry.
- Fresh install: config.toml contains only `language = "id"`.
Physical test on Windows 10 LTSC / i3 Gen 2: PENDING.

## v2.0.0-rc9

Status: AWAITING PHYSICAL TEST on Windows 10 LTSC / Core i3 Gen 2. Final figures from the official rc9 assets (CI run 51905901787 green, release workflow 51906928882 green).

- Exe: 5,334,528 bytes = 5.087 MiB (+0.130 MiB from rc8's 4.957 MiB).
- Exe SHA-256: de28951b5fce76a7b30b9978ac796bd31a5fa95002da7eb54139a55ff6acae1e (matches the release assets' SHA256SUMS-v2.0.0-rc9.txt).
- rc9 performance changes: egui repaint is not continuous while idle (Hub/Video Editor repaint only periodically when background work exists: update check, level meter, toast, playback, export, unfinished thumbnail/preview); overlay paint no longer clones full-screen background/dimmed/clean buffers on every WM_PAINT; Image/Video Editor textures stay cached and update only when the document/frame changes.

## v2.0.0-rc10

Status: AWAITING PHYSICAL TEST on Windows 10 LTSC / Core i3 Gen 2. Final figures from the official rc10 CI run 52107733315 (green, 27 Dec 2026, commit fa4c22b12d3f0f8a5f8ac71a22364421f7d45bd0): https://github.com/lukmannurh/Luke-Capture/actions/runs/52107733315

- Exe: 5,420,544 bytes = 5.169 MiB (+0.082 MiB from rc9's 5.087 MiB).
- Exe SHA-256 (CI artifact): ab85ed84edc98a3939513dfb17419ebb4538749c14ff9aa183d513dca56e738e (final release hash is in the release assets' SHA256SUMS-v2.0.0-rc10.txt).
- Windows unit tests: 204 passed, 0 failed, 0 ignored (+2 bin tests); clippy -D warnings clean; check-i18n OK.
- Encode ffprobe: 640x360 video-only bit_rate=115349 avg_frame_rate=30/1 nb_frames=90 duration=3.000000; 640x360 video+audio same video stream, AAC 48000 Hz 2ch duration=3.008000 (A/V delta 0.008 s); 1366x768 video+audio bit_rate=22888 avg_frame_rate=30/1 nb_frames=90, A/V delta 0.008 s. Pixel check 1366x768 split pattern: luma top-left=235 bottom-left=235 top-right=16 bottom-right=16 (not diagonal).
- Thumbnail: 640x360 Rgb32 non_black=222438 (96.5%); clip with 0.5 s black head non_black=222789.
- Native export 1366x768 (crop 1166x568, trim+cut, 1.5x): video duration=1.133300 nb_frames=34 bit_rate=22511 avg_frame_rate=30/1; audio duration=1.151979 (AAC priming); audio_out_frames=54400 = expected 54400.
- Shutdown with close_to_tray=false: 0 processes left after 0.12 s. Tray Working Set 16.58 MiB, Private Bytes 4.7 MiB.
- ISCC 0 warnings; in-place upgrade RC9 -> rc10 (Inno and MSI): config intact, 1 uninstall entry, DisplayVersion 2.0.0-rc10; MSI ProductVersion 2.0.10.0; dummy Run key removed on Inno and MSI uninstall; user media survives MSI uninstall.
- 20 CI screenshots captured and visually inspected (Hub light/dark/EN/maximized, Settings, Pre-Record 1366+1024, Overlay loupe, record toolbar, Review, Editor 1366+1024 inline text, swatches, settings toast, Video Editor 1920+1366, update dialog modal without save toast, editor select 1024 with Save fully visible).
- Root-cause fixes measured in unit tests: WSOLA sine RMS 0.353553 in -> 0.353553 (0.5x) / 0.353462 (1.5x) / 0.353373 (2x) out (was +2.5 dB); WSOLA lookahead lag 3840/1280/960 frames at 0.5x/1.5x/2x compensated; editor compact top bar needs 970 px of 972 px available at 1024x768 (was 992 px, Save clipped); effective stride 1366x768 NV12 pitch 1376 / RGB32 pitch 5472 derived from buffer length.

## v2.0.0-rc11

Status: AWAITING RELEASE BINARY — no rc11 figures exist yet. Every value below is filled in from the official rc11 `windows-latest` CI run and release assets after the tag is built; nothing here is estimated or carried over from rc10. Comparison baseline: rc10 exe 5,420,544 bytes = 5.169 MiB.

- CI run: AWAITING (link + commit SHA).
- Exe: AWAITING bytes = AWAITING MiB (delta vs rc10 5.169 MiB: AWAITING).
- Exe SHA-256 (CI artifact): AWAITING (final release hash will be in the release assets' SHA256SUMS-v2.0.0-rc11.txt).
- Windows unit tests: AWAITING passed / failed / ignored; clippy -D warnings: AWAITING; check-i18n: AWAITING.
- Encode ffprobe 640x360 (video-only and video+audio): bit_rate / avg_frame_rate / nb_frames / duration / A/V delta AWAITING. Encode ffprobe 1366x768: AWAITING. Note: synthetic content is highly compressible, so bit_rate is expected far below the 6–12 Mbps desktop-text target; the CI floor only catches a collapsed rate control.
- Native export duration vs ±2% tolerance: AWAITING per speed covered by the CLI test path.
- Shutdown with close_to_tray=false: AWAITING s. Tray Working Set / Private Bytes: AWAITING MiB.
- ISCC warnings: AWAITING (gate: 0). Interactive-wizard clean install `{app}\Captures` present after wizard: AWAITING. In-place upgrade rc10 -> rc11 (Inno and MSI): AWAITING; MSI ProductVersion expected 2.0.11.0, final-version simulation 2.0.0 -> 2.0.99.0: AWAITING.
- CI screenshots: 27 mandatory shots expected (20 existing + 7 new RC11), visually inspected: AWAITING.
- Physical test on Windows 10 LTSC / Core i3 Gen 2: PENDING (see TESTING-CHECKLIST.md RC11 regression).
