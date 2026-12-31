//! Video Editor RC9: 3 zona ala CapCut.
//! Header tipis (Kembali/Menu Utama/Export), preview lega dengan
//! Play/Pause besar + crop interaktif seret sudut, timeline
//! thumbnail + playhead + handle trim + aksi Split/Hapus
//! Bagian/Kecepatan/Audio/Crop/Undo/Redo.
//! Decode preview + thumbnail berjalan di worker thread; UI
//! hanya mengunggah tekstur. Export MP4/GIF native tanpa FFmpeg;
//! tombol teknis FFmpeg hanya tampil bila FFmpeg terdeteksi.

use crate::editor_video::windows_audio_preview::AudioPreview;
use crate::editor_video::windows_export::{audio_peaks, export_gif_native, export_mp4_native};
use crate::editor_video::windows_reader::SourceReader;
use crate::editor_video::{
    PlaybackSpeed, TimeRange, TimelineState, VideoEdit, duration_from_hns, format_mm_ss, same_path,
    segment_at,
};
use crate::encode::{
    CommandSpec, LosslessTrimRequest, RemuxKind, RemuxRequest, WebmRequest, ffmpeg_candidates,
    first_existing_candidate, lossless_trim_args, parse_ffmpeg_progress_line, remux_args,
    webm_args,
};
use crate::geometry::Rect as SourceRect;
use crate::image_buffer::ImageBuffer;
use eframe::egui;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const THUMB_COUNT: usize = 24;

enum PreviewMsg {
    Frame(u64, Result<ImageBuffer, String>),
    Thumb(usize, ImageBuffer),
    Peaks(Vec<f32>),
}

enum ExportMsg {
    Progress(f32),
    Done(Result<(String, PathBuf), String>),
}

#[derive(Clone, Copy, PartialEq)]
enum TimelineDrag {
    Seek,
    TrimStart,
    TrimEnd,
}

#[derive(Clone, Copy, PartialEq)]
enum CropDragMode {
    Move,
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

struct CropDrag {
    mode: CropDragMode,
    start_pointer: egui::Pos2,
    start_crop: SourceRect,
    /// Undo snapshot is taken lazily on the first real change,
    /// not on drag start / entering crop mode.
    undo_taken: bool,
}

pub struct VideoEditorApp {
    source: PathBuf,
    from_review: bool,
    saved: bool,
    language: String,
    duration: Duration,
    source_width: u32,
    source_height: u32,
    has_audio: bool,
    edit: VideoEdit,
    split_points: Vec<Duration>,
    undo_stack: Vec<(VideoEdit, Vec<Duration>)>,
    redo_stack: Vec<(VideoEdit, Vec<Duration>)>,
    playhead: Duration,
    playing: bool,
    last_tick: Option<Instant>,
    texture: Option<egui::TextureHandle>,
    frame_error: Option<String>,
    preview_request_tx: mpsc::Sender<(u64, Duration)>,
    preview_rx: mpsc::Receiver<PreviewMsg>,
    next_request_id: u64,
    displayed_request_id: u64,
    last_requested_at: Option<Instant>,
    last_requested_time: Option<Duration>,
    thumbs: Vec<Option<egui::TextureHandle>>,
    crop_mode: bool,
    crop_drag: Option<CropDrag>,
    timeline_drag: Option<TimelineDrag>,
    status: String,
    exporting: bool,
    export_progress: f32,
    export_rx: Option<mpsc::Receiver<ExportMsg>>,
    export_cancel: Option<Arc<AtomicBool>>,
    child: Option<Child>,
    child_rx: Option<mpsc::Receiver<String>>,
    ffmpeg: Option<PathBuf>,
    style_applied: bool,
    finished: bool,
    timeline: TimelineState,
    peaks: Vec<f32>,
    last_export: Option<PathBuf>,
    volume_undo_taken: bool,
    /// RC11: audio preview nyata (waveOut) mengikuti playhead;
    /// None bila belum Play atau audio gagal/tidak ada.
    audio_preview: Option<AudioPreview>,
    /// Cooldown penjaga drift agar tidak seek beruntun.
    last_audio_resync: Option<Instant>,
    /// Status kegagalan audio hanya ditampilkan sekali agar
    /// tidak menimpa toast aksi lain berulang-ulang.
    audio_error_shown: bool,
    /// Floating toast overlay mirroring the latest status.
    toast: Option<(String, Instant)>,
    last_status_seen: String,
    /// Playhead position when audio was paused, for resume.
    audio_paused_at: Option<Duration>,
    last_volume_change: Option<Instant>,
    trim_undo_taken: bool,
}

impl VideoEditorApp {
    pub fn new(source: PathBuf, from_review: bool, saved: bool) -> Result<Self, String> {
        let language = crate::app::windows::load_ui_prefs().language;
        // Probe singkat di UI thread hanya untuk metadata;
        // decode frame/thumbnail sepenuhnya di worker.
        let reader = SourceReader::open(&source)?;
        let (duration, width, height, has_audio) = (
            reader.info.duration,
            reader.info.width,
            reader.info.height,
            reader.info.has_audio,
        );
        drop(reader);
        let edit = VideoEdit::new(duration, width, height).map_err(|error| {
            format!(
                "{}: {}\n{error}",
                crate::app::pick(
                    &language,
                    "Video tidak dapat dibuka",
                    "Could not open video"
                ),
                source.display()
            )
        })?;
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
            .unwrap_or_default();
        let candidates = ffmpeg_candidates(Some(&exe_dir), std::env::var_os("PATH").as_deref());
        let ffmpeg = first_existing_candidate(&candidates, |path| path.is_file())
            .map(|candidate| candidate.path.clone());

        let (request_tx, request_rx) = mpsc::channel::<(u64, Duration)>();
        let (preview_tx, preview_rx) = mpsc::channel::<PreviewMsg>();
        let worker_source = source.clone();
        std::thread::spawn(move || {
            let Ok(reader) = SourceReader::open(&worker_source) else {
                return;
            };
            let mut thumb_index = 0usize;
            // RC14: posisi frame terakhir yang di-decode. Dipakai
            // untuk memilih antara decode berurutan (murah) dan seek
            // (mahal). rc13 selalu seek per frame -> pratinjau
            // tersendat dan patah-patah.
            let mut decoder_pos: Option<Duration> = None;
            loop {
                // Permintaan frame terbaru menang; yang lama dibuang.
                let mut latest: Option<(u64, Duration)> = None;
                match request_rx.recv_timeout(Duration::from_millis(75)) {
                    Ok(request) => latest = Some(request),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
                while let Ok(request) = request_rx.try_recv() {
                    latest = Some(request);
                }
                if let Some((id, time)) = latest {
                    let contiguous = decoder_pos.is_some_and(|pos| {
                        time >= pos.saturating_sub(Duration::from_millis(20))
                            && time <= pos + Duration::from_millis(700)
                    });
                    let mut decoded: Option<Result<ImageBuffer, String>> = None;
                    if contiguous {
                        for _ in 0..8 {
                            match reader.next_sample() {
                                Ok(Some((timestamp, frame))) => {
                                    let at = duration_from_hns(timestamp);
                                    decoder_pos = Some(at);
                                    if at + Duration::from_millis(15) >= time {
                                        decoded = Some(Ok(frame));
                                        break;
                                    }
                                }
                                Ok(None) => {
                                    decoder_pos = None;
                                    break;
                                }
                                Err(error) => {
                                    decoded = Some(Err(error));
                                    decoder_pos = None;
                                    break;
                                }
                            }
                        }
                    }
                    let frame = match decoded {
                        Some(result) => result,
                        None => {
                            let result = reader.frame_at(time);
                            if result.is_ok() {
                                decoder_pos = Some(time);
                            }
                            result
                        }
                    };
                    // Proxy preview: cap the texture width so
                    // scrubbing a 4K source does not upload
                    // full-resolution frames every request.
                    let frame = frame.map(|image| image.downscale_max_width(1280));
                    if preview_tx.send(PreviewMsg::Frame(id, frame)).is_err() {
                        break;
                    }
                    continue;
                }
                if thumb_index == THUMB_COUNT {
                    // Waveform sekali sesudah thumbnail.
                    thumb_index += 1;
                    let peaks = audio_peaks(&worker_source, 240);
                    if preview_tx.send(PreviewMsg::Peaks(peaks)).is_err() {
                        break;
                    }
                    continue;
                }
                if thumb_index < THUMB_COUNT {
                    decoder_pos = None;
                    let time = duration.mul_f64((thumb_index as f64 + 0.5) / THUMB_COUNT as f64);
                    if let Ok(frame) = reader.frame_at(time) {
                        let thumb = frame.downscale_max_width(160);
                        if preview_tx
                            .send(PreviewMsg::Thumb(thumb_index, thumb))
                            .is_err()
                        {
                            break;
                        }
                    }
                    thumb_index += 1;
                }
            }
        });

        let mut status = crate::app::pick(
            &language,
            "Siap. Geser garis merah untuk memilih bagian, lalu Export Video.",
            "Ready. Drag the red line to choose a part, then Export Video.",
        )
        .to_string();
        let mut split_points: Vec<Duration> = Vec::new();
        let mut playhead = Duration::ZERO;
        // RC11 screenshot CI: LUKE_CAPTURE_CI_VIDEO_SPLIT=1
        // membuka editor dengan dua titik potong contoh dan
        // segmen tengah terpilih (highlight + garis potong +
        // Hapus Bagian aktif) agar state Split bisa ditangkap
        // screenshot CI tanpa klik manual.
        // Ambang >=2 dtk (bukan 3): MP4 uji CI tepat +-3,0 dtk
        // rawan jatuh di bawah 3,0 karena pembulatan durasi.
        if std::env::var("LUKE_CAPTURE_CI_VIDEO_SPLIT").as_deref() == Ok("1")
            && duration >= Duration::from_secs(2)
        {
            let first = duration.mul_f64(1.0 / 3.0);
            let second = duration.mul_f64(2.0 / 3.0);
            split_points = vec![first, second];
            playhead = duration.mul_f64(0.5);
            status = format!(
                "{} {}–{}",
                crate::app::pick(&language, "Segmen terpilih", "Selected segment"),
                format_mm_ss(first),
                format_mm_ss(second)
            );
        }

        Ok(Self {
            status,
            source,
            from_review,
            saved,
            language,
            duration,
            source_width: width,
            source_height: height,
            has_audio,
            edit,
            split_points,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            playhead,
            playing: false,
            last_tick: None,
            texture: None,
            frame_error: None,
            preview_request_tx: request_tx,
            preview_rx,
            next_request_id: 0,
            displayed_request_id: 0,
            last_requested_at: None,
            last_requested_time: None,
            thumbs: (0..THUMB_COUNT).map(|_| None).collect(),
            crop_mode: false,
            crop_drag: None,
            timeline_drag: None,
            exporting: false,
            export_progress: 0.0,
            export_rx: None,
            export_cancel: None,
            child: None,
            child_rx: None,
            ffmpeg,
            style_applied: false,
            finished: false,
            timeline: TimelineState::new(duration, 30.0).unwrap_or(TimelineState {
                duration,
                playhead: Duration::ZERO,
                pixels_per_second: 50.0,
                viewport_start: Duration::ZERO,
                fps: 30.0,
            }),
            peaks: Vec::new(),
            last_export: None,
            volume_undo_taken: false,
            audio_preview: None,
            last_audio_resync: None,
            audio_error_shown: false,
            toast: None,
            last_status_seen: String::new(),
            audio_paused_at: None,
            last_volume_change: None,
            trim_undo_taken: false,
        })
    }

    fn t(&self, id: &'static str, en: &'static str) -> &'static str {
        crate::app::pick(&self.language, id, en)
    }

