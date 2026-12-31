# Luke Capture: Architecture Decision Record (M0)

Status: initial decision document (M0) + implementation status; the module structure below follows the actual RC11 code tree.
Audit date: 23 December 2026.
The name "Luke Capture" is still provisional.

## 1. Flint environment audit results

Flint's current work machine is Linux x86_64, not Windows.

| Item | Result |
|---|---|
| OS | Linux x86_64 |
| Visible CPU | 4 vCPU |
| RAM | 7.8 GiB |
| Free home disk | about 137 GiB |
| Git | 2.43.0 |
| FFmpeg | 9.1, for Linux media testing only |
| Clang/GCC | available |
| rustc/cargo/rustup | not installed yet |
| MSVC target | not available yet |
| Windows SDK | not available yet |
| MinGW-w64 | not available yet |
| Wine | not available yet |
| winget | not available on Linux |
| cargo-bloat | not available yet |

Consequences:

1. Core code and unit tests can be developed on Linux.
2. Building the `.exe` requires the Rust toolchain and a Windows linker.
3. Valid testing of tray, hotkeys, WGC, DXGI, GDI, WASAPI, Media Foundation, DPI, and multi-monitor requires real Windows.
4. Lukman's Intel Core i3 Gen 2 benchmark machine is the final test target, not the ideal primary build machine.

Relevant skills already available:

- `antislop`, `antislop-ui`, `antislop-code`, `antislop-human`
- `frontend-design`
- `ui-ux-pro-max`
- `security-audit`
- `unslop`

No dedicated native Windows Rust skill is installed.

## 2. Recommended final stack decision

### Language and target

- Rust stable.
- Primary release target: `x86_64-pc-windows-msvc`.
- Official builds run on Windows or Windows CI so the linker, Windows SDK, resource compiler, and API testing match the target.
- Cross-compiling from Linux is only a fallback path for compile checks, not proof the app runs correctly on Windows.

Why MSVC:

- Best aligned with the Windows SDK and Media Foundation.
- Avoids MinGW ABI/linker differences in COM and WinRT.
- The binary needs no extra MinGW runtime.
- `.rc` resources, DPI manifest, icon, and version info are more straightforward.

### UI

Choice: **egui + eframe, glow/OpenGL renderer**.

Initial configuration:

```toml
eframe = { version = "0.38", default-features = false, features = ["glow", "default_fonts", "accesskit"] }
```

Exact versions are locked in `Cargo.lock` once the toolchain is available. The `wgpu`, `wayland`, and `x11` features are not enabled for the Windows build.

Reasons:

- The vector annotation canvas is easy to control directly.
- No WebView2 required.
- The glow renderer is lighter than wgpu for a 2D utility.
- Immediate mode fits overlay, editor, timeline, and dense controls.
- Accessibility is retained via AccessKit.

Risks:

- Old Intel iGPU and OpenGL drivers may cause problems.
- An always-alive egui in the tray could exceed the idle RAM target.
- Bundled fonts increase binary size.

Architectural mitigations:

- One binary, several process modes:
  - `--tray`: small Win32-based resident process, creates no egui/OpenGL context.
  - `--overlay`: selection overlay process, lives only during area selection.
  - `--editor <file>`: image/video editor process, lives only while the editor is open.
  - `--record`: recording process and floating toolbar.
  - no arguments: opens the Control Hub; the X button closes fully by default (`close_to_tray = false`, RC6). Tray mode only if the user enables that toggle or runs `--tray`.
- The tray process holds only the tray icon, hotkeys, configuration, and the Win32 message loop.
- Editor and overlay are child processes of the same binary. From the user's side this is not a separate application.
- If OpenGL fails, overlay and toolbar use a simple Win32/GDI path. The editor shows a clear recovery message and still offers export of the screenshot without annotations.
- Windows system fonts are used where possible. Bundled fonts are kept only if testing shows real glyph problems.

### Rejected UI alternatives

| Option | Decision | Reason |
|---|---|---|
| iced | Rejected | Its main wgpu renderer is heavier for the old-iGPU target; canvas and overlay need more custom work. |
| Slint | Rejected | The software renderer is attractive, but its license and declarative UI model fit a free-form vector editor and low-level Win32 overlay less well. |
| Tauri/WebView2 | Rejected | Conflicts with the LTSC and idle-RAM targets. |
| Pure Win32 for all UI | Rejected as main UI | Lightest, but a vector editor, timeline, zoom/pan, and accessibility would be far slower to build and maintain. Win32 is still used for tray, hotkeys, emergency overlay, and toolbar. |

