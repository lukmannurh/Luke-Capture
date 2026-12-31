<div align="center">
  <img src="assets/luke-capture.png" alt="Luke Capture app icon" width="96">
  <h1>Luke Capture</h1>
  <p><strong>Screenshot, screen recording, and editing in one lightweight native Windows app.</strong></p>
  <p>Built in Rust. No Electron, no WebView2, no telemetry, and it closes completely when you close it.</p>
  <p>Interface in English and Indonesian. Documentation and release notes are English only.</p>

  <p>
    <a href="https://github.com/lukmannurh/Luke-Capture/releases/tag/v2.0.0-rc14"><img src="https://img.shields.io/badge/release-v2.0.0--rc14-teal?style=flat-square" alt="Release v2.0.0-rc14"></a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%20%7C%2011-333?style=flat-square" alt="Platform: Windows 10 and 11">
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-333?style=flat-square" alt="License: MIT"></a>
    <img src="https://img.shields.io/badge/built%20with-Rust-dea584?style=flat-square" alt="Built with Rust">
    <a href="https://github.com/lukmannurh/Luke-Capture/actions/workflows/windows.yml"><img src="https://img.shields.io/github/actions/workflow/status/lukmannurh/Luke-Capture/windows.yml?style=flat-square" alt="Windows build"></a>
  </p>

  <p>
    <a href="#download">Download</a> ·
    <a href="#features">Features</a> ·
    <a href="#installation">Installation</a> ·
    <a href="#usage">Usage</a> ·
    <a href="#building-from-source">Build from source</a> ·
    <a href="#notes">Notes</a>
  </p>
</div>

> **Status:** the source tree is v2.0.0-rc15; the latest published
> pre-release is v2.0.0-rc14 (download links below). Builds are not
> code-signed yet. CI on `windows-latest` passes build,
> `cargo fmt --check`, the i18n string check, `clippy -D warnings`, the
> unit tests, the MSI and Inno Setup installers, and an in-place upgrade
> from RC10. The binary was also driven under Wine on Linux for the
> checks that need no Windows graphics stack. A physical run on
> Windows 10 LTSC (Core i3 Gen 2) is still open; see
> [TESTING-CHECKLIST.md](TESTING-CHECKLIST.md).

### What changed in rc15 (unreleased)

- **Updater hardening:** downloads stream to a uniquely named file under a
  hard size cap instead of loading into RAM; the initial download URL and
  every redirect hop are allowlisted to official GitHub release hosts;
  release JSON is parsed structurally, so a `tag_name` inside release
  notes cannot fake a release; asset names must match the release version
  exactly and duplicates are rejected; the portable swap verifies the
  staged SHA-256 in the helper and rolls back to the previous exe if the
  new one cannot start. An MSI installation is detected and never
  portable-swapped.
- **Installer ownership:** Inno `AppMutex` covers the Hub as well as the
  tray, so silent updates close the app instead of aborting. Both
  uninstallers remove `Run\LukeCapture` only when it belongs to this
  installation. Inno and MSI refuse to install over each other, keeping
  one Apps & features entry.
- **Config:** UTF-16 (Notepad) config files decode; a zero-byte config is
  reported corrupt with a backup instead of silently defaulting; saves use
  a unique temp file with fsync and never delete the old config first;
  unknown keys are backed up before a save; dead keys
  `filename_pattern`/`cleanup_temp_files` were removed.
- **CLI:** exact argument counts for every mode (extra arguments are
  rejected), `--delay` only before a capture mode, `--help` in both
  languages with the real required arguments, and non-Unicode arguments
  no longer panic.
- **i18n checker:** wrapped calls no longer exempt a leaked literal next
  to them, two statements on one line are checked separately, `concat!`
  fragments are joined, canvas `painter.text` is checked, and the audit
  probes run in CI as `--self-test`.
- **PE hardening:** the release build links ASLR, DEP and Control Flow
  Guard flags, and CI verifies the DLL characteristics in the binary.

<details>
<summary>Earlier: what changed in rc14</summary>