    fn push_undo(&mut self) {
        // Dedupe: pushing a state identical to the top entry
        // (same speed re-clicked, click without drag, entering
        // crop mode) must not create a phantom undo step.
        if self
            .undo_stack
            .last()
            .is_some_and(|(edit, splits)| *edit == self.edit && *splits == self.split_points)
        {
            return;
        }
        self.undo_stack
            .push((self.edit.clone(), self.split_points.clone()));
        if self.undo_stack.len() > 50 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    /// After undo/redo the playhead may sit in a removed range
    /// or outside the restored trim; snap it before audio or
    /// preview use it.
    fn snap_playhead_to_kept(&mut self) {
        self.playhead = self.edit.snap_to_kept(
            self.playhead
                .clamp(self.edit.trim_start, self.edit.trim_end),
        );
        self.request_frame(true);
    }

    fn undo(&mut self) {
        if let Some((edit, splits)) = self.undo_stack.pop() {
            self.redo_stack
                .push((self.edit.clone(), self.split_points.clone()));
            if self.redo_stack.len() > 50 {
                self.redo_stack.remove(0);
            }
            self.edit = edit;
            self.split_points = splits;
            self.status = self.t("Undo berhasil.", "Undo done.").to_string();
            self.snap_playhead_to_kept();
            self.restart_audio_if_playing();
        }
    }

    fn redo(&mut self) {
        if let Some((edit, splits)) = self.redo_stack.pop() {
            self.undo_stack
                .push((self.edit.clone(), self.split_points.clone()));
            if self.undo_stack.len() > 50 {
                self.undo_stack.remove(0);
            }
            self.edit = edit;
            self.split_points = splits;
            self.status = self.t("Redo berhasil.", "Redo done.").to_string();
            self.snap_playhead_to_kept();
            self.restart_audio_if_playing();
        }
    }

    /// Volume efektif (mute = 0) sebagai persen 0–200 untuk
    /// audio preview; kontrol yang sama mengatur export.
    fn volume_percent(&self) -> u32 {
        (self.edit.effective_volume() * 100.0)
            .round()
            .clamp(0.0, 200.0) as u32
    }

    /// RC11: mulai audio preview dari playhead (waktu sumber).
    /// Kegagalan ditampilkan jujur sekali; video tetap jalan.
    fn start_audio_preview(&mut self) {
        self.audio_preview = None;
        if !self.has_audio {
            if !self.audio_error_shown {
                self.audio_error_shown = true;
                self.status = self
                    .t(
                        "Video ini tidak punya audio; pratinjau berjalan tanpa suara.",
                        "This video has no audio; preview runs silently.",
                    )
                    .to_string();
            }
            return;
        }
        match AudioPreview::start_with_speed(
            &self.source,
            self.playhead,
            self.volume_percent(),
            self.edit.speed.factor(),
        ) {
            Ok(preview) => {
                self.audio_preview = Some(preview);
                self.audio_error_shown = false;
            }
            Err(error) => {
                crate::logging::log(&format!("audio preview editor: {error}"));
                if !self.audio_error_shown {
                    self.audio_error_shown = true;
                    self.status = format!(
                        "{}: {error}",
                        self.t(
                            "Audio pratinjau gagal diputar, video tetap berjalan",
                            "Preview audio failed to play, video keeps running"
                        )
                    );
                }
            }
        }
    }

    fn pause_audio_preview(&mut self) {
        self.audio_paused_at = Some(self.playhead);
        if let Some(preview) = &mut self.audio_preview {
            preview.pause();
        }
    }

    /// Selaraskan audio ke playhead sesudah seek/J/K/L/scrub
    /// atau lompatan melewati bagian terhapus.
    fn sync_audio_to_playhead(&mut self) {
        if self.playing
            && let Some(preview) = &mut self.audio_preview
        {
            preview.seek(self.playhead);
        }
    }

    fn restart_audio_if_playing(&mut self) {
        if self.playing {
            self.start_audio_preview();
        }
    }

    fn request_frame(&mut self, force: bool) {
        let now = Instant::now();
        let throttled = self
            .last_requested_at
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(40));
        let same_time = self.last_requested_time == Some(self.playhead);
        if !force && (throttled || same_time) {
            return;
        }
        self.next_request_id += 1;
        let id = self.next_request_id;
        if self.preview_request_tx.send((id, self.playhead)).is_ok() {
            self.last_requested_at = Some(now);
            self.last_requested_time = Some(self.playhead);
        }
    }

    fn poll_preview(&mut self, ctx: &egui::Context) {
        while let Ok(message) = self.preview_rx.try_recv() {
            match message {
                PreviewMsg::Frame(id, Ok(frame)) => {
                    if id >= self.displayed_request_id {
                        self.displayed_request_id = id;
                        self.frame_error = None;
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [frame.width as usize, frame.height as usize],
                            &frame.rgba,
                        );
                        match &mut self.texture {
                            Some(texture) => texture.set(image, egui::TextureOptions::LINEAR),
                            None => {
                                self.texture = Some(ctx.load_texture(
                                    "video-preview",
                                    image,
                                    egui::TextureOptions::LINEAR,
                                ));
                            }
                        }
                    }
                }
                PreviewMsg::Frame(id, Err(error)) => {
                    if id >= self.displayed_request_id {
                        self.frame_error = Some(error);
                    }
                }
                PreviewMsg::Peaks(peaks) => {
                    self.peaks = peaks;
                }
                PreviewMsg::Thumb(index, frame) => {
                    if index < self.thumbs.len() && self.thumbs[index].is_none() {
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [frame.width as usize, frame.height as usize],
                            &frame.rgba,
                        );
                        self.thumbs[index] = Some(ctx.load_texture(
                            format!("timeline-thumb-{index}"),
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                }
            }
        }
    }

    fn advance_playback(&mut self) {
        if !self.playing {
            self.last_tick = None;
            return;
        }
        let now = Instant::now();
        if let Some(last) = self.last_tick {
            let delta = now.duration_since(last).mul_f64(self.edit.speed.factor());
            let mut next = self.playhead + delta;
            // RC12: lompat melewati bagian terhapus memakai segmen yang
            // dipertahankan, bukan removed_ranges mentah.
            let snapped = self.edit.snap_to_kept(next);
            let jumped_removed = snapped != next;
            next = snapped;
            let reached_end = next >= self.edit.trim_end;
            if reached_end {
                next = self.edit.trim_end;
                self.playing = false;
            }
            self.playhead = next;
            if reached_end {
                self.pause_audio_preview();
            } else if jumped_removed {
                // Audio ikut melompat melewati bagian terhapus.
                self.sync_audio_to_playhead();
            } else if self.audio_preview.as_ref().is_some_and(|p| p.ended()) {
                // Audio ended/failed early: stop drift-seeking
                // it, surface once, keep video playing silently.
                self.audio_preview = None;
                if !self.audio_error_shown
                    && self.playhead + Duration::from_secs(1) < self.edit.trim_end
                {
                    self.audio_error_shown = true;
                    self.status = self
                        .t(
                            "Audio pratinjau berhenti; video tetap berjalan tanpa suara.",
                            "Preview audio stopped; video keeps running silently.",
                        )
                        .to_string();
                }
            } else if let Some(preview) = &self.audio_preview {
                // Jaga sinkron: selisih >0,5 detik di-seek ulang
                // ke playhead (audio kini ikut kecepatan edit,
                // jadi ini hanya jaring pengaman).
                let drift = preview.position().abs_diff(self.playhead);
                let cooldown_done = self
                    .last_audio_resync
                    .is_none_or(|at| now.duration_since(at) >= Duration::from_secs(2));
                if drift > Duration::from_millis(500) && cooldown_done {
                    self.last_audio_resync = Some(now);
                    self.sync_audio_to_playhead();
                }
            }
        }
        self.last_tick = Some(now);
    }

    fn output_path(&self, suffix: &str, extension: &str) -> PathBuf {
        let stem = self
            .source
            .file_stem()
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_else(|| "video".to_string());
        let review_dir = crate::paths::review_temp_dir();
        let in_review_temp = self
            .source
            .parent()
            .is_some_and(|parent| same_path(parent, &review_dir));
        if in_review_temp {
            let config = crate::config::Config::load(&crate::config::default_config_path())
                .unwrap_or_default();
            config
                .resolved_output_directory()
                .join(format!("{stem}-{suffix}.{extension}"))
        } else {
            self.source
                .with_file_name(format!("{stem}-{suffix}.{extension}"))
        }
    }

    fn choose_output(&self, suffix: &str, extension: &str) -> Option<PathBuf> {
        let default_output = self.output_path(suffix, extension);
        if crate::app::windows::load_ui_prefs().ask_save_location {
            let initial_dir = crate::app::windows::last_save_dir_or(
                default_output
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(".")),
            );
            let default_name = default_output
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("video-{suffix}.{extension}"));
            crate::app::windows::save_as_dialog(
                self.t("Simpan hasil export", "Save export result"),
                &initial_dir,
                &default_name,
                if extension == "gif" { "GIF" } else { "MP4" },
                if extension == "gif" { "*.gif" } else { "*.mp4" },
                extension,
            )
        } else {
            Some(default_output)
        }
    }