## 3. Process and module architecture

```text
LukeCapture.exe --tray
  - tray icon + menu
  - global hotkey
  - config watcher
  - spawn --overlay
  - spawn --editor
  - spawn --record

--overlay
  - monitor/window enumeration
  - region selection
  - capture backend
  - clipboard / save / send to editor

--record
  - capture thread
  - WASAPI audio thread
  - bounded frame queue
  - Media Foundation encoder thread
  - Win32 floating toolbar

--editor
  - egui image editor
  - egui video editor + Media Foundation / optional FFmpeg
```

Rust modules (actual current code-tree structure):

```text
src/
  main.rs            (CLI validation, headless modes, Windows delegation)
  lib.rs
  config.rs          (TOML config, K1 .bak, ID/EN language, hotkey parser,
                      Pictures Known Folder)
  paths.rs           (file-name sanitization, Save As filters, MAX_PATH limit)
  logging.rs         (rotating local log)
  self_check.rs
  updater.rs         (GitHub Releases, WinHTTP, SHA-256, proxy fallback)
  utils.rs
  geometry.rs
  handoff.rs
  image_buffer.rs
  telemetry.rs
  device_profile.rs  (adaptive device profile: recommends, never hard-locks)
  app/
    mod.rs           (shared hotkey/zoom marker definitions)
    windows.rs       (Hub, tray, overlay, Settings, native dialogs)
    record.rs        (pre-record, recording toolbar, recording session)
  capture/
    mod.rs           (backend fallback policy)
    windows.rs       (WGC -> DXGI -> GDI)
  audio/
    mod.rs           (PCM/mix/resample)
    windows.rs       (WASAPI loopback + microphone)
  encode/
    mod.rs           (FFmpeg arguments, presets, NV12)
    windows.rs       (Media Foundation IMFSinkWriter/Source Reader)
  editor_image/
    mod.rs           (document model + operations)
    windows_ui.rs    (egui image-editor UI)
  editor_video/
    mod.rs           (trim/operation model)
    windows_reader.rs (Media Foundation Source Reader preview)
    windows_export.rs (native Media Foundation MP4 export, no FFmpeg)
    windows_audio_preview.rs (WASAPI audio preview for the video editor)
    gif.rs           (GIF export via optional FFmpeg)
    windows_ui.rs    (egui video-editor UI)
build.rs             (generates .rc VERSIONINFO + manifest from Cargo version)
packaging/           (LukeCapture.iss Inno Setup, LukeCapture.wxs WiX/MSI)
```

Windows-specific code is isolated with `#[cfg(windows)]`. Pure logic such as coordinates, undo/redo, file-name sanitization, presets, and the FFmpeg argument builder remains testable on Linux.

## 4. DPI and coordinates

- The app manifest uses Per-Monitor DPI Awareness V2.
- All capture coordinates are stored in physical virtual-desktop pixels.
- Conversion to logical coordinates happens only at the UI boundary.
- Each monitor is recorded as:
  - physical rectangle,
  - work rectangle,
  - DPI X/Y,
  - scale,
  - primary flag,
  - device name.
- A region spanning two monitors with different scales is still computed in physical space.
- The overlay is created per monitor, or as one virtual-desktop window tested specifically at 100%, 125%, and 150% scale combinations.

## 5. Capture fallback matrix

| Priority | Backend | Requirement | Use | Fallback on failure |
|---|---|---|---|---|
| 1 | Windows.Graphics.Capture | Windows 10 1903+ for `CreateForWindow`/`CreateForMonitor` | Monitor and window, D3D11 frames | DXGI |
| 2 | DXGI Desktop Duplication | D3D11 and a driver supporting output duplication | Monitor, high performance | GDI |
| 3 | GDI BitBlt | Nearly all desktop Windows | Screenshot and emergency recording | Human-readable error |

Important notes:

- WGC itself was introduced earlier, but Win32 interop for HWND/HMONITOR requires Windows 10 1903.
- Windows 10 LTSC 2019, based on version 1809, cannot use that WGC interop path. DXGI/GDI are the main paths there.
- WGC may show a yellow border on Windows 10. Border removal depends on the Windows version and capture permission; the app must not promise the border disappears on every system.
- `WDA_EXCLUDEFROMCAPTURE` is supported only from Windows 10 version 2004. On older versions the toolbar may appear as a black box or stay visible depending on the backend.
- Capturing a specific window works best via WGC. DXGI and GDI essentially capture the desktop/monitor and crop the window rectangle, so a window covered by another window cannot be magically restored.