- **Hold Ctrl while dragging** to lock a draft shape: lines and arrows snap to
  45-degree steps with a fixed length, rectangles and ellipses become square.
  Pen and highlighter strokes are never locked.
- **The mouse wheel changes the slider under the cursor.** One wheel burst is
  one undo step, not thirty.
- **`--delay <seconds>`** waits before a capture mode starts. There is no
  countdown window, because that window would be captured by `--fullscreen`.
- The top-bar buttons are measured from their own text, so **"Save As..."
  is no longer cut off**.
- The installer uninstaller removes only the output folder the wizard created,
  only when it is empty and setup never finished.
- The installer stops when the Control Hub is still open.
- The Inno uninstaller **keeps a `Run\LukeCapture` value that belongs to another
  program**; it removes the value only when the file it points at is gone or is
  Luke Capture itself.
- The release build checks out the tagged commit, so the binary, the notes, and
  the documents come from one commit.
- Video preview and export share one colour matrix (BT.709).
- One source of truth for the video segments that play after an edit.
- Annotations follow the image through crop, rotate, and flip.
- `--help` is generated from one mode table, so no mode is missing.
- `CoInitialize`/`CoUninitialize` are paired in the folder dialog, and the
  `explorer /select` path is quoted.
- Temporary-file sweep covers `*.partial.mp4`, `*.partial.gif`, and
  `.luke-backup`.

</details>

<details>
<summary>Earlier: what changed in rc12</summary>

- The update helper now refuses to run without a matching SHA-256 for the
  `setup.exe` it is about to execute.
- The microphone badge shows three honest states: live, failed (amber), and
  off. A microphone that failed to open no longer looks active.
- Recordings that fail to finalise are deleted instead of leaving a broken
  `*.mp4`.
- Leftover `*.partial.mp4` files older than six hours are removed at startup.
- Capture errors print one HRESULT, not two.
- Annotations stay attached to the image through crop, rotate, and flip, as
  one undo step.
- The partial-recording recovery list shows KB for files under 1 MB instead
  of `0.0 MB`.
- The editor title shows a bullet while the document has unsaved changes.
- Arrow keys nudge the selected object by 1 px, `Shift+Arrow` by 2 px, with
  one undo step per key burst.

</details>

## Why Luke Capture

Most capture tools are either heavyweight suites or a web page in a hidden
browser. Luke Capture is a single native Rust binary built to stay light on
older hardware, including Windows 10 LTSC laptops in the Intel Core i3 Gen 2 /
8 GB RAM class. Everything runs locally and offline. FFmpeg is never
downloaded automatically, and by default nothing keeps running in the
background after you close the app.

## Screenshots

<div align="center">
  <img src="assets/screenshot-hub.png" alt="Luke Capture Control Hub window on Windows" width="720">
</div>

Control Hub on Windows, `v2.0.0-rc14` build (latest published pre-release). Closing this window ends the process; the app does not sit in the tray unless you enable it.

## Features

**Capture**

- **Area, window, monitor, or full screen:** a modern overlay with soft dim, dimension pill, rounded loupe with HEX/coordinate badge, window edge snapping, and Esc to cancel.
- **Capture backends:** Windows Graphics Capture, then DXGI Desktop Duplication, then GDI BitBlt. Windows 10 LTSC 2019 and older builds fall back automatically.
- **Output:** PNG, JPEG, or WebP, plus clipboard copy, toast, Recent Captures, delay timer, and cursor toggle. Screenshots do not auto-save by default; a file is written only when you save.

**Image editor**

- Non-destructive editing that opens maximized: crop, resize/scale, rotate, flip, line, arrow, rectangle/circle, pen, highlighter, inline text on the canvas (font/bold/italic/underline/alignment/stroke/shadow/rounded background), step numbers, stamps, blur, and pixelate. Objects can be duplicated, re-layered, and freely rotated; top-bar labels are measured from their own text, so no button label is cut off at 1024x768. Hold `Ctrl` while dragging to lock a draft shape: 45-degree lines, square rectangles and ellipses, one undo step per wheel burst on any slider.
- Undo/redo (selection restored), zoom-to-cursor with a 100% button, padding/border, export, and copy on worker threads. Colors come from a 16-preset grid, recent colors, an HSV picker with HEX input, and an accurate eyedropper.