    fn start_native_export(&mut self, gif: bool) {
        if self.exporting || self.child.is_some() {
            return;
        }
        let Some(output) = self.choose_output(
            if gif { "animasi" } else { "edit" },
            if gif { "gif" } else { "mp4" },
        ) else {
            self.status = self
                .t("Export dibatalkan.", "Export cancelled.")
                .to_string();
            return;
        };
        if same_path(&output, &self.source) {
            self.status = self
                .t(
                    "Nama hasil sama dengan video sumber; pilih nama lain.",
                    "The output name matches the source video; choose another name.",
                )
                .to_string();
            return;
        }
        let (tx, rx) = mpsc::channel::<ExportMsg>();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let source = self.source.clone();
        let edit = self.edit.clone();
        let language = self.language.clone();
        let output_for_done = output.clone();
        std::thread::spawn(move || {
            let progress_tx = tx.clone();
            let mut progress = move |value: f32| {
                let _ = progress_tx.send(ExportMsg::Progress(value));
            };
            let result = if gif {
                export_gif_native(&source, &output, &edit, &worker_cancel, &mut progress).map(
                    |(_frames, truncated)| {
                        if truncated {
                            format!(
                                "{} {} ({})",
                                crate::app::pick(
                                    &language,
                                    "Video berhasil disimpan:",
                                    "Video saved successfully:"
                                ),
                                output.display(),
                                crate::app::pick(
                                    &language,
                                    "dibatasi 60 detik pertama",
                                    "limited to the first 60 seconds",
                                )
                            )
                        } else {
                            format!(
                                "{} {}",
                                crate::app::pick(
                                    &language,
                                    "Video berhasil disimpan:",
                                    "Video saved successfully:"
                                ),
                                output.display()
                            )
                        }
                    },
                )
            } else {
                export_mp4_native(&source, &output, &edit, &worker_cancel, &mut progress).map(
                    |_report| {
                        format!(
                            "{} {}",
                            crate::app::pick(
                                &language,
                                "Video berhasil disimpan:",
                                "Video saved successfully:"
                            ),
                            output.display()
                        )
                    },
                )
            };
            let _ = tx.send(ExportMsg::Done(
                result.map(|message| (message, output_for_done)),
            ));
        });
        self.export_rx = Some(rx);
        self.export_cancel = Some(cancel);
        self.exporting = true;
        self.export_progress = 0.0;
        self.playing = false;
        self.pause_audio_preview();
        self.status = if gif {
            self.t("Membuat GIF...", "Creating GIF...").to_string()
        } else {
            self.t("Mengekspor video...", "Exporting video...")
                .to_string()
        };
    }