## 6. Encoding and crash safety

### Main path

- Windows Media Foundation `IMFSinkWriter`.
- MP4 output, H.264 + AAC.
- NV12 video input.
- Hardware transform enabled when available.
- D3D11 device manager used so GPU frames do not always come down to CPU.
- Built-in Windows software H.264 fallback when no hardware encoder is available.

### Crash-safe limits

A regular MP4 needs finalization. `IMFSinkWriter` must not be assumed to produce crash-resistant fragmented MP4 on every Windows.

Honest strategy:

1. Record to a temporary `.partial.mp4` file.
2. Flush periodically as far as the API allows.
3. On normal stop, call `Finalize`, verify the file, then atomically rename to the final name.
4. If the process dies before finalization, the app offers partial-file recovery, but does not guarantee every player can open it.
5. If FFmpeg is available, a strong crash-safe mode can use fragmented MP4 or temporary MKV, then remux stream-copy.
6. Periodic segmentation can be considered after M3 if testing shows Media Foundation partial files cannot be recovered.

So "full crash safety without FFmpeg" is a test target, not an M0 claim.

### Audio

- WASAPI loopback for system audio.
- WASAPI capture for the microphone.
- Resample and mix to float/stereo PCM before AAC.
- Separate gain and mute.
- A lost device is handled as a temporary silent stream, not a crash.
- Timestamps use the same monotonic clock as video.

## 7. Threading and backpressure

- The UI thread does no heavy encode or capture work.
- The capture thread produces timestamped frames.
- The audio thread produces timestamped PCM blocks.
- The encoder thread is the sole owner of `IMFSinkWriter`.
- The frame channel is bounded, e.g. 3 to 5 frames.
- If the encoder falls behind:
  - the oldest unprocessed video frame may be dropped,
  - the next frame's timestamp is preserved,
  - drop statistics are updated,
  - audio is not dropped carelessly, as that breaks sync.
- Textures and buffers are reused via a small pool.
- Encoder dimensions are always even. An odd region is cropped or padded by one pixel per preset, and that choice is recorded in session metadata.

## 8. Image editor

Non-destructive document model:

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

Vector objects:

- line,
- arrow,
- rectangle,
- circle/ellipse,
- freehand pen,
- highlighter,
- text,
- step number,
- blur region,
- pixelate region.

Blur and pixelate are stored as region objects. On export, the effect is applied from the base image so it can be moved before export.

Export:

- PNG via a fast PNG encoder.
- JPEG with adjustable quality.
- WebP lossless/lossy.
- Clipboard uses the Windows bitmap format and PNG where the target app supports it.

Image crates are chosen after binary-size testing. Avoid the `image` crate with all formats enabled.

## 9. Video editor

Initial stage:

- Preview via Media Foundation Source Reader.
- Non-destructive timeline trim and cut.
- Lossless trim is promised only when FFmpeg is available and stream-copy is verified successful.
- Without FFmpeg, trim via Media Foundation means re-encode.
- Crop, speed, volume, and GIF always re-encode.
- GIF uses palette generation when FFmpeg is available; an internal fallback only if size and quality prove acceptable.

External operations:

- `std::process::Command` with separate `.arg()` calls.
- No shell.
- FFmpeg path is validated.
- Checksum mandatory for optional downloads.
- Temporary files are deleted only after the output passes probe/verification.

## 10. Configuration and security

- Portable TOML configuration beside the executable if the folder is writable.
- Fallback to `%APPDATA%\LukeCapture\config.toml` if the app folder is read-only.
- File names are sanitized for illegal Windows characters, reserved names, path traversal, and name collisions.
- Rotating local log, without screen content, clipboard, sensitive window titles, or excessive personal paths.
- No telemetry.
- No uploads.
- No FFmpeg auto-download without explicit consent and a checksum.

## 11. Performance budget and how to prove it

The targets below are a budget, not a claim:

| Metric | Target |
|---|---:|
| Core binary | 10 to 25 MiB |
| Tray idle RAM | 15 to 40 MiB |
| Tray startup | <1 second on a modern device |
| Eco recording | 720p 24/30 FPS, UI stays responsive |

Mandatory measurements:

- `.exe` size and accompanying DLLs.
- Tray process working set and private bytes after 60 seconds idle.
- Time from process start until tray and hotkeys are active.
- Average and peak CPU during 60 seconds of 720p30 recording.
- Actual FPS, dropped frames, file size per minute.
- Peak RAM for screenshot, editor, and record.
- PNG/JPEG/WebP/MP4/GIF verification with an independent decoder.

