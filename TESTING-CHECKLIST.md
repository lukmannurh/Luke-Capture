# Luke Capture v2.0.0-rc15: Physical Test Checklist

Status: physical test outstanding on Windows 10 LTSC / Core i3 Gen 2. The source is rc15 (latest published pre-release rc14); CI and Wine runs are not physical proof on your hardware. Tick items only from a real run on the target machine.

Target: Windows 10 LTSC, Intel Core i3 Gen 2, 8 GB RAM. Record results and take screenshots on failure.

## A. Package and tray
- [ ] Verify the SHA-256 of the ZIP and `LukeCapture.exe` with `Get-FileHash`.
- [ ] Run the exe: no black terminal, tray icon appears in <1 second.
- [ ] Run it again: no duplicate tray process.
- [ ] Leave idle for 60 seconds: record idle RAM in Task Manager (target 15 to 40 MiB).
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
- [ ] Video Editor audio preview: open a recording with sound, press Play: audio is audible in sync with the playhead; Pause/Resume, seek, J/K/L and the volume slider all move the sound with the picture (no silent preview, no drift).
- [ ] Split / Delete Segment: Split shows a clear cut line and highlights the selected segment. Delete Segment removes exactly that segment and shows visible feedback (toast/status plus a deleted-range count). Undo restores it. Delete Segment is disabled or clearly explained before any valid segment exists.
- [ ] Review inline: after recording, Play plays video + audio inside the Review window (no external window/tab); "Open in External Player" is the secondary button. Exactly one `Saved: <path>` line is shown, never duplicated.
- [ ] Save dialog foreground: Save / Save As from the image editor, video editor and Review opens in front of the app window every time (never hidden behind it, no taskbar click needed).
- [ ] Recording toolbar DPI: at 100%, 125% and 150% scaling the floating toolbar shows Mic ON/OFF, Sound ON/OFF, Pause, Stop, and Discard with no clipped letters. The timer freezes while paused.
- [ ] Recording bitrate: record the full 1366x768 desktop with dense text for ~30 seconds; the file size / duration works out near the 6 to 12 Mbps target (not ~1.5 Mbps), text stays sharp and playback is not choppy.
- [ ] Rotated text font: type text in the image editor, rotate it to an arbitrary angle, export: glyphs are smooth anti-aliased vector text (not blocky bitmap), identical to the preview, and crop cuts the text cleanly.
- [ ] Space+Drag pan: hold Space and drag in the image editor: the canvas pans; releasing Space returns to the active tool. Middle-mouse drag still pans too.
- [ ] Hub Edit Video (File): the Control Hub shows "Edit Video (File)" next to "Edit Image (File)"; picking an old .mp4 opens it directly in the Video Editor.
- [ ] Inline text transparency: with Background (text background) OFF, typing inline shows no white box behind the text. With Background ON the rounded background appears.
- [ ] Color picker: HSV area + hue strip + #HEX input are reachable in the main picker popup; typing a HEX value applies that exact color.
- [ ] Screenshot sharpness: Capture Area and Fullscreen captures of desktop text are pixel-sharp at 100% zoom in the editor (no blurry preview).
- [ ] Upgrade rc10 -> rc11 (setup and MSI): config/captures intact, one Apps & features entry, media survives uninstall.

## Language of the interface

The app interface ships in English and Indonesian. Switch it in Settings, or set `language = "en"` / `"id"` in `config.toml`. This checklist uses the English labels. On the Indonesian interface the same controls carry translated labels, so check both languages when a label changes.

## RC13 regression
- [ ] Before installing, create `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LukeCapture` pointing at `notepad.exe`. Uninstall, then confirm the value is **still there**. (rc12 deleted it.)
- [ ] Start the app, then run the installer again: the wizard asks you to close the app and does not overwrite files.
- [ ] Interactive install with a custom output folder, then uninstall with files in that folder: the folder and its files stay.
- [ ] Editor at 1024x768 and at 125% scaling: every top-bar label is complete, including "Save As...". (rc12 cut it to "Save Seba...".)
- [ ] Hold `Ctrl` while dragging a line, an arrow, a rectangle, and an ellipse: line and arrow snap to 45-degree steps, rect and ellipse become square, pen stays free.
- [ ] Hover a slider and turn the wheel: the value moves in small steps, and one wheel burst is one `Ctrl+Z`.
- [ ] CLI `LukeCapture.exe --delay 5 --fullscreen`: the capture starts about five seconds later and the screenshot holds no countdown window.

## RC14/RC15 regression
- [ ] Start the Hub, then run the silent update/installer: the app closes cleanly and the upgrade completes; no abort dialog, config and captures intact.
- [ ] Create `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\LukeCapture` pointing at `notepad.exe`, uninstall through MSI, and confirm the value is still there. Repeat with a missing `C:\dummy\LukeCapture.exe` value: that one is removed.
- [ ] Install through MSI, then run the setup.exe installer: it refuses and names the MSI install. Uninstall MSI, install setup.exe, then run the MSI: it refuses the same way. Apps & features shows one entry throughout.
- [ ] CLI: `LukeCapture.exe --version junk`, `--delay 3 --help`, and `--fullscreen junk` each exit non-zero with an error and no GUI. `--delay 3 --fullscreen` still captures after about three seconds. `--help` shows the required arguments in the interface language.
- [ ] Save `config.toml` from Notepad as UTF-16: settings load. Empty the file to 0 bytes: the corrupt-config dialog appears and the file is not overwritten.
- [ ] Portable update: replace the staged `.exe.new` with another file before the swap finishes; the update refuses on hash mismatch and the old version still runs.
- [ ] Editor and Review at 125% scaling: no clipped top-bar or transport labels.