    fn poll_export(&mut self) {
        if let Some(rx) = &self.export_rx {
            while let Ok(message) = rx.try_recv() {
                match message {
                    ExportMsg::Progress(value) => self.export_progress = value.clamp(0.0, 1.0),
                    ExportMsg::Done(result) => {
                        self.exporting = false;
                        self.export_cancel = None;
                        self.status = match result {
                            Ok((message, path)) => {
                                self.last_export = Some(path);
                                message
                            }
                            Err(error) => {
                                format!("{}: {error}", self.t("Export gagal", "Export failed"))
                            }
                        };
                    }
                }
            }
            if !self.exporting {
                self.export_rx = None;
            }
        }
        if let Some(rx) = &self.child_rx {
            while let Ok(line) = rx.try_recv() {
                if let Some(progress) =
                    parse_ffmpeg_progress_line(&line, Some(self.edit.output_duration()))
                    && let Some(percent) = progress.percent
                {
                    self.export_progress = (percent / 100.0).clamp(0.0, 1.0) as f32;
                }
            }
        }
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.child = None;
                    self.child_rx = None;
                    self.exporting = false;
                    self.status = if status.success() {
                        self.t(
                            "Selesai. Hasil tersimpan di folder video sumber.",
                            "Done. Saved next to the source video.",
                        )
                        .to_string()
                    } else {
                        format!(
                            "{} ({status}). {}",
                            self.t("Export teknis gagal", "Technical export failed"),
                            self.t("Coba Export Video biasa.", "Try the regular Export Video.")
                        )
                    };
                }
                Ok(None) => {}
                Err(error) => {
                    self.child = None;
                    self.child_rx = None;
                    self.exporting = false;
                    self.status = format!("{}: {error}", self.t("Export gagal", "Export failed"));
                }
            }
        }
    }

    fn run_ffmpeg_command(&mut self, spec: CommandSpec) {
        let mut command = spec.to_command();
        command
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .stdin(Stdio::null());
        match command.spawn() {
            Ok(mut child) => {
                let (tx, rx) = mpsc::channel::<String>();
                if let Some(stderr) = child.stderr.take() {
                    std::thread::spawn(move || {
                        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                            if tx.send(line).is_err() {
                                break;
                            }
                        }
                    });
                }
                self.child = Some(child);
                self.child_rx = Some(rx);
                self.exporting = true;
                self.export_progress = 0.0;
                self.status = self.t("Mengekspor...", "Exporting...").to_string();
            }
            Err(error) => {
                self.status = format!("{}: {error}", self.t("Export gagal", "Export failed"));
            }
        }
    }

    fn start_ffmpeg_export(&mut self, kind: &str) {
        if self.exporting {
            return;
        }
        let Some(ffmpeg) = self.ffmpeg.clone() else {
            return;
        };
        let spec = match kind {
            "lossless" => {
                if !self.edit.is_lossless_trim_possible() {
                    self.status = self
                        .t(
                            "Trim lossless hanya untuk potong ujung tanpa crop/kecepatan/volume. Pakai Export Video.",
                            "Lossless trim only works for end trims without crop/speed/volume. Use Export Video.",
                        )
                        .to_string();
                    return;
                }
                lossless_trim_args(
                    &ffmpeg,
                    &LosslessTrimRequest {
                        input: self.source.clone(),
                        output: self.output_path("trim", "mp4"),
                        range: TimeRange {
                            start: self.edit.trim_start,
                            end: self.edit.trim_end,
                        },
                        overwrite: true,
                    },
                )
            }
            "webm" => webm_args(
                &ffmpeg,
                &WebmRequest {
                    input: self.source.clone(),
                    output: self.output_path("edit", "webm"),
                    segments: self.edit.kept_segments(),
                    crop: self.edit.encoder_crop(),
                    volume: self.edit.volume,
                    muted: self.edit.muted,
                    speed: self.edit.speed,
                    has_audio: self.has_audio,
                    crf: 32,
                    overwrite: true,
                },
            ),
            _ => remux_args(
                &ffmpeg,
                &RemuxRequest {
                    input: self.source.clone(),
                    output: self.output_path("fragmented", "mp4"),
                    kind: RemuxKind::FragmentedMp4,
                    overwrite: true,
                },
            ),
        };
        match spec {
            Ok(spec) => self.run_ffmpeg_command(spec),
            Err(error) => {
                self.status = format!("{}: {error}", self.t("Export gagal", "Export failed"));
            }
        }
    }

    /// Spawn another Luke Capture mode and report failure.
    /// The shared helper only logs/shows a box and returns
    /// nothing, so the editor closed even when the next window
    /// never opened. Here the editor stays open on failure.
    fn spawn_mode(&mut self, mode: &str, arguments: &[&str]) -> bool {
        let result = std::env::current_exe().and_then(|exe| {
            let mut command = std::process::Command::new(exe);
            command.arg(mode);
            for argument in arguments {
                if !argument.is_empty() {
                    command.arg(argument);
                }
            }
            command.spawn()
        });
        match result {
            Ok(child) => {
                assign_child_to_supervisor_job(&child);
                true
            }
            Err(error) => {
                self.status = format!(
                    "{} {mode}: {error}",
                    self.t("Gagal membuka", "Could not open")
                );
                false
            }
        }
    }

    fn go_back(&mut self, ctx: &egui::Context) {
        let path = self.source.display().to_string();
        let spawned = if self.from_review {
            if self.saved {
                self.spawn_mode("--review", &[&path, "--saved"])
            } else {
                self.spawn_mode("--review", &[&path])
            }
        } else {
            self.spawn_mode("--hub", &[])
        };
        if !spawned {
            return;
        }
        self.audio_preview = None;
        self.playing = false;
        self.finished = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn go_home(&mut self, ctx: &egui::Context) {
        if !self.spawn_mode("--hub", &[]) {
            return;
        }
        self.audio_preview = None;
        self.playing = false;
        self.finished = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

impl VideoEditorApp {
    fn zoom_factor(&self) -> f64 {
        (self.timeline.pixels_per_second / 50.0).clamp(1.0, 16.0)
    }

    fn visible_range(&self) -> (f64, f64) {
        let total = self.duration.as_secs_f64().max(0.001);
        let visible = total / self.zoom_factor();
        let start = self
            .timeline
            .viewport_start
            .as_secs_f64()
            .clamp(0.0, (total - visible).max(0.0));
        (start, visible)
    }

    fn time_to_x(&self, rect: egui::Rect, time: Duration) -> f32 {
        let (start, visible) = self.visible_range();
        rect.left() + rect.width() * ((time.as_secs_f64() - start) / visible) as f32
    }

    fn x_to_time(&self, rect: egui::Rect, x: f32) -> Duration {
        let (start, visible) = self.visible_range();
        let fraction = ((x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0) as f64;
        Duration::from_secs_f64(
            (start + visible * fraction).clamp(0.0, self.duration.as_secs_f64()),
        )
    }

    fn zoom_timeline(&mut self, factor: f64) {
        let current = self.timeline.pixels_per_second;
        self.timeline
            .set_zoom((current * factor).clamp(50.0, 800.0));
        // Jaga playhead terlihat sesudah zoom.
        let (start, visible) = self.visible_range();
        let playhead = self.playhead.as_secs_f64();
        if playhead < start || playhead > start + visible {
            let new_start = (playhead - visible / 2.0).max(0.0);
            self.timeline.viewport_start = Duration::from_secs_f64(new_start);
        }
    }

    fn header(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        ui.horizontal(|ui| {
            if ui
                .button(format!("← {}", self.t("Kembali", "Back")))
                .on_hover_text(self.t(
                    "Kembali ke Review rekaman yang sama",
                    "Back to the same recording Review",
                ))
                .clicked()
            {
                self.go_back(ctx);
            }
            if ui
                .button(self.t("Menu Utama", "Main Menu"))
                .on_hover_text(self.t(
                    "Ke menu utama Luke Capture",
                    "Go to the Luke Capture main menu",
                ))
                .clicked()
            {
                self.go_home(ctx);
            }
            let name = self
                .source
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            ui.label(
                egui::RichText::new(format!("{name}  ·  {}", format_mm_ss(self.duration))).strong(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let export = egui::Button::new(
                    egui::RichText::new(self.t("Export Video", "Export Video"))
                        .strong()
                        .color(egui::Color32::WHITE),
                )
                .fill(egui::Color32::from_rgb(0x0F, 0x76, 0x6E))
                .min_size(egui::vec2(150.0, 36.0));
                if ui
                    .add_enabled(!self.exporting, export)
                    .on_hover_text(self.t(
                        "Simpan hasil edit sebagai MP4",
                        "Save the edited result as MP4",
                    ))
                    .clicked()
                {
                    self.start_native_export(false);
                }
                if ui
                    .add_enabled(
                        !self.exporting,
                        egui::Button::new(self.t("Export GIF", "Export GIF"))
                            .min_size(egui::vec2(110.0, 36.0)),
                    )
                    .on_hover_text(self.t(
                        "Simpan sebagai GIF animasi (maks 60 detik)",
                        "Save as an animated GIF (max 60 seconds)",
                    ))
                    .clicked()
                {
                    self.start_native_export(true);
                }
                // Tombol teknis hanya bila FFmpeg ada; tanpa
                // FFmpeg tidak ada teks developer sama sekali.
                if self.ffmpeg.is_some() {
                    ui.menu_button(self.t("Lainnya", "More"), |ui| {
                        if ui
                            .button(self.t("Trim lossless (cepat)", "Lossless trim (fast)"))
                            .clicked()
                        {
                            ui.close();
                            self.start_ffmpeg_export("lossless");
                        }
                        if ui.button(self.t("Export WebM", "Export WebM")).clicked() {
                            ui.close();
                            self.start_ffmpeg_export("webm");
                        }
                        if ui
                            .button(self.t("Remux MP4 terfragmentasi", "Remux fragmented MP4"))
                            .clicked()
                        {
                            ui.close();
                            self.start_ffmpeg_export("remux");
                        }
                    });
                }
            });
        });
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let available = ui.available_size();
        let preview_height = (available.y - 56.0).max(160.0);
        let (rect, response) = ui.allocate_exact_size(
            egui::vec2(available.x, preview_height),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, egui::Color32::from_rgb(0x11, 0x18, 0x27));
        // RC14: pratinjau menampilkan bagian hasil crop. Dulu hanya
        // bingkai crop yang digambar dan gambar tetap utuh, jadi
        // crop terasa tidak bekerja. Di dalam mode crop, gambar utuh
        // tetap dipakai supaya bingkai bisa digeser.
        let full_uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
        let (aspect, uv) = match (self.edit.crop, self.crop_mode) {
            (Some(crop), false) if crop.width > 0 && crop.height > 0 => {
                let source_w = self.source_width.max(1) as f32;
                let source_h = self.source_height.max(1) as f32;
                let left = (crop.x as f32 / source_w).clamp(0.0, 1.0);
                let top = (crop.y as f32 / source_h).clamp(0.0, 1.0);
                let right = ((crop.x as f32 + crop.width as f32) / source_w).clamp(left, 1.0);
                let bottom = ((crop.y as f32 + crop.height as f32) / source_h).clamp(top, 1.0);
                let cropped_w = (right - left) * source_w;
                let cropped_h = ((bottom - top) * source_h).max(1.0);
                (
                    (cropped_w / cropped_h).max(0.05),
                    egui::Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom)),
                )
            }
            _ => (
                self.source_width as f32 / self.source_height.max(1) as f32,
                full_uv,
            ),
        };
        let mut video_size = egui::vec2(rect.height() * aspect, rect.height());
        if video_size.x > rect.width() {
            video_size = egui::vec2(rect.width(), rect.width() / aspect);
        }
        let video_rect = egui::Rect::from_center_size(rect.center(), video_size);
        if let Some(texture) = &self.texture {
            painter.image(texture.id(), video_rect, uv, egui::Color32::WHITE);
        } else if let Some(error) = &self.frame_error {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                error,
                egui::FontId::proportional(14.0),
                egui::Color32::from_rgb(0xF8, 0x71, 0x71),
            );
        } else {
            painter.text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                self.t("Memuat pratinjau...", "Loading preview..."),
                egui::FontId::proportional(15.0),
                egui::Color32::from_rgb(0x9C, 0xA3, 0xAF),
            );
        }
        if self.crop_mode {
            self.crop_overlay(ui, &response, video_rect);
        } else if response.clicked() {
            self.toggle_play();
        }

        // Baris transport: Play/Pause besar, waktu mm:ss,
        // volume/mute hasil export.
        ui.horizontal(|ui| {
            // Vector play/pause drawn with the painter; the
            // Unicode glyphs risk tofu boxes on some fonts.
            if round_transport_button(ui, self.playing, 46.0)
                .on_hover_text(if self.playing {
                    self.t("Jeda", "Pause")
                } else {
                    self.t("Putar", "Play")
                })
                .clicked()
            {
                self.toggle_play();
            }
            let output_time = self.edit.source_to_output_nearest(self.playhead);
            ui.label(
                egui::RichText::new(format!(
                    "{} / {}",
                    format_mm_ss(output_time),
                    format_mm_ss(self.edit.output_duration())
                ))
                .size(16.0)
                .monospace(),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let volume_icon = "Volume";
                ui.menu_button(
                    format!("{volume_icon} {:.0}%", self.edit.effective_volume() * 100.0),
                    |ui| {
                        ui.label(self.t(
                            "Volume suara pratinjau dan hasil export",
                            "Preview and exported audio volume",
                        ));
                        let mut percent = (self.edit.volume * 100.0).round() as i32;
                        let before = percent;
                        let slider = ui.add(egui::Slider::new(&mut percent, 0..=200).suffix("%"));
                        if slider.drag_started() && !self.volume_undo_taken {
                            self.push_undo();
                            self.volume_undo_taken = true;
                        }
                        if slider.drag_stopped() {
                            self.volume_undo_taken = false;
                        }
                        if percent != before {
                            // Keyboard changes never fire
                            // drag_stopped, so the undo flag
                            // would stay set forever and later
                            // changes would lose their snapshot.
                            // Coalesce bursts within 800 ms,
                            // then take a fresh snapshot.
                            let now = Instant::now();
                            if self.volume_undo_taken
                                && self.last_volume_change.is_some_and(|at| {
                                    now.duration_since(at) > Duration::from_millis(800)
                                })
                            {
                                self.volume_undo_taken = false;
                            }
                            self.last_volume_change = Some(now);
                            if !self.volume_undo_taken {
                                self.push_undo();
                                self.volume_undo_taken = true;
                            }
                            let _ = self.edit.set_volume(percent as f32 / 100.0);
                            // Satu kontrol volume: langsung
                            // terdengar di pratinjau dan dipakai
                            // export.
                            let volume = self.volume_percent();
                            if let Some(preview) = &mut self.audio_preview {
                                preview.set_volume(volume);
                            }
                        }
                        let mut muted = self.edit.muted;
                        if ui
                            .checkbox(&mut muted, self.t("Bisukan suara", "Mute audio"))
                            .changed()
                        {
                            self.push_undo();
                            self.edit.muted = muted;
                            let volume = self.volume_percent();
                            if let Some(preview) = &mut self.audio_preview {
                                preview.set_volume(volume);
                            }
                        }
                    },
                )
                .response
                .on_hover_text(self.t(
                    "Atur volume/mute pratinjau dan hasil export",
                    "Set preview and export volume/mute",
                ));
            });
        });
    }

    fn toggle_play(&mut self) {
        if self.playing {
            self.playing = false;
            self.pause_audio_preview();
        } else {
            if self.playhead >= self.edit.trim_end || self.playhead < self.edit.trim_start {
                self.playhead = self.edit.trim_start;
            }
            // Bagian terhapus tidak diputar: mulai dari segmen
            // yang dipertahankan berikutnya.
            let snapped = self.edit.snap_to_kept(self.playhead);
            self.playhead = snapped;
            self.playing = true;
            self.last_tick = None;
            // Resume the paused preview when the playhead has
            // not moved; otherwise start fresh from the
            // playhead (source time).
            let can_resume = self.audio_preview.is_some()
                && self.audio_paused_at == Some(self.playhead)
                && !self.audio_preview.as_ref().is_some_and(|p| p.ended());
            if can_resume {
                let volume = self.volume_percent();
                let speed = self.edit.speed.factor();
                if let Some(preview) = &mut self.audio_preview {
                    preview.set_volume(volume);
                    preview.set_speed(speed);
                    preview.resume();
                }
            } else {
                self.start_audio_preview();
            }
            self.audio_paused_at = None;
        }
    }

    fn crop_overlay(
        &mut self,
        ui: &mut egui::Ui,
        response: &egui::Response,
        video_rect: egui::Rect,
    ) {
        let crop = self.edit.crop.unwrap_or(SourceRect {
            x: 0,
            y: 0,
            width: self.source_width,
            height: self.source_height,
        });
        let to_screen = |x: i32, y: i32| {
            egui::pos2(
                video_rect.left() + video_rect.width() * x as f32 / self.source_width.max(1) as f32,
                video_rect.top()
                    + video_rect.height() * y as f32 / self.source_height.max(1) as f32,
            )
        };
        let crop_rect = egui::Rect::from_min_max(
            to_screen(crop.x, crop.y),
            to_screen(crop.x + crop.width as i32, crop.y + crop.height as i32),
        );
        let painter = ui.painter_at(video_rect);
        let dim = egui::Color32::from_black_alpha(140);
        for area in [
            egui::Rect::from_min_max(
                video_rect.min,
                egui::pos2(video_rect.right(), crop_rect.top()),
            ),
            egui::Rect::from_min_max(
                egui::pos2(video_rect.left(), crop_rect.bottom()),
                video_rect.max,
            ),
            egui::Rect::from_min_max(
                egui::pos2(video_rect.left(), crop_rect.top()),
                egui::pos2(crop_rect.left(), crop_rect.bottom()),
            ),
            egui::Rect::from_min_max(
                egui::pos2(crop_rect.right(), crop_rect.top()),
                egui::pos2(video_rect.right(), crop_rect.bottom()),
            ),
        ] {
            if area.width() > 0.0 && area.height() > 0.0 {
                painter.rect_filled(area, 0.0, dim);
            }
        }
        painter.rect_stroke(
            crop_rect,
            0.0,
            egui::Stroke::new(2.0, egui::Color32::WHITE),
            egui::StrokeKind::Inside,
        );
        let handles = [
            crop_rect.left_top(),
            crop_rect.center_top(),
            crop_rect.right_top(),
            crop_rect.right_center(),
            crop_rect.right_bottom(),
            crop_rect.center_bottom(),
            crop_rect.left_bottom(),
            crop_rect.left_center(),
        ];
        for handle in handles {
            painter.rect_filled(
                egui::Rect::from_center_size(handle, egui::vec2(14.0, 14.0)),
                3.0,
                egui::Color32::WHITE,
            );
        }
        painter.text(
            crop_rect.center(),
            egui::Align2::CENTER_CENTER,
            format!("{}×{}", crop.width, crop.height),
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
        );

        if response.drag_started()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let modes = [
                CropDragMode::TopLeft,
                CropDragMode::Top,
                CropDragMode::TopRight,
                CropDragMode::Right,
                CropDragMode::BottomRight,
                CropDragMode::Bottom,
                CropDragMode::BottomLeft,
                CropDragMode::Left,
            ];
            let mut mode = CropDragMode::Move;
            for (handle, candidate) in handles.iter().zip(modes) {
                if handle.distance(pointer) <= 16.0 {
                    mode = candidate;
                    break;
                }
            }
            if mode == CropDragMode::Move && !crop_rect.contains(pointer) {
                self.crop_drag = None;
            } else {
                // No undo snapshot yet: a click without a real
                // crop change must not create an undo step.
                self.crop_drag = Some(CropDrag {
                    mode,
                    start_pointer: pointer,
                    start_crop: crop,
                    undo_taken: false,
                });
            }
        }
        if response.dragged()
            && let (Some(drag), Some(pointer)) = (&self.crop_drag, response.interact_pointer_pos())
        {
            let dx = ((pointer.x - drag.start_pointer.x) / video_rect.width().max(1.0)
                * self.source_width as f32)
                .round() as i32;
            let dy = ((pointer.y - drag.start_pointer.y) / video_rect.height().max(1.0)
                * self.source_height as f32)
                .round() as i32;
            let start = drag.start_crop;
            let (mut left, mut top) = (start.x, start.y);
            let (mut right, mut bottom) =
                (start.x + start.width as i32, start.y + start.height as i32);
            match drag.mode {
                CropDragMode::Move => {
                    left += dx;
                    right += dx;
                    top += dy;
                    bottom += dy;
                }
                CropDragMode::Left => left += dx,
                CropDragMode::Right => right += dx,
                CropDragMode::Top => top += dy,
                CropDragMode::Bottom => bottom += dy,
                CropDragMode::TopLeft => {
                    left += dx;
                    top += dy;
                }
                CropDragMode::TopRight => {
                    right += dx;
                    top += dy;
                }
                CropDragMode::BottomLeft => {
                    left += dx;
                    bottom += dy;
                }
                CropDragMode::BottomRight => {
                    right += dx;
                    bottom += dy;
                }
            }
            // RC10: handle kiri melewati kanan tidak melompat;
            // tepi bergerak dijepit terhadap tepi lawan.
            match drag.mode {
                CropDragMode::Left | CropDragMode::TopLeft | CropDragMode::BottomLeft => {
                    left = left.min(right - 16);
                }
                CropDragMode::Right | CropDragMode::TopRight | CropDragMode::BottomRight => {
                    right = right.max(left + 16);
                }
                _ => {}
            }
            match drag.mode {
                CropDragMode::Top | CropDragMode::TopLeft | CropDragMode::TopRight => {
                    top = top.min(bottom - 16);
                }
                CropDragMode::Bottom | CropDragMode::BottomLeft | CropDragMode::BottomRight => {
                    bottom = bottom.max(top + 16);
                }
                _ => {}
            }
            let mut width = (right - left).clamp(16, self.source_width as i32);
            let mut height = (bottom - top).clamp(16, self.source_height as i32);
            // Genapkan x/y/width/height untuk encoder NV12.
            width -= width % 2;
            height -= height % 2;
            left = left.clamp(0, (self.source_width as i32 - width).max(0));
            top = top.clamp(0, (self.source_height as i32 - height).max(0));
            left -= left % 2;
            top -= top % 2;
            let new_crop = SourceRect {
                x: left,
                y: top,
                width: width as u32,
                height: height as u32,
            };
            if self.edit.crop != Some(new_crop) {
                if !self.crop_drag.as_ref().is_some_and(|drag| drag.undo_taken) {
                    self.push_undo();
                    if let Some(drag) = &mut self.crop_drag {
                        drag.undo_taken = true;
                    }
                }
                if let Err(error) = self.edit.set_crop(Some(new_crop)) {
                    self.status = error.display_lang(&self.language);
                }
            }
        }
        if response.drag_stopped() {
            self.crop_drag = None;
        }
    }

    fn timeline(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        let (rect, response) =
            ui.allocate_exact_size(egui::vec2(width, 108.0), egui::Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 8.0, egui::Color32::from_rgb(0x1F, 0x29, 0x37));
        // RC10: waveform audio sederhana di bawah thumbnail.
        if !self.peaks.is_empty() {
            let wave_top = rect.bottom() - 26.0;
            let wave_mid = wave_top + 11.0;
            let (start, visible) = self.visible_range();
            let total = self.duration.as_secs_f64().max(0.001);
            for (index, peak) in self.peaks.iter().enumerate() {
                let t = total * (index as f64 + 0.5) / self.peaks.len() as f64;
                if t < start || t > start + visible {
                    continue;
                }
                let x = rect.left() + rect.width() * ((t - start) / visible) as f32;
                let half = (peak.clamp(0.0, 1.0) * 10.0).max(1.0);
                painter.line_segment(
                    [
                        egui::pos2(x, wave_mid - half),
                        egui::pos2(x, wave_mid + half),
                    ],
                    egui::Stroke::new(2.0, egui::Color32::from_rgb(0x14, 0xB8, 0xA6)),
                );
            }
        }
        // Strip thumbnail.
        let (vis_start, vis_len) = self.visible_range();
        let total_secs = self.duration.as_secs_f64().max(0.001);
        let thumb_width = rect.width() * (total_secs / vis_len) as f32 / THUMB_COUNT as f32;
        let thumb_offset = -rect.width() * (vis_start / vis_len) as f32;
        for (index, thumb) in self.thumbs.iter().enumerate() {
            let thumb_rect = egui::Rect::from_min_size(
                egui::pos2(
                    rect.left() + thumb_offset + thumb_width * index as f32,
                    rect.top() + 20.0,
                ),
                egui::vec2(thumb_width - 2.0, rect.height() - 52.0),
            );
            match thumb {
                Some(texture) => {
                    painter.image(
                        texture.id(),
                        thumb_rect,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                None => {
                    painter.rect_filled(thumb_rect, 4.0, egui::Color32::from_rgb(0x37, 0x47, 0x4F));
                }
            }
        }
        // Gelapkan di luar trim + bagian terhapus.
        let dim = egui::Color32::from_black_alpha(170);
        let trim_left = self.time_to_x(rect, self.edit.trim_start);
        let trim_right = self.time_to_x(rect, self.edit.trim_end);
        painter.rect_filled(
            egui::Rect::from_min_max(rect.min, egui::pos2(trim_left, rect.bottom())),
            0.0,
            dim,
        );
        painter.rect_filled(
            egui::Rect::from_min_max(egui::pos2(trim_right, rect.top()), rect.max),
            0.0,
            dim,
        );
        // RC14: bagian terhapus digambar sebagai LUBANG, bukan blok
        // merah yang menutupi gambar. Latar gelap + arsir miring +
        // label membuat arti "sudah dibuang dari hasil" terbaca
        // tanpa menekan tombol apa pun.
        for range in &self.edit.removed_ranges {
            let left = self
                .time_to_x(rect, range.start)
                .clamp(rect.left(), rect.right());
            let right = self
                .time_to_x(rect, range.end)
                .clamp(rect.left(), rect.right());
            if right - left < 1.0 {
                continue;
            }
            let hole = egui::Rect::from_min_max(
                egui::pos2(left, rect.top() + 18.0),
                egui::pos2(right, rect.bottom() - 26.0),
            );
            painter.rect_filled(hole, 4.0, egui::Color32::from_rgb(0x0A, 0x0F, 0x16));
            let hatch = painter.with_clip_rect(hole);
            let mut x = hole.left() - hole.height();
            while x < hole.right() {
                hatch.line_segment(
                    [
                        egui::pos2(x, hole.bottom()),
                        egui::pos2(x + hole.height(), hole.top()),
                    ],
                    egui::Stroke::new(
                        1.0,
                        egui::Color32::from_rgba_unmultiplied(0xEF, 0x44, 0x44, 90),
                    ),
                );
                x += 9.0;
            }
            painter.rect_stroke(
                hole,
                4.0,
                egui::Stroke::new(
                    1.5,
                    egui::Color32::from_rgba_unmultiplied(0xEF, 0x44, 0x44, 205),
                ),
                egui::StrokeKind::Inside,
            );
            let label = if hole.width() > 74.0 {
                self.t("dibuang", "removed").to_string()
            } else if hole.width() > 26.0 {
                "x".to_string()
            } else {
                String::new()
            };
            if !label.is_empty() {
                painter.text(
                    hole.center(),
                    egui::Align2::CENTER_CENTER,
                    label,
                    egui::FontId::proportional(11.0),
                    egui::Color32::from_rgb(0xF8, 0x71, 0x71),
                );
            }
        }
        // RC11: segmen terpilih (di antara titik split yang
        // memuat playhead) di-highlight jelas di strip agar
        // Split/Hapus Bagian terasa bekerja.
        if let Some(segment) = segment_at(&self.edit, &self.split_points, self.playhead) {
            let left = self.time_to_x(rect, segment.start).max(rect.left());
            let right = self.time_to_x(rect, segment.end).min(rect.right());
            if right > left {
                let highlight = egui::Rect::from_min_max(
                    egui::pos2(left, rect.top() + 18.0),
                    egui::pos2(right, rect.bottom() - 26.0),
                );
                painter.rect_filled(
                    highlight,
                    4.0,
                    egui::Color32::from_rgba_unmultiplied(0x14, 0xB8, 0xA6, 70),
                );
                painter.rect_stroke(
                    highlight,
                    4.0,
                    egui::Stroke::new(2.5, egui::Color32::from_rgb(0x2D, 0xD4, 0xBF)),
                    egui::StrokeKind::Inside,
                );
                let label = format!(
                    "{}–{}",
                    format_mm_ss(segment.start),
                    format_mm_ss(segment.end)
                );
                let label_width = label.len() as f32 * 7.0 + 10.0;
                if highlight.width() > label_width {
                    let label_rect = egui::Rect::from_center_size(
                        egui::pos2(highlight.center().x, highlight.top() + 10.0),
                        egui::vec2(label_width, 18.0),
                    );
                    painter.rect_filled(
                        label_rect,
                        4.0,
                        egui::Color32::from_rgba_unmultiplied(0x0F, 0x76, 0x6E, 220),
                    );
                    painter.text(
                        label_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(11.5),
                        egui::Color32::WHITE,
                    );
                }
            }
        }
        // RC11: ruler digambar sesudah penggelapan trim agar
        // label tidak tertutup; label pertama digeser melewati
        // handle trim, tiap label berlatar, dan label yang
        // tertimpa playhead digeser ke kanan kepala playhead.
        {
            let (start, visible) = self.visible_range();
            let playhead_x = self.time_to_x(rect, self.playhead);
            for i in 0..=8 {
                let t = start + visible * i as f64 / 8.0;
                let x = rect.left() + rect.width() * i as f32 / 8.0;
                painter.line_segment(
                    [
                        egui::pos2(x, rect.top() + 2.0),
                        egui::pos2(x, rect.top() + 8.0),
                    ],
                    egui::Stroke::new(1.0, egui::Color32::from_rgb(0x9C, 0xA3, 0xAF)),
                );
                let label = format_mm_ss(Duration::from_secs_f64(t));
                let label_width = label.len() as f32 * 6.5 + 6.0;
                let mut label_x = (x + 3.0).max(rect.left() + 17.0);
                if playhead_x >= label_x - 4.0 && playhead_x <= label_x + label_width {
                    label_x = playhead_x + 10.0;
                }
                label_x = label_x.min(rect.right() - label_width - 2.0);
                let label_rect = egui::Rect::from_min_size(
                    egui::pos2(label_x, rect.top() + 2.0),
                    egui::vec2(label_width, 15.0),
                );
                painter.rect_filled(
                    label_rect,
                    3.0,
                    egui::Color32::from_rgba_unmultiplied(0x11, 0x18, 0x27, 205),
                );
                painter.text(
                    egui::pos2(label_x + 3.0, rect.top() + 3.5),
                    egui::Align2::LEFT_TOP,
                    label,
                    egui::FontId::proportional(11.0),
                    egui::Color32::from_rgb(0xE5, 0xE7, 0xEB),
                );
            }
        }
        // RC14.1: titik split digambar sebagai CELAH lebar, bukan garis.
        // Celah 16 px selebar rel, diisi warna latar rel, dengan satu
        // garis gelap di dalam tiap tepi. Hasilnya dua klip terlihat
        // terpisah, bukan satu garis tipis di atas gambar. Keluhan
        // pengguna rc13: "kenapa saat split gk ada jarak atau efek
        // terpisah". Celah 6 px sebelumnya terlalu sempit dan warnanya
        // hampir sama dengan pita gelap, jadi tidak terbaca.
        const GAP_HALF: f32 = 8.0;
        for point in &self.split_points {
            let x = self.time_to_x(rect, *point);
            if x < rect.left() || x > rect.right() {
                continue;
            }
            let gap = egui::Rect::from_min_max(
                egui::pos2(x - GAP_HALF, rect.top() + 20.0),
                egui::pos2(x + GAP_HALF, rect.bottom() - 26.0),
            );
            painter.rect_filled(gap, 2.0, egui::Color32::from_rgb(0x1F, 0x29, 0x37));
            for (edge, inner) in [
                (x - GAP_HALF, x - GAP_HALF + 1.5),
                (x + GAP_HALF - 1.5, x + GAP_HALF),
            ] {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(inner.min(edge), gap.top()),
                        egui::pos2(inner.max(edge), gap.bottom()),
                    ),
                    0.0,
                    egui::Color32::from_rgb(0x0B, 0x11, 0x18),
                );
            }
            for edge in [x - GAP_HALF, x + GAP_HALF] {
                painter.line_segment(
                    [egui::pos2(edge, gap.top()), egui::pos2(edge, gap.bottom())],
                    egui::Stroke::new(1.5, egui::Color32::from_rgb(0xF5, 0x9E, 0x0B)),
                );
            }
            painter.circle_filled(
                egui::pos2(x, rect.top() + 8.0),
                5.0,
                egui::Color32::from_rgb(0xF5, 0x9E, 0x0B),
            );
            painter.circle_stroke(
                egui::pos2(x, rect.top() + 8.0),
                5.0,
                egui::Stroke::new(1.5, egui::Color32::WHITE),
            );
        }
        // Handle trim kiri/kanan.
        for x in [trim_left, trim_right] {
            let x = x.clamp(rect.left() + 7.0, rect.right() - 7.0);
            let handle = egui::Rect::from_center_size(
                egui::pos2(x, rect.center().y),
                egui::vec2(14.0, rect.height() - 8.0),
            );
            painter.rect_filled(handle, 5.0, egui::Color32::WHITE);
            painter.line_segment(
                [
                    egui::pos2(x, rect.center().y - 10.0),
                    egui::pos2(x, rect.center().y + 10.0),
                ],
                egui::Stroke::new(2.0, egui::Color32::from_rgb(0x37, 0x47, 0x4F)),
            );
        }
        // Playhead merah.
        let playhead_x = self.time_to_x(rect, self.playhead);
        painter.line_segment(
            [
                egui::pos2(playhead_x, rect.top()),
                egui::pos2(playhead_x, rect.bottom()),
            ],
            egui::Stroke::new(3.0, egui::Color32::from_rgb(0xEF, 0x44, 0x44)),
        );
        painter.circle_filled(
            egui::pos2(playhead_x, rect.top() + 7.0),
            7.0,
            egui::Color32::from_rgb(0xEF, 0x44, 0x44),
        );

        // Scrubber hover: enlarged playhead head, hover line
        // and a time pill, so the seek target is readable
        // before clicking.
        if response.hovered()
            && let Some(pointer) = response.hover_pos()
        {
            let hover_time = self.x_to_time(rect, pointer.x);
            painter.line_segment(
                [
                    egui::pos2(pointer.x, rect.top()),
                    egui::pos2(pointer.x, rect.bottom()),
                ],
                egui::Stroke::new(
                    1.5,
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 140),
                ),
            );
            painter.circle_filled(
                egui::pos2(playhead_x, rect.top() + 7.0),
                9.0,
                egui::Color32::from_rgb(0xEF, 0x44, 0x44),
            );
            let label = format_mm_ss(hover_time);
            let label_width = label.len() as f32 * 7.0 + 12.0;
            let label_x = pointer.x.clamp(
                rect.left() + label_width / 2.0,
                rect.right() - label_width / 2.0,
            );
            let label_rect = egui::Rect::from_center_size(
                egui::pos2(label_x, rect.bottom() - 12.0),
                egui::vec2(label_width, 18.0),
            );
            painter.rect_filled(
                label_rect,
                4.0,
                egui::Color32::from_rgba_unmultiplied(0x11, 0x18, 0x27, 230),
            );
            painter.text(
                label_rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                egui::FontId::proportional(11.5),
                egui::Color32::WHITE,
            );
        }
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);

        if response.drag_started()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            // Trim undo is lazy (first real change), so a click
            // on a handle without moving adds no undo step.
            self.trim_undo_taken = false;
            self.timeline_drag = Some(if (pointer.x - trim_left).abs() <= 12.0 {
                TimelineDrag::TrimStart
            } else if (pointer.x - trim_right).abs() <= 12.0 {
                TimelineDrag::TrimEnd
            } else {
                TimelineDrag::Seek
            });
            self.playing = false;
            self.pause_audio_preview();
        }
        if (response.dragged() || response.clicked())
            && let Some(pointer) = response.interact_pointer_pos()
        {
            let time = self.x_to_time(rect, pointer.x);
            match self.timeline_drag.unwrap_or(TimelineDrag::Seek) {
                TimelineDrag::Seek => {
                    // Snap out of removed ranges / outside the
                    // trim to the nearest kept boundary.
                    self.playhead = self.edit.nearest_kept_time(time);
                    self.sync_audio_to_playhead();
                }
                TimelineDrag::TrimStart => {
                    let start = time.min(
                        self.edit
                            .trim_end
                            .saturating_sub(Duration::from_millis(200)),
                    );
                    if start != self.edit.trim_start {
                        if !self.trim_undo_taken {
                            self.push_undo();
                            self.trim_undo_taken = true;
                        }
                        match self.edit.set_trim(start, self.edit.trim_end) {
                            Ok(()) => {
                                self.playhead =
                                    self.edit.nearest_kept_time(self.playhead.max(start));
                            }
                            Err(error) => {
                                self.status = error.display_lang(&self.language);
                            }
                        }
                    }
                }
                TimelineDrag::TrimEnd => {
                    let end = time.max(self.edit.trim_start + Duration::from_millis(200));
                    if end != self.edit.trim_end {
                        if !self.trim_undo_taken {
                            self.push_undo();
                            self.trim_undo_taken = true;
                        }
                        match self.edit.set_trim(self.edit.trim_start, end) {
                            Ok(()) => {
                                self.playhead = self.edit.nearest_kept_time(self.playhead.min(end));
                            }
                            Err(error) => {
                                self.status = error.display_lang(&self.language);
                            }
                        }
                    }
                }
            }
            self.request_frame(true);
        }
        if response.drag_stopped() {
            self.timeline_drag = None;
            self.trim_undo_taken = false;
        }
    }

    /// Tombol timeline dengan state jelas: aktif = isian teal,
    /// hover/tekan = bingkai aksen, nonaktif = redup egui +
    /// tooltip alasan (tetap tampil saat disabled).
    fn timeline_button(
        &self,
        ui: &mut egui::Ui,
        label: String,
        enabled: bool,
        active: bool,
        tooltip: &'static str,
    ) -> bool {
        // RC14: bentuk pil (radius setengah tinggi), bukan kotak
        // bersudut 6 px. Hover mengubah isi tombol; versi lama hanya
        // menambah garis luar sehingga terasa kaku.
        let height = 32.0;
        let radius = height / 2.0;
        let font = egui::FontId::proportional(13.0);
        let measured =
            ui.painter()
                .layout_no_wrap(label.clone(), font.clone(), egui::Color32::WHITE);
        let width = measured.size().x + 28.0;
        let sense = if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        };
        let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), sense);
        let pointer_down = response.is_pointer_button_down_on();
        let hovered = enabled && response.hovered();
        // Theme-aware colours with readable contrast in both
        // themes (the old white-on-translucent fill vanished
        // on the light theme, and gray-96 disabled text was
        // below 4.5:1 on dark).
        let dark = ui.visuals().dark_mode;
        let (fill, text_color) = if !enabled {
            if dark {
                (
                    egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 10),
                    egui::Color32::from_gray(170),
                )
            } else {
                (
                    egui::Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 14),
                    egui::Color32::from_gray(90),
                )
            }
        } else if active {
            (
                egui::Color32::from_rgb(0x0F, 0x76, 0x6E),
                egui::Color32::WHITE,
            )
        } else if pointer_down {
            (
                egui::Color32::from_rgba_unmultiplied(0x2D, 0xD4, 0xBF, 90),
                if dark {
                    egui::Color32::WHITE
                } else {
                    egui::Color32::from_rgb(0x05, 0x2E, 0x2A)
                },
            )
        } else if hovered {
            (
                egui::Color32::from_rgba_unmultiplied(0x2D, 0xD4, 0xBF, 48),
                if dark {
                    egui::Color32::WHITE
                } else {
                    egui::Color32::from_rgb(0x05, 0x2E, 0x2A)
                },
            )
        } else if dark {
            (
                egui::Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 14),
                egui::Color32::from_gray(230),
            )
        } else {
            (
                egui::Color32::from_rgba_unmultiplied(0x00, 0x00, 0x00, 16),
                egui::Color32::from_gray(30),
            )
        };
        let painter = ui.painter();
        painter.rect_filled(rect, radius, fill);
        if hovered {
            painter.rect_stroke(
                rect,
                radius,
                egui::Stroke::new(
                    if pointer_down { 2.0 } else { 1.0 },
                    egui::Color32::from_rgb(0x2D, 0xD4, 0xBF),
                ),
                egui::StrokeKind::Inside,
            );
        }
        let text_rect = rect.shrink2(egui::vec2(10.0, 0.0));
        painter.text(
            text_rect.center(),
            egui::Align2::CENTER_CENTER,
            &label,
            font,
            text_color,
        );
        response
            .on_hover_text(tooltip)
            .on_disabled_hover_text(tooltip)
            .clicked()
    }

    fn actions(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            let split_enabled = self.playhead > self.edit.trim_start
                && self.playhead < self.edit.trim_end
                && self.edit.source_to_output(self.playhead).is_some()
                && !self
                    .split_points
                    .iter()
                    .any(|point| point.abs_diff(self.playhead) < Duration::from_millis(100));
            if self.timeline_button(
                ui,
                self.t("Split", "Split").to_string(),
                split_enabled,
                false,
                if split_enabled {
                    self.t(
                        "Bagi video di garis merah",
                        "Split the video at the red line",
                    )
                } else {
                    self.t(
                        "Geser garis merah ke tengah video dulu, lalu Split",
                        "Move the red line into the video first, then Split",
                    )
                },
            ) {
                self.push_undo();
                self.split_points.push(self.playhead);
                self.split_points.sort();
                self.status = format!(
                    "{} {} — {}",
                    self.t("Titik potong di", "Cut point at"),
                    format_mm_ss(self.playhead),
                    self.t(
                        "segmen di garis merah kini terpilih",
                        "the segment at the red line is now selected",
                    )
                );
            }
            // Hapus Bagian hanya aktif bila ada segmen valid
            // terpilih; selain itu redup + tooltip alasannya.
            let selected_segment = segment_at(&self.edit, &self.split_points, self.playhead);
            if self.timeline_button(
                ui,
                self.t("Hapus Bagian", "Delete Part").to_string(),
                selected_segment.is_some(),
                false,
                if selected_segment.is_some() {
                    self.t(
                        "Hapus segmen terpilih dari hasil",
                        "Remove the selected segment from the result",
                    )
                } else {
                    self.t(
                        "Split dulu, lalu letakkan garis merah di segmen yang mau dibuang",
                        "Split first, then put the red line on the segment to remove",
                    )
                },
            ) && let Some(segment) = selected_segment
            {
                let mut trial = self.edit.clone();
                match trial.add_cut(segment) {
                    Err(error) => {
                        // Never fail silently: show the reason
                        // (duplicate / outside trim / nothing
                        // kept) in the UI language.
                        self.status = format!(
                            "{}: {}",
                            self.t("Bagian tidak dapat dihapus", "Part could not be removed"),
                            error.display_lang(&self.language)
                        );
                    }
                    Ok(()) => {
                        self.push_undo();
                        self.edit = trial;
                        self.status = format!(
                            "{} {}–{} {}",
                            self.t("Bagian", "Part"),
                            format_mm_ss(segment.start),
                            format_mm_ss(segment.end),
                            self.t("dihapus dari hasil.", "removed from the result."),
                        );
                        // Ripple: titik split di dalam bagian
                        // terhapus ikut hilang.
                        self.split_points
                            .retain(|point| *point <= segment.start || *point >= segment.end);
                        self.playhead = self.edit.snap_to_kept(segment.end.min(self.edit.trim_end));
                        self.sync_audio_to_playhead();
                        self.request_frame(true);
                    }
                }
            }
            ui.menu_button(
                format!(
                    "{} {}",
                    self.t("Kecepatan", "Speed"),
                    self.edit.speed.label()
                ),
                |ui| {
                    for speed in [
                        PlaybackSpeed::Half,
                        PlaybackSpeed::Normal,
                        PlaybackSpeed::OneAndHalf,
                        PlaybackSpeed::Double,
                    ] {
                        if ui
                            .selectable_label(self.edit.speed == speed, speed.label())
                            .clicked()
                            && self.edit.speed != speed
                        {
                            self.push_undo();
                            self.edit.speed = speed;
                            if let Some(preview) = &mut self.audio_preview {
                                preview.set_speed(speed.factor());
                            }
                            self.status = format!(
                                "{} {}",
                                self.t("Kecepatan hasil", "Output speed"),
                                speed.label()
                            );
                            ui.close();
                        }
                    }
                },
            )
            .response
            .on_hover_text(self.t(
                "Kecepatan video pada hasil export",
                "Video speed in the exported result",
            ));
            // RC11: kontrol volume duplikat di bilah ini dihapus;
            // satu-satunya kontrol volume ada di baris transport
            // bawah pratinjau (mengatur preview + export).
            let crop_label = if self.crop_mode {
                self.t("Crop: selesai", "Crop: done").to_string()
            } else if self.edit.crop.is_some() {
                self.t("Crop aktif", "Crop on").to_string()
            } else {
                self.t("Crop", "Crop").to_string()
            };
            if self.timeline_button(
                ui,
                crop_label,
                true,
                self.crop_mode || self.edit.crop.is_some(),
                self.t(
                    "Seret sudut kotak di pratinjau untuk memotong gambar",
                    "Drag the box corners on the preview to crop the picture",
                ),
            ) {
                self.crop_mode = !self.crop_mode;
                // Entering crop mode alone changes nothing: the
                // overlay defaults to the full frame, and the
                // crop (plus its undo step) is only created by
                // the first real drag.
                self.status = if self.crop_mode {
                    self.t(
                        "Mode Crop aktif: seret sudut kotak di pratinjau.",
                        "Crop mode on: drag the box corners on the preview.",
                    )
                    .to_string()
                } else {
                    self.t("Mode Crop selesai.", "Crop mode done.").to_string()
                };
            }
            if self.edit.crop.is_some()
                && self.timeline_button(
                    ui,
                    self.t("Reset Crop", "Reset Crop").to_string(),
                    true,
                    false,
                    self.t(
                        "Kembalikan gambar ke ukuran penuh",
                        "Restore the picture to full size",
                    ),
                )
            {
                self.push_undo();
                if let Err(error) = self.edit.set_crop(None) {
                    self.status = error.display_lang(&self.language);
                }
                self.crop_mode = false;
                self.status = self
                    .t("Crop direset ke ukuran penuh.", "Crop reset to full size.")
                    .to_string();
            }
            ui.separator();
            if self.timeline_button(
                ui,
                "Undo".to_string(),
                !self.undo_stack.is_empty(),
                false,
                if self.undo_stack.is_empty() {
                    self.t("Belum ada aksi untuk di-undo", "Nothing to undo yet")
                } else {
                    self.t(
                        "Batalkan aksi terakhir (Ctrl+Z)",
                        "Undo the last action (Ctrl+Z)",
                    )
                },
            ) {
                self.undo();
            }
            if self.timeline_button(
                ui,
                "Redo".to_string(),
                !self.redo_stack.is_empty(),
                false,
                if self.redo_stack.is_empty() {
                    self.t("Belum ada aksi untuk di-redo", "Nothing to redo yet")
                } else {
                    self.t(
                        "Ulangi aksi yang di-undo (Ctrl+Y)",
                        "Redo the undone action (Ctrl+Y)",
                    )
                },
            ) {
                self.redo();
            }
            ui.separator();
            if self.timeline_button(
                ui,
                "Zoom −".to_string(),
                self.zoom_factor() > 1.0,
                false,
                self.t("Perkecil timeline", "Zoom timeline out"),
            ) {
                self.zoom_timeline(1.0 / 1.5);
                self.status = format!(
                    "{} {:.0}%",
                    self.t("Zoom timeline", "Timeline zoom"),
                    self.zoom_factor() * 100.0
                );
            }
            if self.timeline_button(
                ui,
                "Zoom +".to_string(),
                self.zoom_factor() < 16.0,
                false,
                self.t("Perbesar timeline", "Zoom timeline in"),
            ) {
                self.zoom_timeline(1.5);
                self.status = format!(
                    "{} {:.0}%",
                    self.t("Zoom timeline", "Timeline zoom"),
                    self.zoom_factor() * 100.0
                );
            }
        });
    }
}

