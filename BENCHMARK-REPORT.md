# Luke Capture: Benchmark Report

Sections are newest first. A section records only what was measured for
that version; outstanding physical-test items are named as such and are
never presented as results.

## v2.0.0-rc15

- Source version 2.0.0-rc.15 on main. Latest published pre-release remains v2.0.0-rc14.
- Wine hardware test on the Flint VM: binary 5.3 MB, self-check 7.89 s, fullscreen capture to editor 4.44 s, 1366x768 H.264 plus AAC encode 14.88 s for a 3 s clip under a shared 1.5 CPU quota with no GPU.
- Physical test on Windows 10 LTSC with a Core i3 Gen 2 remains outstanding. Native microphone, speaker, GPU, and Media Foundation mux results still need that machine.
- Audit-fix round (31 Dec 2026): updater streaming/allowlist/JSON parsing, config UTF-16/atomic-save, CLI exact arity, i18n checker probes, installer mutex/Run ownership, and PE hardening link flags with CI header verification. No new performance figures are claimed for these changes; they are correctness and security fixes, measured by the test suite and CI gates, not by this report.

## Wine hardware test, 31 Dec 2026

The rc14 binary ran on a Linux VM through Wine 12.0-rc2 with local
patches and supporting services. The VM had a shared quota of 1.5 CPU,
8 GB RAM, no real GPU, and no real sound device. Software GPU
(lavapipe) and virtual audio (PipeWire) were used. The binary was
5.3 MB.

Proven in Wine:

- Suite: 144 of 165 scenarios passed. The other 21 were correct
  argument rejections, GUI combinations that stayed alive, and invalid
  delay values rejected by the test wrapper. The app now rejects an
  invalid delay itself.
- Two monitors, with per-monitor DPI 96 and 144.
- Balloon toast text, after a local Wine explorer patch. The app
  deleted its tray icon after 900 ms, before the shell showed the
  balloon. The icon now stays alive for 6 seconds.
- Check update against the real GitHub API: exit 0, already on the
  latest version.
- Tray dock, PrintScreen hotkey, DPI 125% and 150%, virtual speaker
  and microphone, recording with H.264 video and AAC audio, and the
  video editor.
- Encode at 1366x768: 14.88 seconds for a 3.03 second video, with no
  real GPU. Software encode on this VM is about 5 times slower than
  real time. Bound to 1 CPU it took 15.41 seconds.
- Record peak memory was 653.9 MB, including Wine and its services.
  That number is larger than native Windows memory use.

Not proven by this test: a real microphone and speaker, a real GPU
with WGC and DXGI capture, the Microsoft Media Foundation muxer, and
performance on the target laptop. The physical test on Windows 10 LTSC
with a Core i3 Gen 2 remains required. This build is not final.

## v2.0.0-rc14

- CI `windows-latest` run `52756331401` on `e27cd64`: format check, i18n wrapper
  check, `cargo check`, `clippy -D warnings`, 263 unit tests and 4 integration
  tests (all passed), Inno installer, MSI, in-place upgrade, and 27 mandatory UI
  screenshots.
- Exe: 5,537,280 bytes / 5.28 MiB. Tray process after 60 s idle: Working Set
  16.74 MiB, Private Bytes 4.71 MiB.
- ISCC 0 warnings. MSI `ProductVersion` 2.0.14.0. In-place upgrade RC10
  (2.0.0.10) to rc14: config intact, one Apps and features entry, user files
  intact, no Startup entry, no Scheduled Task, no Service.
- UI changes in rc14: crop cuts the preview outside crop mode; transport buttons
  are 46 px circles; toolbar buttons are pills; the slider handle is a circle on
  a 5 px rail; the Review window is player-style with a single `Saved:` line;
  preview decode is sequential with a 33 ms gate and a 1280 px downscale; split
  points are drawn as a 16 px slot with two amber edges; removed ranges are
  drawn as a dark hatched hole.
- Pixel check of the CI split-segment screenshot: the slot at the split spans 16
  columns of track background between two amber edges. The two clips read as
  separate clips.
- Not verified: preview smoothness on Intel HD 3000, the crop frame while crop
  mode is active, and toolbar text at 125% scaling. These stay in
  `TESTING-CHECKLIST.md` for the physical test.
- Builds are not code-signed.

## v2.0.0-rc13