Initial release profile:

```toml
[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

An `opt-level = "s"` profile and speed overrides for pixel/encode modules are used only if benchmarks show a real need.

## 12. Implementation order

### M1: Foundation and screenshot

1. Workspace skeleton and process modes.
2. DPI V2 manifest, icon, version info.
3. Win32 tray and hotkeys.
4. TOML configuration.
5. Monitor/window enumeration.
6. GDI screenshot as the most compatible path.
7. DXGI screenshot.
8. WGC screenshot.
9. Region overlay.
10. Clipboard and PNG/JPEG/WebP save.
11. Unit tests for coordinates, path sanitization, and even dimensions.

GDI is done first to prove the end-to-end flow on old Windows, even though runtime priority stays WGC to DXGI to GDI.

### M2: Image editor

Object model, canvas, tools, blur/pixelate, undo/redo, crop/resize/rotate/flip, export.

### M3: Recorder

Video capture, WASAPI, Media Foundation, presets, toolbar, drop statistics, partial-file recovery.

### M4: Video editor

Preview, timeline, trim/cut, crop, audio, speed, optional MP4/GIF/WebM export.

### M5: Hardening

Benchmarks, dependency audit, cargo bloat, LTSC testing, i3 Gen 2 testing, portable release documentation.

## 13. Decisions still needing Lukman's approval

1. Installing the Rust toolchain on Flint's machine and/or preparing a Windows build.
2. Choosing the official build machine:
   - Lukman's Windows PC,
   - GitHub Actions Windows,
   - Linux cross-compile as a temporary path.
3. Final app name.
4. Antislop mode for UI: `during` or `after`.
5. Whether a tray process separate from the editor is accepted. Technical recommendation: accepted, because it is the most realistic way to reach low idle RAM.

## 14. M0 recommendation

Recommended stack rating: **8.5/10**.

Strengths:

- Native Rust.
- No WebView2.
- A genuinely light tray.
- Realistic capture fallback for LTSC and old iGPUs.
- Media Foundation avoids a large FFmpeg bundle.

Weaknesses to acknowledge:

- Multi-process adds IPC and testing complexity.
- Old OpenGL remains a risk.
- Crash-safe MP4 without FFmpeg is unproven.
- Lossless video editing depends on optional FFmpeg.
- All performance claims await a real Windows build and benchmark.

## 15. M1 verification

- Rust stable installed on Flint's machine: rustc/cargo 1.100.1, clippy and rustfmt available.
- Target `x86_64-pc-windows-msvc` added for cross-platform `cargo check` and clippy.
- Latest verified stable eframe/egui via cargo/crates.io: 0.38.1, MSRV 1.95.
- Latest verified stable windows crate: 0.101.0, MSRV 1.85.
- eframe configured with `default-features = false`, features `glow`, `accesskit`, and `system_fonts`. `default_fonts` is not enabled in M1 so the binary carries no bundled font before benchmarks prove the need.
- egui_glow 0.38.1 has a GLSL 120 shader path and VAO fallback for old OpenGL. Intel HD Graphics 2000/3000 are, on specification, above that shader requirement, but old Windows driver quality must still be tested on real hardware.
- The tray uses the Named Mutex `Local\LukeCapture.Tray.SingleInstance`.
- Capture handoff to the editor uses a temporary TOML state file. A cleanup guard deletes the state and temporary media if the editor fails to open or the editor process ends before taking ownership.
- A Windows GitHub Actions workflow is prepared, but has not run until the project is pushed to a GitHub repository.

## 16. Recorded M2 agenda, not yet done

- (Done) Windows code split into `app/`, `capture/`, `editor_image/` submodules and related modules.
- Add an `.ico` icon for the executable and system tray.
- Use egui vector icons, not Unicode symbols or emoji, to stay safe on Windows 10 LTSC without `default_fonts`.
- Re-evaluate binary size and system-font glyphs after M1 physical test results.
- Ensure the OpenGL/glow fallback on old Intel HD drivers is clear and does not crash.

## 17. v1.0.0-rc1 implementation status

- Windows code is split: `src/app/` (tray/overlay/record), `src/capture/` (policy + WGC/DXGI/GDI), `src/editor_image/` (model + egui UI), `src/editor_video/` (model + Source Reader + UI), `src/audio/` (PCM/mix/resample + WASAPI), `src/encode/` (FFmpeg arguments + Media Foundation writer).
- `.ico` icon embedded via `build.rs`/`embed-resource`; the editor toolbar uses egui painter vector icons.
- Screenshot and video capture use the WGC -> DXGI -> GDI chain with OS build detection.
- Recorder: separate capture/audio/encoder threads, bounded channel of 4 packets, controlled frame dropping, active monotonic timestamps, NV12, Media Foundation H.264/AAC, WASAPI loopback/microphone, floating toolbar.
- Video editor: Media Foundation Source Reader for preview; optional FFmpeg without bundle/auto-download for lossless trim/GIF/WebM/remux.
- Security: separate external-process arguments, file-name sanitization, rotating local log without screen/clipboard content, static CRT, Per-Monitor DPI V2 manifest, no telemetry.
- Honest limit: CI proves compilation, unit tests, smoke tests, and binary audit. Interactive tray, hotkeys, physical DPI, old-iGPU OpenGL, physical microphone, multi-monitor, and i3 Gen 2 performance remain outstanding physical-test items.

## 18. v2.0.0-rc6 implementation status (config/updater/CLI/packaging)

- Anti-background: `close_to_tray = false` (default), `run_at_startup = false` (default, no Startup/Run/Service/Task entry from the installer), and `auto_save_screenshots = false` (default) in `config.rs`.
- K1: a corrupt TOML config produces `config.toml.bak` + an error dialog; `Config::save` refuses to overwrite a corrupt file, only an explicit Reset may rewrite it (`Config::load_or_report`, `reset_to_default`).
- T3: all config hotkeys are parsed + conflict-detected in `config.rs` (`Hotkeys::parsed_all`, unique ID per action); ID/EN language with an exhaustive translation table (`Language`, `TextKey`, `translate`).
- Updater: WinHTTP proxy fallback AUTOMATIC -> DEFAULT -> NO_PROXY, NUL-free headers (suspected root of 0x80070057), explicit User-Agent, manually validated HTTPS redirects + GitHub host allowlist, the failed API step name recorded to the log.
- R2/R3: Pictures folder from the Known Folder (`FOLDERID_Pictures`); window titles truncated so paths stay under the safe MAX_PATH limit; separate PNG/JPEG/WebP Save As filters (`paths.rs`).
- T2/S1: log rotation deletes `.log.1` before rename; unknown/corrupt CLI exits via stderr + non-zero exit without a GUI dialog.
- T4/T5: MSI `ProductVersion` 2.0.0.6; `build.rs` generates `VS_FIXEDFILEINFO` FileVersion/ProductVersion and aligns the manifest `assemblyIdentity` from the Cargo version (2.0.0-rc.6 -> 2.0.0.6).

## 19. v2.0.0-rc8 implementation status

- Video Source Reader uses `MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING` with NV12/YUY2 fallback + its own BT.601 conversion; Review thumbnail and trim verified in CI (`--thumbnail-test`, `--trim-test`).
- Audio: stateful 44.1->48 kHz resampler, mixed-sample queue, timestamps from cumulative samples, soft limiter, microphone/loopback device dropdowns, empty-signal/access-denied warnings.
- Separate labeled volume slider and level meter (VU); 100% mark.
- Recording cursor default ON (WGC `IsCursorCaptureEnabled`, hotspot-correct manual drawing for DXGI/GDI).
- Free key-capture hotkeys, active immediately without restart (reload event to tray); plain letters need confirmation.
- Minimalist 408x48 semi-transparent auto-dim recording toolbar, drag on non-button areas, `WDA_EXCLUDEFROMCAPTURE`; Zoom hidden until real live zoom exists.
- `.lcmeta.json` default internal `%APPDATA%\LukeCapture\meta`.
- Installer: Indonesian/English language choice written to config on first install; Pictures folder resolved by the app via `SHGetKnownFolderPath(FOLDERID_Pictures)`, without hardcoding `USERPROFILE`.

## 20. v2.0.0-rc9 implementation status

Status: physical test on Windows 10 LTSC / Core i3 Gen 2 outstanding.

- Image/Video/Preview editors open maximized; inline text stable (fixed Id + suppress outside-click); 16-preset color grid + More Colors... + 1:1 eyedropper from the original buffer.
- Video Editor in 3 zones (Back/Main Menu, preview + interactive crop, timeline with thumbnails/playhead/trim) and native Media Foundation MP4 export (trim, cut middle, crop, volume, speed) without FFmpeg; optional FFmpeg only for lossless/WebM/remux.
- Recording: real-time QueryPerformanceCounter PTS (1x result), native resolution + 4 to 8 Mbps H.264 bitrate, DXGI session reopen on ACCESS_LOST; mic boost 0 to 300% + light AGC + soft limiter, surround downmix, default-device fallback.
- Global hotkeys live in both normal Hub and tray, refresh without restart.
- Inno installer: `packaging/Indonesian.isl` bundled, `ShowLanguageDialog=yes`, chosen language written to `config.toml` on new installs only; default output folder `<InstallDir>\Captures` if writable/not Program Files, `Pictures\Luke Capture` as second option; uninstall does not delete media. MSI MajorUpgrade tested in CI RC8 -> RC9.
- Modern overlay: smooth dim, thin teal/white border, rounded corner handles, dimension pill, rounded loupe + crosshair + HEX/coordinate badge, floating pill mode bar with vector icons.
- Performance: egui repaint not continuous while idle; overlay paint without full-screen buffer clones per frame; editor textures cached (updated only on change).
- Update helper (`--update-helper`/`--portable-swap`) validates argument paths (.exe, absolute, valid location) and old helpers in %TEMP% are cleaned up after success/next start.

## 21. v2.0.0-rc10 implementation status

Status: physical test on Windows 10 LTSC / Core i3 Gen 2 outstanding; not final, not code-signed.

- Diagonal 1366x768 root cause: MF video processor aligns row pitch (NV12 1366 -> 1376, RGB32 -> 5472) while `MF_MT_DEFAULT_STRIDE` may be absent; the old fallback assumed tight stride. `effective_stride` now derives the real pitch from the sample buffer length (sign preserved for bottom-up), BT.709 above 720p / BT.601 below, odd NV12 dimensions rejected cleanly. CI encodes/exports 1366x768 and pixel-checks a vertical white|black boundary.
- Check-for-Updates toast: `check_updates_now` saved settings through the toast-raising path; it now saves quietly and the update dialogs are modal with the toast cleared.
- WSOLA +2.5 dB: four periodic Hann windows at hop W/4 sum to 2.0, the old divisor was 1.5. True correlation search (target = natural continuation, +/-128 frames, 512-frame compare), lookahead lag compensated (3840/1280/960 frames at 0.5x/1.5x/2x), per-segment reset on split exports, soft limiter instead of hard clamp, -40 dBFS noise gate, explicit 2.1/quad/5.0/5.1/6.1/7.1 downmix.
- Save clipped at 1024x768: compact top bar needed 992 px of 972 px available in the copied state; slimmed to 970 px.
- Image editor: stamps, duplicate/layer/free rotation, text styles, HSV+HEX color picker with recent colors, worker-thread Save/Copy/Pin, zoom-to-cursor + 100% button, selection restored by undo/redo. Video editor: contextual inspector, timeline zoom/ruler/waveform, even interactive crop, Space/J/K/L, post-export actions. Recording: real FPS snap 24/30/60/90/120, unified bitrate estimator, frozen pause timer from one `paused_total` source, human Review summary + Detail, partial recovery offered at Hub open, stale pin/sidecar sweeps, single-instance Hub mutex, hotkey suspend while overlay is open.
- Installer/MSI/updater: MSI version scheme field3 = patch*100+rc (final patch*100+99; rc10 = 2.0.10.0), `AllowSameVersionUpgrades`, ISCC 0-warning gate, empty Captures folder removed on non-upgrade uninstall, updater asset-name sanitising + x64 setup filter + helper SHA-256 re-verification + download-folder path validation. Config tolerates UTF-8 BOM, clamps negatives, snaps countdown 0/3/5, never overwrites an existing `.bak`. CLI `--help` and arity validation for every mode.

## 22. v2.0.0-rc11 implementation status

Status: superseded by rc14/rc15 below. Physical test on Windows 10 LTSC / Core i3 Gen 2 remains outstanding; not final, not code-signed.

- Packaging fixes carried in from PR #1: a failed native export no longer leaves a `*.partial.mp4` behind; the Inno wizard keeps `{app}\Captures` after a successful install where the user chose it (`MediaFolderKept`), while a cancelled wizard still removes the empty folder; the WiX build receives `-d ProductVersion=$numeric` so the MSI version derives from the Cargo version (rc11 = 2.0.11.0, final 2.0.0 = 2.0.99.0) with no hardcoded version in `packaging/LukeCapture.wxs`.
- CI QA gates added for RC11 (`.github/workflows/windows.yml`): ffprobe asserts on the 640x360 and 1366x768 encode tests (video `bit_rate` floor, `avg_frame_rate` = 30, `nb_frames`, `|audio - video| < 40 ms`); native export duration asserted within ±2% at the speed the CLI test path covers; ISCC 0-warning assert; an interactive-wizard clean install asserting `{app}\Captures` still exists after the wizard finishes; MSI `ProductVersion` numeric derivation simulated for 2.0.0 -> 2.0.99.0; seven new mandatory UI screenshots (Hub Edit Video (File), editor Select + Delete Object, transparent inline text, HSV + #HEX color picker, Video Editor split segment selected, Review with exactly one `Saved:` line, recording toolbar without clipped text). Screenshot state triggers use `LUKE_CAPTURE_CI_*` environment variables read by the app; a missing or undersized screenshot fails CI.
- Honest limits: the synthetic encode-test content is highly compressible (moving gradient at 640x360, static split pattern at 1366x768), so its measured `bit_rate` legitimately sits far below the 6 to 12 Mbps desktop-text target under PeakConstrainedVBR; the CI floor catches a collapsed/broken rate control, it does not prove desktop bitrate. Desktop bitrate, Video Editor audio preview, and toolbar text at 100%/125%/150% DPI remain physical-test items (`TESTING-CHECKLIST.md`).

## 23. v2.0.0-rc12 implementation status

- Update helper: the third argument (`--update-helper`) is mandatory and must
  be a 64-character hex SHA-256. `Sha256` is a streaming implementation
  (64 KiB reads), the setup file is capped at 128 MiB, and a mismatch aborts
  before execution.
- Microphone badge: `MicBadgeState` (Off, Live, Failed). System audio uses
  `on_off_badge`, because it has no failure state of its own.
- Partial recordings: `remove_stale_review_partials` deletes `*.partial.mp4`
  older than six hours at startup. Failed finalisation deletes the output file
  in every error branch, including the software retry.
- Annotations: `Shape::map_points` maps every shape variant between document
  space and base-image space. `set_crop`, `rotate_cw`, `rotate_ccw`, and the
  flip operations remap objects through `Geometry`, so one user action is one
  undo step. A no-op crop does not record history.
- Editor keyboard nudge: `nudge_selected_live` moves the selected object
  without recording history; the caller records one snapshot per key burst.
- Verification: CI on `windows-latest` runs format, i18n check, `cargo check`,
  `clippy -D warnings`, the test suite, MSI and Inno installers, and an
  in-place upgrade from the previous pre-release. Physical hardware testing is
  still outstanding.

## 24. v2.0.0-rc13 implementation status

- Release pipeline: the workflow resolves the tag before checkout and checks
  out that tag, so the assets, the notes and the docs come from one commit.
  A step fails the run when `BENCHMARK-REPORT.md` has no heading for the
  version being published (`B09-N6`).
- Installer: `InitializeSetup` refuses to run while the Hub mutex is held,
  because `AppMutex` covers the tray mutex only (`B09-N7`). The uninstaller
  deletes `{app}\Captures` only when the wizard created it, only when the
  install did not complete, and only when the folder is empty (`B09-N8`).
  `Run\LukeCapture` is removed only when the value points at a file that no
  longer exists or at this product's own exe (`B09-N13`, Inno only).
- Encoding: preview and encoder share one colour matrix (BT.709 limited
  range), so a frame in the editor matches the exported frame (`B06-N3`).
  Failed finalisation deletes its output in every error branch.
- Video editor: `kept_segments()` is the single answer to "what plays after a
  cut". Playback, the seek correction and the encoder all read it (`B06-N4`).
- Editor: shape geometry is remapped through `Geometry` on crop, rotate and
  flip, so annotations stay on the pixels they were drawn over (`B05-N10`).
  The top bar sizes each button from the measured galley instead of a fixed
  budget (`B18-N5`). Text alignment in the preview follows the rasteriser for
  every line of a multi-line block (`B05-N11`, display half).
- New input: `Ctrl` during a drag locks the draft shape (45 degree steps for
  lines and arrows, square for boxes and ellipses) through one choke point,
  `ToolSettings::constrain_drag`. Freehand strokes are never locked. The mouse
  wheel changes a slider value under the pointer, and one burst of wheel
  motion is one undo step.
- New CLI: `--delay <seconds>` is an optional prefix before a capture mode.
  It draws no countdown window, because any window of ours would be part of
  the capture.
- Verification: CI on `windows-latest` runs format, i18n check, `cargo check`,
  `clippy -D warnings`, 263 unit tests and 4 integration tests, the MSI and
  Inno installers, and an in-place upgrade from RC10. Physical testing on
  Windows 10 LTSC remains outstanding.
- Host verification under Wine 9.0 (Linux, Xvfb 1440x900, DPI 96) on the
  published rc13 binary: `--version`, `--help` (all modes, `--delay`
  included), `--self-check`, `--fullscreen` to a 1440x900 PNG, `--overlay`
  with no clipped label, `--editor` with complete top-bar labels,
  `--check-update` with a handled 403, silent Inno install, and silent
  uninstall. Measured `--delay 3`: capture started 3.0 s later than the same
  run without the flag. Encoding and MP4 export cannot be judged on the host,
  because Wine's Media Foundation has no H.264 encoder.

## 25. v2.0.0-rc14 implementation status

- Published pre-release. CI `windows-latest` run `52756331401`: format,
  i18n check, `cargo check`, `clippy -D warnings`, 263 unit tests and 4
  integration tests, Inno and MSI installers, in-place upgrade from RC10,
  27 mandatory UI screenshots. Exe 5,537,280 bytes; MSI `ProductVersion`
  2.0.14.0. Figures in `BENCHMARK-REPORT.md`.
- Editor input: Ctrl-locked draft shapes and wheel-over-slider through one
  choke point; crop cuts the preview outside crop mode; transport buttons
  are 46 px circles; preview decode is sequential with a 33 ms gate.
- Installer: the uninstaller removes only the output folder the wizard
  created, only when empty and setup never finished; `Run\LukeCapture`
  ownership check in the Inno uninstaller.

## 26. v2.0.0-rc15 implementation status (source, unreleased)

- Updater (`src/updater.rs`): structural JSON parsing of the Releases
  response (depth-capped; release-notes text cannot fake a release);
  exact-version, duplicate-safe asset selection; initial download URL
  allowlisted to this repository's GitHub release downloads and redirect
  hosts narrowed to exact GitHub hosts; downloads stream to a
  create-new file in a unique temp directory under per-type caps
  (releases JSON 8 MiB, SHA256SUMS 64 KiB, setup/portable 128 MiB);
  helper copy is uniquely named and hash-verified against the running
  exe; portable swap takes a mandatory SHA-256, re-verifies the staged
  file in the helper, preserves a pre-existing `.old` backup, and rolls
  back when the new exe cannot start; a failed helper never deletes a
  setup path that failed validation; MSI installations are detected via
  the recorded `InstallFolder` and are not portable-swapped.
- Config (`src/config.rs`): UTF-16 LE/BE BOM decoding, zero-byte config
  treated as corrupt with backup, BOM-safe unknown-key warning with
  full nested paths, unknown keys backed up before save, unreadable
  existing config refused, unique-temp write with fsync and no
  delete-destination fallback, safe writable probe (unique create-new
  name, 60 s cache), AppData config preferred over creating a portable
  one, empty/relative `APPDATA` rejected, `delay_seconds` clamped to
  60, preset/tray strings canonicalised, dead keys
  `filename_pattern`/`cleanup_temp_files` removed, single-pass
  `tr_format` placeholders, BOM/single-quote tolerant language read.
- CLI (`src/main.rs`): `args_os` (non-Unicode arguments cannot panic;
  helper paths keep the raw `OsString`), exact arity for every mode,
  `--delay` restricted to capture modes, bilingual `--help` generated
  from the mode table with real required arguments, unknown first
  arguments masked in the log, bilingual `--check-update` output,
  internal `--remove-owned-run-value` mode for the MSI uninstaller.
- Logging (`src/logging.rs`): interprocess lock file around rotation
  and append, symlinked log replaced not followed, ESC/bidi/zero-width
  control characters stripped from messages.
- Packaging: Inno `AppMutex` lists tray and Hub mutexes (silent update
  closes the app via CloseApplications instead of aborting); Inno and
  MSI refuse to install over each other; MSI records `InstallFolder`
  and removes `Run\LukeCapture` through the app's ownership check;
  unquoted Run values with spaces parse to their `.exe`; write probes
  use fresh names; initial config write failures are reported.
- CI: i18n `--self-test` probes run before the tree scan, Rust pinned
  to 1.95, release link flags for ASLR/DEP/CFG with dumpbin DLL
  characteristic verification, manual release dispatch requires the
  expected exe SHA-256.
- Physical test on Windows 10 LTSC / Core i3 Gen 2 remains outstanding.
  Nothing in this section is a physical-test claim.