impl eframe::App for VideoEditorApp {
    fn ui(&mut self, root_ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx_owned = root_ui.ctx().clone();
        let ctx = &ctx_owned;
        if !self.style_applied {
            self.style_applied = true;
            let dark = crate::app::windows::load_ui_prefs().theme != "light";
            // RC12: pakai token tema yang sama dengan Control Hub. Dulu tema
            // terang memakai `Visuals::light()` bawaan egui, yang membuat
            // track slider seek dan volume nyaris tidak terlihat di atas
            // panel putih.
            crate::app::windows::apply_design(ctx, dark);
            ctx.all_styles_mut(|style| {
                style.spacing.button_padding = egui::vec2(14.0, 9.0);
                style
                    .text_styles
                    .insert(egui::TextStyle::Button, egui::FontId::proportional(15.0));
            });
        }
        // RC10: tahan tutup selama export berjalan.
        if ctx.input(|input| input.viewport().close_requested()) && self.exporting {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.status = self
                .t(
                    "Export sedang berjalan; batalkan dulu sebelum menutup.",
                    "Export is running; cancel it before closing.",
                )
                .to_string();
        }
        // RC10: Space/J/K/L + Ctrl+Z/Y.
        if !ctx.egui_wants_keyboard_input() {
            let (space, j, k, l, ctrl_z, ctrl_y) = ctx.input(|input| {
                (
                    input.key_pressed(egui::Key::Space),
                    input.key_pressed(egui::Key::J),
                    input.key_pressed(egui::Key::K),
                    input.key_pressed(egui::Key::L),
                    input.modifiers.ctrl && input.key_pressed(egui::Key::Z),
                    input.modifiers.ctrl && input.key_pressed(egui::Key::Y),
                )
            });
            if ctrl_z {
                self.undo();
            } else if ctrl_y {
                self.redo();
            } else if space || k {
                self.toggle_play();
            } else if j {
                // Clamp to the trim and snap out of removed
                // ranges (backward, so J never jumps forward).
                let target = self
                    .playhead
                    .saturating_sub(Duration::from_secs(5))
                    .max(self.edit.trim_start);
                self.playhead = self.edit.snap_to_kept_backward(target);
                self.sync_audio_to_playhead();
                self.request_frame(true);
            } else if l {
                let target = (self.playhead + Duration::from_secs(5)).min(self.edit.trim_end);
                self.playhead = self.edit.snap_to_kept(target);
                self.sync_audio_to_playhead();
                self.request_frame(true);
            }
        }
        self.poll_preview(ctx);
        self.poll_export();
        self.advance_playback();
        // One playhead source of truth: TimelineState only
        // carries zoom/viewport, mirrored from the real one.
        self.timeline.playhead = self.playhead;
        // Toast overlay mirrors every status change.
        if self.status != self.last_status_seen {
            self.last_status_seen = self.status.clone();
            if !self.status.is_empty() {
                self.toast = Some((self.status.clone(), Instant::now()));
            }
        }
        if self
            .toast
            .as_ref()
            .is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(4))
        {
            self.toast = None;
        } else if self.toast.is_some() {
            ctx.request_repaint_after(Duration::from_millis(250));
        }
        self.request_frame(false);
        // RC9 7: idle diam tanpa repaint continuous. Polling
        // 250 ms hanya selama worker preview/thumbnail/FFmpeg
        // belum selesai; playback/export tetap 33 ms.
        let worker_pending = self.texture.is_none() && self.frame_error.is_none()
            || self.thumbs.iter().any(|thumb| thumb.is_none())
            || self.child_rx.is_some()
            || self.export_rx.is_some();
        if self.playing || self.exporting {
            ctx.request_repaint_after(Duration::from_millis(33));
        } else if worker_pending {
            ctx.request_repaint_after(Duration::from_millis(250));
        }

