# Research and Clean-Room Report
Catalog: 80 repos verified through GitHub API in RESEARCH-CATALOG.md.
Deep metadata audit: getopenscreen/openscreen (TS MIT), Razee4315/Vuoom (Rust Apache-2.0), ShareX (C# GPL-3.0, concept only, no code copied), velvet-cast (Rust MIT), Silq (Rust MIT), Recordly (TS AGPL, concept only), capptivo (TS MIT), screenstudio-unpacked (Python MIT), xcap (Rust Apache-2.0), Kiri (Rust MIT), clipy (Rust Apache-2.0), filmcraft (Rust Apache-2.0).
Adopted light: telemetry sidecar, critically-damped spring zoom math, compositor-paced preset FPS, MF fallback/no hardware transform, pin-to-screen concept, recent captures, Indonesian hub/settings/pre-record.
Rejected/deferred: Electron/Tauri/WebView2, wgpu/DX12/Vulkan requirement, LZ4-XOR raw recording (CPU/disk risk on i3 Gen2 without physical proof), full NLE timeline, AI features, large wallpaper packs.
RC3 weaknesses: overlay mode bar incomplete, editor layout needs physical iteration, video studio effects export not complete, OpenGL old Intel unproven.
License: GPL/AGPL concept/UX/API compatibility only; MIT/Apache ideas rewritten idiomatically.

## Source-tree audit addendum (23 Dec 2026)
Verified recursive Git trees via GitHub API: OpenScreen 2,724 files (crates/compositor cursor/export/timeline), Vuoom 633 (DESIGN_SYSTEM/MOTION/PERFORMANCE, crates/vuoom-capture/audio/camera), ShareX 3,367 (concept only GPL), velvet-cast 23 (src/recorder.rs), Silq 152 (capture pacer/input_hook/region/session), Recordly 3,265 (concept only AGPL), capptivo 750, screenstudio-unpacked 40 (docs/architecture, verify_export), xcap 136 (WGC/window/monitor examples), Kiri 860, clipy 899, filmcraft 1,719 (engine export/timeline). This is architecture evidence, not a claim every source file was read line by line.

Key source/docs read via GitHub contents API: Vuoom DESIGN_SYSTEM.md, MOTION.md, PERFORMANCE.md; OpenScreen architecture-overview.md; Silq capture/pacer.rs; xcap window_capture.rs. Concepts rewritten, no GPL/AGPL code copied.

## Adoption status by rc13

Patterns that are now in the product, rewritten from behaviour only:

- Flameshot-class input: arrow-key nudge of the selected object with one undo
  step per burst; `Ctrl` held during a drag locks the draft geometry
  (45-degree lines, square boxes); mouse wheel over a slider changes its value,
  and one wheel burst is one undo step.
- `--delay <seconds>` as a capture prefix, so hover states and menus can be
  captured without a countdown window of our own in the frame.
- Top bar sized from measured text instead of a fixed per-button budget.

Deliberately not adopted, with the reason:

- `Space` as a panel toggle: `Space` already pans the canvas.
- Italic text preview: egui has no italic family, and a shear transform would
  look worse than the missing style.
- Live VU meters: the meter and the encoder read the same `SourceSettings`
  snapshot, so a live meter would be a lie.
- `IMFSample` pooling in the MF writer: the sink writer holds the sample, and a
  legal pool needs `MFCreateVideoSampleFromSurface` plus an `ID3D11Texture2D`
  that Intel HD 3000 may not provide.
- Any GPL or AGPL source copy. Concepts and UX only, rewritten in Rust.
