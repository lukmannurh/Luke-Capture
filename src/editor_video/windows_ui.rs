use crate::editor_video::windows_reader::SourceReader;
use crate::editor_video::{PlaybackSpeed, TimeRange, TimelineState, VideoEdit};
use crate::encode::{
    CommandSpec, GifRequest, LosslessTrimRequest, ReencodeRequest, RemuxKind, RemuxRequest,
    WebmRequest, ffmpeg_candidates, first_existing_candidate, gif_args, lossless_trim_args,
    parse_ffmpeg_progress_line, reencode_mp4_args, remux_args, webm_args,
};
use crate::geometry::Rect;
use eframe::egui;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::mpsc;
use std::time::Duration;

pub struct VideoEditorApp {
    source: PathBuf,
    reader: SourceReader,
    edit: VideoEdit,
    timeline: TimelineState,
    playing: bool,
    texture: Option<egui::TextureHandle>,
    trim_start: f64,
    trim_end: f64,
    cut_start: f64,
    cut_end: f64,
    crop_enabled: bool,
    crop: [i32; 4],
    volume: f32,
    muted: bool,
    speed: PlaybackSpeed,
    gif_fps: u32,
    gif_width: u32,
    status: String,
    frame_error: Option<String>,
    progress: f32,
    child: Option<Child>,
    progress_rx: Option<mpsc::Receiver<String>>,
    ffmpeg: Option<PathBuf>,
    style_applied: bool,
    /// Bahasa antarmuka dari config.language (master 1.3).
    language: String,
}