- CI `windows-latest` run `52739250896` on `235f0da`: format check, i18n string
  check, `cargo check`, `clippy -D warnings`, 263 unit tests and 4 integration
  tests (all passed), MSI and Inno Setup installers, in-place upgrade.
- MSI `ProductVersion` derived from the Cargo version: `2.0.13.0`.
- Upgrade path exercised on CI: MSI RC10 (2.0.0.10) to 2.0.0-rc13 (2.0.13.0),
  one entry in Apps & features, user files intact, `Run\LukeCapture` value
  preserved, no Startup entry, no Scheduled Task, no Service.
- MSI uninstall removes its own `Run\LukeCapture` value and keeps user media.
- Builds are not code-signed. Physical test on Windows 10 LTSC (Core i3 Gen 2)
  remains the open item in `TESTING-CHECKLIST.md`.

## v2.0.0-rc12

- CI `windows-latest` run `52694518469` on `4599933`: format check, i18n string
  check, `cargo check`, `clippy -D warnings`, 240 tests (all passed), MSI and
  Inno Setup installers, in-place upgrade from v2.0.0-rc11 with config intact
  and one entry in Apps & features.
- Exe SHA-256 (release asset): 1ed373cef7de320fd42654ccd964d8bb38f37957d087ef13153089f426497374
  (matches SHA256SUMS-v2.0.0-rc12.txt; re-downloaded and re-hashed locally).
- Portable exe: 5,522,944 bytes, `PE32+ executable (GUI) x86-64`.
- Release assets: setup.exe, portable exe, zip, 7z, tar.gz, msi, SHA256SUMS.
- Binary is not code-signed. Physical hardware test on Windows 10 LTSC with a
  Core i3 Gen 2 is still outstanding.

## v2.0.0-rc11