**Recording**

- Media Foundation MP4 (H.264/AAC) with real-time timestamps, so output speed is always 1x with no slow motion. Real FPS 24/30/60/90/120 (never clamped to 30); bitrate follows resolution and FPS. 1366x768 recordings are not diagonally sheared (real MF stride, BT.709 above 720p).
- Native resolution with sharp bitrate, hardware transform when available, software fallback, and Saver/Balanced/Sharp presets.
- WASAPI system loopback plus microphone, with mic boost 0-300%, light auto-boost/AGC, and a soft limiter.
- Floating Pause/Stop/Discard/Mic/Sound toolbar, `.partial.mp4` files, and recovery.

**Video editor**

- Open an existing MP4 straight from the Control Hub with **Edit Video (File)**, next to Edit Image (File).
- Thumbnail timeline with playhead, zoom, time ruler, and audio waveform: big play/pause, Space/J/K/L, scrub, trim, split and delete segments, interactive even crop in the preview, mute/volume, and 0.5x-2x speed with loudness-correct WSOLA. A contextual inspector shows source/trim/output/crop/audio details on wide windows.
- **Native MP4 export** through Windows Media Foundation: trim, middle cuts, crop, volume, and speed work without FFmpeg. FFmpeg stays optional for lossless trim, WebM, and remuxing fragmented MP4/MKV, and the source file is never overwritten.

**App behavior**

- **No silent background running:** X closes the app completely by default (`close_to_tray = false`). Tray and global hotkeys exist only when you turn them on in Settings; run-at-startup is off by default too.
- **Global hotkeys** when enabled: `Ctrl+Shift+S` area, `Ctrl+Shift+F` full screen, `Ctrl+Shift+R` start/stop recording, optional PrintScreen, with conflict detection in Settings.
- **Indonesian and English** interface throughout (`language = "id"` / `"en"`), manual light/dark/system theme.
- **Verified updates:** update checks against GitHub Releases can be disabled, and a download installs only when its SHA-256 matches the release `SHA256SUMS`.

## Languages

The app interface ships in two languages: **English** and **Indonesian**. Pick one in
Settings, or set it in `config.toml`:

```toml
language = "en"   # English
language = "id"   # Indonesian
```

Every user-facing string in the Control Hub, the capture overlay, the image editor,
the video editor, the recording toolbar, the Review window, and the toasts is stored as
an English/Indonesian pair. The Control Hub label table is an exhaustive `match` over
(language, key), so a label cannot exist in one language only: a missing pair does not
compile. `scripts/check-i18n.py` runs in CI and fails the build when a user-facing
string is not wrapped in `tr()` / `pick()` / `t()`, so new UI text stays translatable.

This README, the other Markdown documents, the release notes, and the installer text
are English only, with one exception: the installer language picker offers both
languages, because it selects the interface language for you.

## Download