        let window_width = root_ui.ctx().content_rect().width();
        egui::Panel::top("editor-header")
            .exact_size(52.0)
            .show(root_ui, |ui| {
                ui.add_space(6.0);
                self.header(ui, ctx);
            });
        egui::Panel::bottom("editor-bottom").show(root_ui, |ui| {
            ui.add_space(6.0);
            self.timeline(ui);
            ui.add_space(6.0);
            self.actions(ui);
            ui.add_space(4.0);
            if self.exporting {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::ProgressBar::new(self.export_progress)
                            .show_percentage()
                            .desired_width(ui.available_width() - 130.0),
                    );
                    // Cancel covers both the native export
                    // flag and an FFmpeg child process; without
                    // this the close guard left no way out.
                    if (self.export_cancel.is_some() || self.child.is_some())
                        && ui.button(self.t("Batalkan", "Cancel")).clicked()
                    {
                        if let Some(cancel) = &self.export_cancel {
                            cancel.store(true, Ordering::Relaxed);
                        }
                        if let Some(child) = &mut self.child {
                            let _ = child.kill();
                        }
                        self.status = self
                            .t("Membatalkan export...", "Cancelling export...")
                            .to_string();
                    }
                });
            }
            ui.label(egui::RichText::new(&self.status).size(14.0));
            if window_width < 800.0 {
                ui.label(
                    egui::RichText::new(format!(
                        "Trim {}–{} · {} {} · {} {} · Volume {:.0}% · {} {}",
                        format_mm_ss(self.edit.trim_start),
                        format_mm_ss(self.edit.trim_end),
                        self.t("Hasil", "Output"),
                        format_mm_ss(self.edit.output_duration()),
                        self.t("Kecepatan", "Speed"),
                        self.edit.speed.label(),
                        self.edit.effective_volume() * 100.0,
                        self.t("Terhapus", "Removed"),
                        self.edit.removed_ranges.len()
                    ))
                    .size(12.5),
                );
            }
            if let Some(path) = self.last_export.clone() {
                ui.horizontal(|ui| {
                    if ui.button(self.t("Buka Folder", "Open Folder")).clicked() {
                        let select = crate::utils::explorer_select_argument(&path);
                        if let Err(error) = std::process::Command::new("explorer.exe")
                            .arg(select)
                            .spawn()
                        {
                            self.status = format!(
                                "{}: {error}",
                                self.t("Folder tidak dapat dibuka", "Could not open folder")
                            );
                        }
                    }
                    if ui.button(self.t("Putar", "Play")).clicked()
                        && let Err(error) = crate::app::record::play_video(&path) {
                            self.status = error;
                        }
                    for (label, candidates) in [
                        ("VLC", vec![
                            "C:\\Program Files\\VideoLAN\\VLC\\vlc.exe",
                            "C:\\Program Files (x86)\\VideoLAN\\VLC\\vlc.exe",
                        ]),
                        ("Brave", vec![
                            "C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe",
                        ]),
                    ] {
                        if let Some(exe) = candidates.iter()
                            .find(|candidate| std::path::Path::new(candidate).is_file())
                            && ui
                                .button(format!("{} {label}", self.t("Putar di", "Play in")))
                                .clicked()
                        {
                            if let Err(error) =
                                std::process::Command::new(exe).arg(&path).spawn()
                            {
                                self.status = format!(
                                    "{} {label}: {error}",
                                    self.t("Gagal membuka", "Could not open")
                                );
                            }
                        }
                    }
                    if ui.button(self.t("Salin Path", "Copy Path")).clicked() {
                        ui.ctx().copy_text(path.display().to_string());
                        self.status = self
                            .t("Path tersalin.", "Path copied.")
                            .to_string();
                    }
                });
            }
            ui.add_space(4.0);
        });
        // Inspector stays available at narrow logical widths
        // (1366 px at 150% DPI is about 910 logical px): a
        // slimmer panel from 800 px, full panel from 1080 px,
        // and a compact summary line in the bottom panel
        // below that (drawn with the status).
        if window_width >= 800.0 {
            egui::Panel::right("editor-inspector")
                .exact_size(if window_width >= 1080.0 { 232.0 } else { 184.0 })
                .show(root_ui, |ui| {
                    ui.add_space(8.0);
                    ui.heading(self.t("Inspector", "Inspector"));
                    ui.separator();
                    ui.label(format!(
                        "{}: {}×{}",
                        self.t("Sumber", "Source"),
                        self.source_width,
                        self.source_height
                    ));
                    ui.label(format!(
                        "{}: {} – {}",
                        "Trim",
                        format_mm_ss(self.edit.trim_start),
                        format_mm_ss(self.edit.trim_end)
                    ));
                    ui.label(format!(
                        "{}: {}",
                        self.t("Durasi hasil", "Output duration"),
                        format_mm_ss(self.edit.output_duration())
                    ));
                    ui.label(format!(
                        "{}: {}",
                        self.t("Kecepatan", "Speed"),
                        self.edit.speed.label()
                    ));
                    ui.label(format!(
                        "Volume: {:.0}%",
                        self.edit.effective_volume() * 100.0
                    ));
                    ui.label(format!(
                        "Crop: {}",
                        match self.edit.crop {
                            Some(crop) =>
                                format!("{}×{} @ {},{}", crop.width, crop.height, crop.x, crop.y),
                            None => self.t("tidak ada", "none").to_string(),
                        }
                    ));
                    ui.label(format!(
                        "{}: {}",
                        self.t("Bagian terhapus", "Removed parts"),
                        self.edit.removed_ranges.len()
                    ));
                    ui.label(format!(
                        "Audio: {}",
                        if self.has_audio {
                            self.t("ada", "present")
                        } else {
                            self.t("tidak ada", "none")
                        }
                    ));
                });
        }
        egui::CentralPanel::default().show(root_ui, |ui| {
            self.preview(ui);
        });
        // Floating, non-blocking toast overlay (the status
        // label at the bottom remains for reference).
        if let Some((message, _)) = &self.toast {
            let message = message.clone();
            egui::Area::new(egui::Id::unique("editor-toast"))
                .order(egui::Order::Foreground)
                .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 64.0))
                .interactable(false)
                .show(ctx, |ui| {
                    egui::Frame::new()
                        .fill(egui::Color32::from_rgba_unmultiplied(0x11, 0x18, 0x27, 235))
                        .stroke(egui::Stroke::new(
                            1.0,
                            egui::Color32::from_rgb(0x2D, 0xD4, 0xBF),
                        ))
                        .corner_radius(8)
                        .inner_margin(egui::Margin::symmetric(14, 9))
                        .show(ui, |ui| {
                            ui.label(
                                egui::RichText::new(message)
                                    .size(14.0)
                                    .color(egui::Color32::WHITE),
                            );
                        });
                });
        }
    }
}