Status: physical test on Windows 10 LTSC / Core i3 Gen 2 still outstanding. Final figures from the official rc11 CI run 52252610836 (green, 28 Dec 2026, commit f1f78a8b6e91bd669985dd054b309f7c40cc73a9, merged via PR #1 as edcb9caac78f8317e01aff0e452dc60c73ffc9a6): https://github.com/lukmannurh/Luke-Capture/actions/runs/52252610836: release workflow 52256001012 green.

- Exe: 5,511,680 bytes = 5.256 MiB (+91,136 bytes / +0.087 MiB from rc10's 5.169 MiB).
- Exe SHA-256 (release asset): b672027888aa33c6c1d9047165738d65c3a86442a486e7a14364dcd998538f74 (matches SHA256SUMS-v2.0.0-rc11.txt).
- Windows unit tests: 220 passed, 0 failed (+2 bin tests); clippy -D warnings clean; check-i18n OK including --self-test probe P4.
- Encode ffprobe: 640x360 video-only bit_rate=115349 avg_frame_rate=30/1 nb_frames=90 duration=3.000000; 640x360 video+audio same video stream, AAC 48000 Hz 2ch duration=3.008000 (A/V delta 0.008 s); 1366x768 video+audio bit_rate=22888 avg_frame_rate=30/1 nb_frames=90, A/V delta 0.008 s. Synthetic content is highly compressible, so these bit_rates are far below the 6-12 Mbps desktop-text target; the CI floor only catches a collapsed rate control. Real desktop bitrate must be measured in the physical test (log line `mp4-writer readback`).
- Native export speeds (trim+cut+crop, expected 1.7 s source): 0.5x video duration=3.366667 (expected 3.4), 1.5x 1.133300 (expected 1.133333), 2.0x 0.866633 (expected 0.85): all within +-2%; audio within -40/+50 ms of video.
- Shutdown with close_to_tray=false: 0 processes left after 0.12 s. Tray Working Set 16.75 MiB, Private Bytes 4.71 MiB.
- ISCC 0 warnings. Interactive-wizard clean install: `{app}\Captures` present after wizard finished (7 Enter), config points at Captures, Captures survives uninstall, no uninstall entry left. In-place upgrade rc10 -> rc11 (Inno and MSI): config intact, 1 uninstall entry; MSI ProductVersion 2.0.11.0; final-version simulation 2.0.0 -> 2.0.99.0 verified in CI.
- 27 CI screenshots captured and visually inspected (20 existing + Hub Edit Video (File), Editor Select+Delete Object, inline text transparent, color picker HSV+#HEX, Video Editor Split segment selected, Review single Saved line, record toolbar without clipped text). Two visual defects found and fixed pre-release: installer media page "List index out of bounds (1)" (CheckListBox.Items mutation) and toolbar timer/status-dot overlap.
- Physical test on Windows 10 LTSC / Core i3 Gen 2: PENDING (see TESTING-CHECKLIST.md RC11 regression).

## v2.0.0-rc10

Status: physical test on Windows 10 LTSC / Core i3 Gen 2 still outstanding. Final figures from the official rc10 CI run 52107733315 (green, 27 Dec 2026, commit fa4c22b12d3f0f8a5f8ac71a22364421f7d45bd0): https://github.com/lukmannurh/Luke-Capture/actions/runs/52107733315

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

## v2.0.0-rc9

Status: physical test on Windows 10 LTSC / Core i3 Gen 2 still outstanding. Final figures from the official rc9 assets (CI run 51905901787 green, release workflow 51906928882 green).

- Exe: 5,334,528 bytes = 5.087 MiB (+0.130 MiB from rc8's 4.957 MiB).
- Exe SHA-256: de28951b5fce76a7b30b9978ac796bd31a5fa95002da7eb54139a55ff6acae1e (matches the release assets' SHA256SUMS-v2.0.0-rc9.txt).
- rc9 performance changes: egui repaint is not continuous while idle (Hub/Video Editor repaint only periodically when background work exists: update check, level meter, toast, playback, export, unfinished thumbnail/preview); overlay paint no longer clones full-screen background/dimmed/clean buffers on every WM_PAINT; Image/Video Editor textures stay cached and update only when the document/frame changes.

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

## v2.0.0-rc7

- Exe: 5,164,544 bytes / 4.93 MiB (up 0.10 MiB from RC6).
- CI: 143 unit tests passed, clippy clean; in-place upgrade RC6->RC7 with config intact and 1 uninstall entry; dummy Run key removed on Inno and MSI uninstall; MSI ProductVersion 2.0.0.7.
- Review thumbnail failed on the RC7 CI runner (fixed in RC8).

## v2.0.0-rc6

Real RC6 metrics (exe size, SHA-256, idle RAM/CPU, CI `--check-update` result, shutdown test with 0 processes left, MSI `ProductVersion`, `VS_FIXEDFILEINFO`) were not recorded in this report and are not claimed here. Comparison target: RC5 4.74 MiB.

## RC5 audit correction (S4)

- The correct SHA-256 of the `v1.0.0-rc1` exe starts with `a7f004eb...`; the `a95f6868...` value once written in this report was wrong and is withdrawn.
- The recorded portable ZIP sizes for `rc1`/`rc2` were off by 13,423 bytes. Direction and exact figures cannot be verified from the local code tree, so this report no longer presents those numbers as fact; always verify against the official release assets' `SHA256SUMS`.

## v1.0.0-rc2 Windows CI

Run: https://github.com/lukmannurh/Luke-Capture/actions/runs/51275454243

- Exe: 4,772,864 bytes / 4.552 MiB
- SHA-256 of that run's exe: `3cb801aaed5ce363b5763fe42a320e15c189b729acf3ecc07d292ffb2c379a71`
- Unit tests: 49 passed
- RC2 fixes: Control Hub, double-buffered overlay, post-capture editor/toast, second-instance focus, tray left-click hub, per-user installer without UAC.
- Physical re-test on Windows 10 / i3 Gen 2: PENDING.

## Physical test still outstanding: Windows 10 LTSC / i3 Gen 2

- Tray idle RAM and startup.
- Hotkeys, interactive tray, single-instance.
- DPI 100%/125%/150%, multi-monitor, negative coordinates.
- OpenGL/glow on old Intel HD and system-font glyphs.
- Record 720p30 for 60 seconds: CPU, actual FPS, dropped frames, audio sync.
- Physical microphone, device unplug, monitor unplug.
- `.partial.mp4` recovery.
- Video editor and manual FFmpeg.

See `TESTING-CHECKLIST.md`.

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

M1 to RC1 comparison: 4.116 MiB -> 4.536 MiB (+0.420 MiB, about +10.2%). The increase comes from the image/video editors, WGC/DXGI, Media Foundation, WASAPI, icons, and additional models/tests. Still far below the initial 10 to 25 MB target. No UPX. Release profile: opt-level z, fat LTO, codegen-units 1, panic abort, strip.