impl VideoEditorApp {
    pub fn new(source: PathBuf) -> Result<Self, String> {
        // T8: error buka sudah memuat path lengkap + HRESULT dari reader;
        // error tahap berikutnya diberi konteks path yang sama.
        let reader = SourceReader::open(&source)?;
        let duration = reader.info.duration;
        let edit = VideoEdit::new(duration, reader.info.width, reader.info.height)
            .map_err(|error| format!("Video tidak dapat dibuka: {}\n{error}", source.display()))?;
        let timeline = TimelineState::new(duration, 30.0)
            .map_err(|error| format!("Video tidak dapat dibuka: {}\n{error}", source.display()))?;
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|path| path.parent().map(|dir| dir.to_path_buf()))
            .unwrap_or_default();
        let candidates = ffmpeg_candidates(Some(&exe_dir), std::env::var_os("PATH").as_deref());
        let ffmpeg = first_existing_candidate(&candidates, |path| path.is_file())
            .map(|candidate| candidate.path.clone());
        let language = crate::app::windows::load_ui_prefs().language;
        Ok(Self {
            language: language.clone(),
            source,
            reader,
            edit,
            timeline,
            playing: false,
            texture: None,
            trim_start: 0.0,
            trim_end: duration.as_secs_f64(),
            cut_start: 0.0,
            cut_end: 0.0,
            crop_enabled: false,
            crop: [0, 0, 1280, 720],
            volume: 1.0,
            muted: false,
            speed: PlaybackSpeed::Normal,
            gif_fps: 12,
            gif_width: 640,
            status: if ffmpeg.is_some() {
                crate::app::pick(&language, "FFmpeg terdeteksi", "FFmpeg detected").to_string()
            } else {
                crate::app::pick(
                    &language,
                    "FFmpeg tidak ada: export MP4 re-encode Media Foundation/FFmpeg tidak tersedia; tambahkan ffmpeg.exe manual untuk fitur lanjut",
                    "FFmpeg not found: MP4 re-encode export via Media Foundation/FFmpeg is unavailable; add ffmpeg.exe manually for advanced features",
                )
                .to_string()
            },
            frame_error: None,
            progress: 0.0,
            child: None,
            progress_rx: None,
            ffmpeg,
            style_applied: false,
        })
    }

    fn t(&self, id: &'static str, en: &'static str) -> &'static str {
        crate::app::pick(&self.language, id, en)
    }

    fn apply_edit(&mut self) -> Result<(), String> {
        self.edit
            .set_trim(
                Duration::from_secs_f64(self.trim_start.max(0.0)),
                Duration::from_secs_f64(self.trim_end.max(0.0)),
            )
            .map_err(|error| error.to_string())?;
        self.edit.clear_cuts();
        if self.cut_end > self.cut_start {
            self.edit
                .add_cut(
                    TimeRange::new(
                        Duration::from_secs_f64(self.cut_start),
                        Duration::from_secs_f64(self.cut_end),
                    )
                    .map_err(|error| error.to_string())?,
                )
                .map_err(|error| error.to_string())?;
        }
        self.edit
            .set_crop(self.crop_enabled.then(|| {
                Rect::new(
                    self.crop[0],
                    self.crop[1],
                    self.crop[2].max(2) as u32,
                    self.crop[3].max(2) as u32,
                )
            }))
            .map_err(|error| error.to_string())?;
        self.edit
            .set_volume(if self.muted { 0.0 } else { self.volume })
            .map_err(|error| error.to_string())?;
        self.edit.speed = self.speed;
        self.edit.validate().map_err(|error| error.to_string())
    }

    fn output_path(&self, suffix: &str, extension: &str) -> PathBuf {
        let stem = self
            .source
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy();
        self.source
            .with_file_name(format!("{stem}-{suffix}.{extension}"))
    }

    fn run_command(&mut self, spec: CommandSpec) {
        let mut command = spec.to_command();
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        match command.spawn() {
            Ok(mut child) => {
                let (sender, receiver) = mpsc::channel();
                if let Some(stderr) = child.stderr.take() {
                    std::thread::spawn(move || {
                        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                            let _ = sender.send(line);
                        }
                    });
                }
                self.child = Some(child);
                self.progress_rx = Some(receiver);
                self.progress = 0.0;
                self.status = self.t("Export berjalan", "Export running").to_string();
            }
            Err(error) => {
                self.status = format!(
                    "{}: {error}",
                    self.t("FFmpeg gagal dijalankan", "FFmpeg failed to start")
                )
            }
        }
    }

    fn export(&mut self, kind: &str) {
        if let Err(error) = self.apply_edit() {
            self.status = error;
            return;
        }
        let Some(ffmpeg) = self.ffmpeg.clone() else {
            self.status = self
                .t(
                    "Tambahkan ffmpeg.exe di folder Luke Capture atau PATH. Tanpa FFmpeg, lossless trim/GIF/WebM tidak diklaim tersedia.",
                    "Add ffmpeg.exe to the Luke Capture folder or PATH. Without FFmpeg, lossless trim/GIF/WebM are not claimed available.",
                )
                .to_string();
            return;
        };
        // RC7 Tahap 2 (3.8): Export menghormati opsi "Selalu tanya
        // lokasi penyimpanan" (default ON) seperti jalur simpan
        // lain; batal dialog = export tidak jalan, bukan diam-diam
        // menulis di samping file sumber (yang bisa di temp Review).
        let (suffix, extension) = match kind {
            "lossless" => ("trim-lossless", "mp4"),
            "gif" => ("export", "gif"),
            "webm" => ("export", "webm"),
            "remux" => ("fragmented", "mp4"),
            _ => ("edited", "mp4"),
        };
        let default_output = self.output_path(suffix, extension);
        let output = if crate::app::windows::load_ui_prefs().ask_save_location {
            let default_name = default_output
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            let initial = crate::app::windows::last_save_dir_or(
                default_output
                    .parent()
                    .unwrap_or_else(|| std::path::Path::new(".")),
            );
            let filter_label = format!("Video (*.{extension})");
            let filter_pattern = format!("*.{extension}");
            match crate::app::windows::save_as_dialog(
                self.t("Export Video Sebagai", "Export Video As"),
                &initial,
                &default_name,
                &filter_label,
                &filter_pattern,
                extension,
            ) {
                Some(chosen) => chosen,
                None => {
                    self.status = self
                        .t(
                            "Export dibatalkan; tidak ada file yang ditulis.",
                            "Export cancelled; no file was written.",
                        )
                        .to_string();
                    return;
                }
            }
        } else {
            default_output
        };
        let result = match kind {
            "lossless" => lossless_trim_args(
                &ffmpeg,
                &LosslessTrimRequest {
                    input: self.source.clone(),
                    output: output.clone(),
                    range: self.edit.trim_range(),
                    overwrite: true,
                },
            ),
            "gif" => gif_args(
                &ffmpeg,
                &GifRequest {
                    input: self.source.clone(),
                    output: output.clone(),
                    range: self.edit.trim_range(),
                    fps: self.gif_fps,
                    width: self.gif_width,
                    overwrite: true,
                },
            ),
            "webm" => webm_args(
                &ffmpeg,
                &WebmRequest {
                    input: self.source.clone(),
                    output: output.clone(),
                    segments: self.edit.kept_segments(),
                    crop: self.edit.encoder_crop(),
                    volume: self.edit.volume,
                    muted: self.edit.muted,
                    speed: self.edit.speed,
                    has_audio: self.reader.info.has_audio,
                    crf: 32,
                    overwrite: true,
                },
            ),
            "remux" => remux_args(
                &ffmpeg,
                &RemuxRequest {
                    input: self.source.clone(),
                    output: output.clone(),
                    kind: RemuxKind::FragmentedMp4,
                    overwrite: true,
                },
            ),
            _ => reencode_mp4_args(
                &ffmpeg,
                &ReencodeRequest::from_edit(
                    self.source.clone(),
                    output,
                    &self.edit,
                    self.reader.info.has_audio,
                ),
            ),
        };
        match result {
            Ok(spec) => self.run_command(spec),
            Err(error) => self.status = error.to_string(),
        }
    }
}

