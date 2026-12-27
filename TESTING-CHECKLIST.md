# Luke Capture v2.0.0-rc10 — Physical Test Checklist

Status: AWAITING PHYSICAL TEST on Windows 10 LTSC / Core i3 Gen 2 (rc10 has not been tested on physical hardware; green CI is not physical proof).

Target: Windows 10 LTSC, Intel Core i3 Gen 2, 8 GB RAM. Record results and take screenshots on failure.

## A. Package and tray
- [ ] Verify the SHA-256 of the ZIP and `LukeCapture.exe` with `Get-FileHash`.
- [ ] Run the exe: no black terminal, tray icon appears in <1 second.
- [ ] Run it again: no duplicate tray process.
- [ ] Leave idle for 60 seconds: record idle RAM in Task Manager (target 15–40 MB).
- [ ] Tray menu opens; Recent Captures is correct.

## B. Screenshot
- [ ] Ctrl+Shift+S: loupe, dimensions, snap, Esc cancels.
- [ ] Ctrl+Shift+F, a specific monitor, a specific window.
- [ ] PNG/JPEG/WebP open correctly; clipboard paste into Paint/browser works.
- [ ] Scaling 100%, 125%, 150%: selection is exact, no offset.
- [ ] Multi-monitor/negative coordinates if available.
- [ ] Cursor shown/hidden per configuration; delay timer works.

## C. Image editor
- [ ] Editor opens on old Intel HD; no box glyphs.
- [ ] Arrow/line/rectangle/circle/pen/highlighter/text/number.
- [ ] Blur and pixelate truly cover sensitive data.
- [ ] Select/move/change color/thickness/delete objects; Ctrl+Z/Ctrl+Y.
- [ ] Crop, rotate, flip, scale, padding; export PNG/JPEG/WebP and Copy.

## D. Recording
- [ ] Ctrl+Shift+R starts; Pause/Stop/Discard/Mic/Sound toolbar works.
- [ ] Record Eco 720p30 for 60 seconds: record CPU, FPS, dropped frames.
- [ ] System sound and microphone in sync; mute/gain correct.
- [ ] Unplug microphone while recording: no crash, silent stream.
- [ ] Stop produces a playable MP4; partial file is removed.
- [ ] Kill the process while recording: `.partial.mp4` recovery is offered honestly.
- [ ] Toolbar is not recorded on Windows >= 2004; record behavior on older LTSC.

## E. Video editor and FFmpeg
- [ ] Open an MP4 from Recent Captures; preview/play/pause/scrub/frame step.
- [ ] Trim, cut middle, crop, mute/volume, speed; export MP4.
- [ ] Without FFmpeg: honest message, no lossless claim.
- [ ] Add `ffmpeg.exe` manually: lossless trim, GIF, WebM, remux.
- [ ] Cancel an export: child process cleaned up, source file intact.

## F. Resilience
- [ ] Read-only output folder/full disk: clear error, no panic.
- [ ] Monitor unplugged while recording: no crash.
- [ ] `LukeCapture.exe --version` and `--self-check` from a terminal.

## RC2 regression
- [ ] Open the standalone .exe: Control Hub appears, not silent in tray.
- [ ] Click the shortcut a second time: the same Control Hub is focused.
- [ ] Left-click tray: Control Hub; right-click: full menu.
- [ ] Drag overlay: no trails/ghosting, one border and one label.
- [ ] Release drag: editor appears and saved toast is visible.
- [ ] Setup.exe: no UAC, installs to %LOCALAPPDATA%, per-user Start Menu shortcut, desktop unchecked by default.

## RC10 regression
- [ ] Record the full 1366x768 screen: video is straight, no diagonal shear or dark segments; colors look right (BT.709).
- [ ] Click Check for Updates: no "settings saved" toast appears; the update dialog is modal.
- [ ] Export at 0.5x, 1.5x, 2x: loudness matches the source (no +2.5 dB jump, no clipping).
- [ ] Image editor at 1024x768: Save button fully visible, also right after Copy shows "Copied!".
- [ ] Stamps, duplicate (Ctrl+D), layer up/down (PageUp/PageDown), free rotation handle; text styles (font/bold/italic/underline/stroke/shadow).
- [ ] Color picker: HSV area, hue strip, RGB sliders, HEX input, recent colors.
- [ ] Video editor: timeline zoom/ruler/waveform, inspector, Space/J/K/L, post-export Open Folder/Play/Copy Path.
- [ ] Pause recording: toolbar timer freezes; Review summary is human-readable with a Detail toggle.
- [ ] Upgrade rc9 -> rc10 (setup and MSI): config/captures intact, autostart Run entry (if enabled) survives the MSI upgrade, media survives uninstall.

## RC11 regression
- [ ] Interactive install, choose "Install folder\Captures", finish the wizard: the folder still exists and `config.toml` `output_directory` points to it. (Before rc11 the installer deleted it at the end.)
- [ ] Force an export failure (read-only output folder): no `*.partial.mp4` is left behind.
- [ ] MSI built from the final `v2.0.0` tag reports `ProductVersion` 2.0.99.0 without editing `packaging/LukeCapture.wxs`.