| Format | Link |
| --- | --- |
| Installer, per-user, no UAC (recommended) | [LukeCapture-v2.0.0-rc14-windows-x64-setup.exe](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/LukeCapture-v2.0.0-rc14-windows-x64-setup.exe) |
| Portable, runs directly | [LukeCapture-v2.0.0-rc14-windows-x64.exe](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/LukeCapture-v2.0.0-rc14-windows-x64.exe) |
| Portable ZIP | [LukeCapture-v2.0.0-rc14-windows-x64.zip](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/LukeCapture-v2.0.0-rc14-windows-x64.zip) |
| Portable 7z | [LukeCapture-v2.0.0-rc14-windows-x64.7z](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/LukeCapture-v2.0.0-rc14-windows-x64.7z) |
| Portable tar.gz | [LukeCapture-v2.0.0-rc14-windows-x64.tar.gz](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/LukeCapture-v2.0.0-rc14-windows-x64.tar.gz) |
| Checksums | [SHA256SUMS-v2.0.0-rc14.txt](https://github.com/lukmannurh/Luke-Capture/releases/download/v2.0.0-rc14/SHA256SUMS-v2.0.0-rc14.txt) |

All formats: [release v2.0.0-rc14](https://github.com/lukmannurh/Luke-Capture/releases/tag/v2.0.0-rc14).

## Installation

1. Download the installer above and open it. The wizard asks for a language first (Indonesian / English), then the install location and output folder.
2. If the blue SmartScreen screen appears, click **More info -> Run anyway** (see the code-signing note below).
3. Open Luke Capture from the Start Menu or the tray icon.
4. Click **Capture Area**, drag over a screen area, and the editor opens. The Indonesian interface shows the same control with its translated label.

The installer upgrades in place in the same folder with one Apps & features
entry and no UAC. `config.toml` and your captures/recordings are never
overwritten, and uninstalling does not delete them. For the portable build,
extract the ZIP and run `LukeCapture.exe`.

## Usage

- Right-click the tray icon (when tray mode is enabled) for screenshot, recording, editor, Recent Captures, or exit.
- Copy `config.example.toml` to `config.toml` next to the executable to change the output folder, format, PrintScreen hotkey, recording preset, audio, countdown, and cursor options. If `config.toml` is corrupt, the app backs it up as `config.toml.bak`, shows the error, and leaves your settings alone until you explicitly reset them.
- Every save shows the Save As dialog by default (`always_ask_save_location = true`), opened at the last folder. The default folder is the Windows Pictures known folder (following OneDrive redirection) plus `Luke Capture`.

CLI modes: `--hub` (add `--settings` to open Settings directly), `--tray`,
`--overlay`, `--fullscreen`, `--monitor N`, `--window N`, `--editor file`,
`--record`, `--video-editor file.mp4`, `--list-monitors`, `--list-windows`,
`--delay <seconds>` before a capture mode, `--version`, `--self-check`,
`--check-update [stable|pre-release]` (checks only, never installs).
`--help` lists every mode with its arguments, in the interface language.
An unknown flag or an unexpected extra argument exits with an error on
stderr and a non-zero exit code, without a GUI dialog.

## Building from source

Windows with the MSVC toolchain and Rust 1.95 (the pinned CI toolchain):

```powershell
cargo build --release --locked --target x86_64-pc-windows-msvc
cargo test --all-targets --locked --target x86_64-pc-windows-msvc
```

The binary lands in `target/x86_64-pc-windows-msvc/release/LukeCapture.exe`.
Official builds come from GitHub Actions on `windows-latest`; see
`.github/workflows/windows.yml` and `.github/workflows/release.yml`.

## Notes

- **Code signing:** binaries are not code-signed yet (no Authenticode certificate), so SmartScreen may show "Windows protected your PC". That is a reputation warning for a new unsigned binary, not proof the file is harmful. Download only from the official release page, check the SHA-256 against the same release `SHA256SUMS`, then use **More info -> Run anyway**. Signing is planned for the stable `v2.0.0`.
- **Older Windows:** embedded Per-Monitor DPI Awareness V2 manifest, static CRT (no `VCRUNTIME140.dll`), system fonts only. Windows Graphics Capture needs Windows 10 1903/build 18362+; LTSC 2019 uses DXGI/GDI. The recording toolbar is excluded from capture only on Windows 10 2004/build 19041+.
- **Optional FFmpeg:** the main MP4 export is native and needs no FFmpeg. Luke Capture does not bundle or download it. For lossless trim/WebM/remux, put `ffmpeg.exe` next to `LukeCapture.exe` or on PATH; the video editor shows whether it was detected.
- **OpenGL fallback:** if the editor OpenGL fails on an old Intel HD driver, the raw screenshot stays safe and can still be copied.
- Architecture and testing records: [ARCHITECTURE.md](ARCHITECTURE.md), [TESTING-CHECKLIST.md](TESTING-CHECKLIST.md), [BENCHMARK-REPORT.md](BENCHMARK-REPORT.md), [DESIGN.md](DESIGN.md).

## License

MIT. See [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