impl eframe::App for VideoEditorApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // Design + efek 4-state yang sama dengan Hub/Editor
        // (master 3.4); F11 fullscreen (master 3.1).
        if !self.style_applied {
            self.style_applied = true;
            let ctx = ui.ctx().clone();
            let theme = crate::config::Config::load(&crate::config::default_config_path())
                .map(|config| config.theme)
                .unwrap_or_default();
            let dark = theme.resolves_dark(ui.visuals().dark_mode);
            crate::app::windows::apply_design(&ctx, dark);
        }
        if ui.input(|input| input.key_pressed(egui::Key::F11)) {
            let fullscreen = ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
            ui.ctx()
                .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
        }
        if let Some(receiver) = &self.progress_rx {
            while let Ok(line) = receiver.try_recv() {
                if let Some(progress) =
                    parse_ffmpeg_progress_line(&line, Some(self.edit.output_duration()))
                    && let Some(percent) = progress.percent
                {
                    self.progress = (percent / 100.0) as f32;
                }
            }
        }
        if let Some(child) = &mut self.child
            && let Ok(Some(status)) = child.try_wait()
        {
            self.status = if status.success() {
                self.t(
                    "Export selesai dan file output terverifikasi ada",
                    "Export finished and the output file is verified present",
                )
                .to_string()
            } else {
                format!("{}: {status}", self.t("Export gagal", "Export failed"))
            };
            self.child = None;
            self.progress = if status.success() { 1.0 } else { 0.0 };
        }
        if self.playing {
            let next = self.timeline.playhead + Duration::from_millis(100);
            if next >= self.reader.info.duration {
                self.playing = false;
            } else {
                self.timeline.scrub_to(next);
                self.texture = None;
            }
            ui.ctx().request_repaint_after(Duration::from_millis(100));
        }

        egui::Panel::top("video-controls").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button(if self.playing { "Pause" } else { "Play" })
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.playing = !self.playing;
                }
                if ui
                    .button("Frame -")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.timeline.step_frames(-1);
                    self.texture = None;
                }
                if ui
                    .button("Frame +")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.timeline.step_frames(1);
                    self.texture = None;
                }
                let duration = self.reader.info.duration.as_secs_f64();
                let mut playhead = self.timeline.playhead.as_secs_f64();
                if ui
                    .add(egui::Slider::new(&mut playhead, 0.0..=duration).text("Timeline"))
                    .changed()
                {
                    self.timeline.scrub_to(Duration::from_secs_f64(playhead));
                    self.texture = None;
                }
                if ui
                    .button("Zoom +")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.timeline.zoom_by(1.25);
                }
                if ui
                    .button("Zoom -")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.timeline.zoom_by(0.8);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Trim");
                ui.add(
                    egui::DragValue::new(&mut self.trim_start)
                        .speed(0.1)
                        .prefix(crate::app::windows::tr("mulai ", "start ")),
                );
                ui.add(
                    egui::DragValue::new(&mut self.trim_end)
                        .speed(0.1)
                        .prefix(crate::app::windows::tr("akhir ", "end ")),
                );
                ui.label(self.t("Potong tengah", "Cut middle"));
                ui.add(
                    egui::DragValue::new(&mut self.cut_start)
                        .speed(0.1)
                        .prefix(crate::app::windows::tr("mulai ", "start ")),
                );
                ui.add(
                    egui::DragValue::new(&mut self.cut_end)
                        .speed(0.1)
                        .prefix(crate::app::windows::tr("akhir ", "end ")),
                );
            });
            ui.horizontal_wrapped(|ui| {
                ui.checkbox(&mut self.crop_enabled, "Crop")
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                for (index, label) in ["x", "y", "w", "h"].into_iter().enumerate() {
                    ui.add(egui::DragValue::new(&mut self.crop[index]).prefix(format!("{label} ")));
                }
                ui.checkbox(&mut self.muted, "Mute")
                    .on_hover_cursor(egui::CursorIcon::PointingHand);
                ui.add(egui::Slider::new(&mut self.volume, 0.0..=2.0).text("Volume"));
                egui::ComboBox::from_label(crate::app::windows::tr("Kecepatan", "Speed"))
                    .selected_text(self.speed.label())
                    .show_ui(ui, |ui| {
                        for speed in [
                            PlaybackSpeed::Half,
                            PlaybackSpeed::Normal,
                            PlaybackSpeed::OneAndHalf,
                            PlaybackSpeed::Double,
                        ] {
                            ui.selectable_value(&mut self.speed, speed, speed.label());
                        }
                    });
            });
        });
        egui::Panel::bottom("video-export").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if ui
                    .button("Export MP4")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.export("mp4");
                }
                if ui
                    .button("Lossless trim")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.export("lossless");
                }
                ui.add(egui::Slider::new(&mut self.gif_fps, 5..=30).text("GIF FPS"));
                ui.add(egui::Slider::new(&mut self.gif_width, 240..=1280).text(crate::app::windows::tr("GIF lebar", "GIF width")));
                if ui
                    .button("Export GIF")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.export("gif");
                }
                if ui
                    .button("Export WebM")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.export("webm");
                }
                if ui
                    .button("Remux fragmented MP4")
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .clicked()
                {
                    self.export("remux");
                }
                if self.child.is_some()
                    && ui
                        .button(self.t("Batalkan export", "Cancel export"))
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                {
                    if let Some(child) = &mut self.child {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    self.child = None;
                    self.status = self.t("Export dibatalkan", "Export cancelled").to_string();
                }
            });
            ui.add(egui::ProgressBar::new(self.progress).show_percentage());
            ui.label(format!("{}: {}", self.t("Sumber", "Source"), self.source.display()));
            ui.label(&self.status);
            if let Some(error) = &self.frame_error {
                ui.label(error);
            }
            ui.label(self.t(
                "File sumber tidak ditimpa. Tanpa FFmpeg tidak ada klaim lossless trim.",
                "The source file is never overwritten. Without FFmpeg there is no lossless-trim claim.",
            ));
        });
        egui::CentralPanel::default().show(ui, |ui| {
            if self.texture.is_none() {
                match self.reader.frame_at(self.timeline.playhead) {
                    Ok(frame) => {
                        self.frame_error = None;
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [frame.width as usize, frame.height as usize],
                            &frame.rgba,
                        );
                        self.texture = Some(ui.ctx().load_texture(
                            "luke-capture-video-preview",
                            image,
                            egui::TextureOptions::LINEAR,
                        ));
                    }
                    Err(error) => {
                        // Path lengkap + HRESULT, bukan diam-diam kosong.
                        if self.frame_error.as_deref() != Some(error.as_str()) {
                            crate::logging::log(&format!("Video editor preview gagal: {error}"));
                        }
                        self.frame_error = Some(error);
                    }
                }
            }
            if let Some(texture) = &self.texture {
                let available = ui.available_size();
                let scale = (available.x / self.reader.info.width as f32)
                    .min(available.y / self.reader.info.height as f32)
                    .min(1.0);
                ui.image((
                    texture.id(),
                    egui::vec2(
                        self.reader.info.width as f32 * scale,
                        self.reader.info.height as f32 * scale,
                    ),
                ));
            } else {
                ui.label(format!(
                    "{}: {}",
                    self.t(
                        "Preview frame tidak tersedia dari Media Foundation",
                        "Preview frame unavailable from Media Foundation",
                    ),
                    self.source.display()
                ));
            }
        });
    }
}