impl Drop for VideoEditorApp {
    fn drop(&mut self) {
        // Hentikan thread audio preview bersih (Drop
        // AudioPreview juga stop, ini eksplisit).
        if let Some(mut preview) = self.audio_preview.take() {
            preview.stop();
        }
        if let Some(cancel) = &self.export_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Tombol transport bulat (rc14). `egui::Button` selalu persegi;
/// tombol putar pemutar video harus bulat, dengan reaksi hover dan
/// tekan yang jelas.
fn round_transport_button(ui: &mut egui::Ui, playing: bool, diameter: f32) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(diameter, diameter), egui::Sense::click());
    let radius = diameter / 2.0;
    let accent = egui::Color32::from_rgb(0x2D, 0xD4, 0xBF);
    let pointer_down = response.is_pointer_button_down_on();
    let hovered = response.hovered();
    let fill = if pointer_down {
        accent.gamma_multiply(0.72)
    } else if hovered {
        accent.gamma_multiply(1.1)
    } else {
        accent
    };
    let painter = ui.painter();
    painter.circle_filled(rect.center(), radius, fill);
    if hovered {
        painter.circle_stroke(
            rect.center(),
            radius - 1.0,
            egui::Stroke::new(2.0, egui::Color32::WHITE),
        );
    }
    // Vector icon: triangle for play, two bars for pause.
    // Unicode glyphs can render as tofu on some fonts.
    let icon = egui::Color32::from_rgb(0x05, 0x14, 0x12);
    let center = rect.center();
    let half = diameter * 0.18;
    if playing {
        for offset in [-half * 0.75, half * 0.75] {
            painter.rect_filled(
                egui::Rect::from_center_size(
                    egui::pos2(center.x + offset, center.y),
                    egui::vec2(diameter * 0.11, half * 2.0),
                ),
                1.5,
                icon,
            );
        }
    } else {
        painter.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(center.x - half * 0.7, center.y - half),
                egui::pos2(center.x - half * 0.7, center.y + half),
                egui::pos2(center.x + half, center.y),
            ],
            icon,
            egui::Stroke::NONE,
        ));
    }
    response
}

/// Assign a spawned mode to the tray supervisor job when one
/// exists, mirroring the shared spawn helper so tray exit
/// still closes every Luke Capture window.
fn assign_child_to_supervisor_job(child: &std::process::Child) {
    use std::os::windows::io::AsRawHandle;
    // SAFETY: named Local\ job object for this user session;
    // the job handle is closed on the same path and no pointer
    // escapes. An invalid job handle simply means no tray.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenJobObjectW(access: u32, inherit: i32, name: *const u16) -> *mut std::ffi::c_void;
        fn AssignProcessToJobObject(
            job: *mut std::ffi::c_void,
            process: *mut std::ffi::c_void,
        ) -> i32;
        fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
    }
    const JOB_OBJECT_ASSIGN_PROCESS: u32 = 0x0001;
    let name: Vec<u16> = "Local\\LukeCapture.Job".encode_utf16().chain([0]).collect();
    unsafe {
        let job = OpenJobObjectW(JOB_OBJECT_ASSIGN_PROCESS, 0, name.as_ptr());
        if job.is_null() || job as isize == -1 {
            return;
        }
        let _ = AssignProcessToJobObject(job, child.as_raw_handle());
        let _ = CloseHandle(job);
    }
}
