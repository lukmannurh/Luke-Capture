//! Deteksi FFmpeg opsional dan builder argumen proses yang aman.
//!
//! Semua builder menghasilkan [`CommandSpec`]: program dan `Vec<OsString>`
//! terpisah. Tidak ada string shell, tidak ada `cmd /C`, dan path pengguna
//! selalu menjadi tepat satu argumen walaupun mengandung spasi, tanda kutip,
//! titik koma, atau karakter shell lain. Filter graph hanya dibentuk dari
//! angka dan enum yang sudah divalidasi, tidak pernah dari teks bebas.

#[cfg(windows)]
pub mod windows;

use crate::editor_video::{PlaybackSpeed, TimeRange, VideoEdit};
use crate::geometry::Rect;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FfmpegSource {
    /// `ffmpeg.exe` di folder portable yang sama dengan LukeCapture.exe.
    PortableFolder,
    /// Ditemukan melalui PATH.
    Path,
    /// Path eksplisit dari konfigurasi/pilihan pengguna.
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegCandidate {
    pub path: PathBuf,
    pub source: FfmpegSource,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FfmpegInfo {
    pub path: PathBuf,
    pub source: FfmpegSource,
    pub version: String,
}

impl FfmpegInfo {
    /// Argumen verifikasi versi. Pemanggil menjalankannya dengan timeout dan
    /// memeriksa exit status; modul ini tidak menjalankan proses sendiri.
    pub fn version_command(path: &Path) -> CommandSpec {
        CommandSpec {
            program: path.to_path_buf(),
            args: vec![OsString::from("-hide_banner"), OsString::from("-version")],
        }
    }

    pub fn from_version_output(
        candidate: FfmpegCandidate,
        output: &str,
    ) -> Result<Self, EncodeError> {
        let version = parse_ffmpeg_version(output)
            .ok_or_else(|| EncodeError::UnrecognizedFfmpegVersion(output.trim().to_string()))?;
        Ok(Self {
            path: candidate.path,
            source: candidate.source,
            version,
        })
    }
}

/// Urutan kandidat deteksi: portable lebih dulu, lalu PATH. Fungsi murni agar
/// dapat diuji tanpa menyentuh filesystem atau environment proses.
pub fn ffmpeg_candidates(
    exe_directory: Option<&Path>,
    path_variable: Option<&OsStr>,
) -> Vec<FfmpegCandidate> {
    let mut candidates = Vec::new();
    if let Some(directory) = exe_directory {
        candidates.push(FfmpegCandidate {
            path: directory.join(ffmpeg_file_name()),
            source: FfmpegSource::PortableFolder,
        });
    }
    if let Some(path_variable) = path_variable {
        for directory in std::env::split_paths(path_variable) {
            if directory.as_os_str().is_empty() {
                continue;
            }
            candidates.push(FfmpegCandidate {
                path: directory.join(ffmpeg_file_name()),
                source: FfmpegSource::Path,
            });
        }
    }
    candidates
}

pub fn ffmpeg_file_name() -> &'static str {
    if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    }
}

/// Memilih kandidat pertama yang ada. `exists` disuntikkan agar pemanggil
/// dapat memakai pemeriksaan file biasa dan test tetap murni.
pub fn first_existing_candidate(
    candidates: &[FfmpegCandidate],
    mut exists: impl FnMut(&Path) -> bool,
) -> Option<FfmpegCandidate> {
    candidates
        .iter()
        .find(|candidate| exists(&candidate.path))
        .cloned()
}

pub fn parse_ffmpeg_version(output: &str) -> Option<String> {
    let first = output.lines().next()?.trim();
    let rest = first.strip_prefix("ffmpeg version ")?;
    let version = rest.split_whitespace().next()?;
    (!version.is_empty()).then(|| version.to_string())
}

/// Spesifikasi proses siap jalan tanpa shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

impl CommandSpec {
    pub fn to_command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        command
    }

    /// Hanya untuk log/diagnostik. Hasilnya tidak boleh dijalankan sebagai
    /// perintah shell.
    pub fn display_args(&self) -> Vec<String> {
        self.args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct LosslessTrimRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    pub range: TimeRange,
    pub overwrite: bool,
}

#[derive(Debug, Clone)]
pub struct ReencodeRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    /// Segmen yang dipertahankan, biasanya `VideoEdit::kept_segments()`.
    pub segments: Vec<TimeRange>,
    pub crop: Option<Rect>,
    pub volume: f32,
    pub muted: bool,
    pub speed: PlaybackSpeed,
    pub has_audio: bool,
    /// CRF x264 0..=51. Nilai wajar layar: 18..=28.
    pub crf: u8,
    pub preset: X264Preset,
    pub overwrite: bool,
}

impl ReencodeRequest {
    pub fn from_edit(input: PathBuf, output: PathBuf, edit: &VideoEdit, has_audio: bool) -> Self {
        Self {
            input,
            output,
            segments: edit.kept_segments(),
            crop: edit.encoder_crop(),
            volume: edit.volume,
            muted: edit.muted,
            speed: edit.speed,
            has_audio,
            crf: 20,
            preset: X264Preset::VeryFast,
            overwrite: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum X264Preset {
    UltraFast,
    SuperFast,
    VeryFast,
    Faster,
    Fast,
    Medium,
}

impl X264Preset {
    fn as_str(self) -> &'static str {
        match self {
            Self::UltraFast => "ultrafast",
            Self::SuperFast => "superfast",
            Self::VeryFast => "veryfast",
            Self::Faster => "faster",
            Self::Fast => "fast",
            Self::Medium => "medium",
        }
    }
}

#[derive(Debug, Clone)]
pub struct GifRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    pub range: TimeRange,
    pub fps: u32,
    pub width: u32,
    pub overwrite: bool,
}

#[derive(Debug, Clone)]
pub struct WebmRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    pub segments: Vec<TimeRange>,
    pub crop: Option<Rect>,
    pub volume: f32,
    pub muted: bool,
    pub speed: PlaybackSpeed,
    pub has_audio: bool,
    /// CRF VP9 0..=63.
    pub crf: u8,
    pub overwrite: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemuxKind {
    /// MP4 terfragmentasi: tahan crash, dapat diputar sebelum finalisasi penuh.
    FragmentedMp4,
    /// MKV sementara untuk rekaman crash-safe.
    Mkv,
    /// MP4 biasa hasil remux dari MKV/fragmented.
    StandardMp4,
}

#[derive(Debug, Clone)]
pub struct RemuxRequest {
    pub input: PathBuf,
    pub output: PathBuf,
    pub kind: RemuxKind,
    pub overwrite: bool,
}

fn base_args(overwrite: bool) -> Vec<OsString> {
    vec![
        OsString::from("-hide_banner"),
        OsString::from("-nostdin"),
        OsString::from(if overwrite { "-y" } else { "-n" }),
    ]
}

fn push_arg(args: &mut Vec<OsString>, value: impl Into<OsString>) {
    args.push(value.into());
}

fn push_pair(args: &mut Vec<OsString>, flag: &str, value: impl Into<OsString>) {
    push_arg(args, flag);
    push_arg(args, value);
}

/// Path relatif yang diawali `-` dapat disalahartikan sebagai opsi. Awalan
/// `./` membuatnya tetap satu argumen path yang sama.
fn path_arg(path: &Path) -> OsString {
    let text = path.to_string_lossy();
    if text.starts_with('-') && !text.contains(['/', '\\']) {
        OsString::from(format!("./{text}"))
    } else {
        path.as_os_str().to_os_string()
    }
}

fn validate_paths(input: &Path, output: &Path) -> Result<(), EncodeError> {
    if input.as_os_str().is_empty() {
        return Err(EncodeError::EmptyPath("input"));
    }
    if output.as_os_str().is_empty() {
        return Err(EncodeError::EmptyPath("output"));
    }
    if input == output {
        return Err(EncodeError::InputEqualsOutput(input.to_path_buf()));
    }
    Ok(())
}

fn validate_segments(segments: &[TimeRange]) -> Result<(), EncodeError> {
    if segments.is_empty() {
        return Err(EncodeError::NoSegments);
    }
    let mut previous_end = None;
    for segment in segments {
        if segment.end <= segment.start {
            return Err(EncodeError::InvalidSegment(*segment));
        }
        if let Some(end) = previous_end
            && segment.start < end
        {
            return Err(EncodeError::OverlappingSegments);
        }
        previous_end = Some(segment.end);
    }
    Ok(())
}

fn validate_crop(crop: Option<Rect>) -> Result<Option<Rect>, EncodeError> {
    let Some(crop) = crop else {
        return Ok(None);
    };
    let even = crop.even_dimensions();
    if crop.x < 0 || crop.y < 0 || even.width < 2 || even.height < 2 {
        return Err(EncodeError::InvalidCrop(crop));
    }
    Ok(Some(even))
}

fn validate_volume(volume: f32) -> Result<(), EncodeError> {
    if volume.is_finite() && (0.0..=2.0).contains(&volume) {
        Ok(())
    } else {
        Err(EncodeError::InvalidVolume(volume))
    }
}

pub fn format_seconds(duration: Duration) -> String {
    format!("{:.3}", duration.as_secs_f64())
}

fn crop_filter(crop: Rect) -> String {
    format!("crop={}:{}:{}:{}", crop.width, crop.height, crop.x, crop.y)
}

fn video_speed_filter(speed: PlaybackSpeed) -> String {
    // setpts menerima faktor PTS: kecepatan 2x berarti PTS dikali 0.5.
    format!("setpts={:.6}*PTS", 1.0 / speed.factor())
}

fn audio_filters(volume: f32, muted: bool, speed: PlaybackSpeed) -> Vec<String> {
    let mut filters = Vec::new();
    if muted || volume == 0.0 {
        filters.push("volume=0".to_string());
    } else if (volume - 1.0).abs() > f32::EPSILON {
        filters.push(format!("volume={volume:.4}"));
    }
    if speed != PlaybackSpeed::Normal {
        filters.push(format!("atempo={:.4}", speed.factor()));
    }
    filters
}

/// Trim lossless stream-copy. Titik potong mengikuti keyframe terdekat;
/// pemanggil/UI wajib menyatakan batasan itu kepada pengguna.
pub fn lossless_trim_args(
    ffmpeg: &Path,
    request: &LosslessTrimRequest,
) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    if request.range.end <= request.range.start {
        return Err(EncodeError::InvalidSegment(request.range));
    }
    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-ss", format_seconds(request.range.start));
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-t", format_seconds(request.range.duration()));
    push_pair(&mut args, "-c", "copy");
    push_pair(&mut args, "-avoid_negative_ts", "make_zero");
    if has_extension(&request.output, "mp4") {
        push_pair(&mut args, "-movflags", "+faststart");
    }
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

fn has_extension(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case(expected))
}

/// Filter graph untuk satu atau banyak segmen. Semua nilai numerik berasal
/// dari tipe tervalidasi; tidak ada teks bebas pengguna di dalam graph.
fn segment_filter_graph(
    segments: &[TimeRange],
    crop: Option<Rect>,
    volume: f32,
    muted: bool,
    speed: PlaybackSpeed,
    has_audio: bool,
) -> String {
    let mut graph = String::new();
    let mut concat_inputs = String::new();

    for (index, segment) in segments.iter().enumerate() {
        graph.push_str(&format!(
            "[0:v]trim=start={}:end={},setpts=PTS-STARTPTS[v{index}];",
            format_seconds(segment.start),
            format_seconds(segment.end)
        ));
        concat_inputs.push_str(&format!("[v{index}]"));
        if has_audio {
            graph.push_str(&format!(
                "[0:a]atrim=start={}:end={},asetpts=PTS-STARTPTS[a{index}];",
                format_seconds(segment.start),
                format_seconds(segment.end)
            ));
            concat_inputs.push_str(&format!("[a{index}]"));
        }
    }

    let audio_outputs = if has_audio { 1 } else { 0 };
    graph.push_str(&format!(
        "{concat_inputs}concat=n={}:v=1:a={audio_outputs}[vcat]",
        segments.len()
    ));
    if has_audio {
        graph.push_str("[acat]");
    }
    graph.push(';');

    let mut video_filters = Vec::new();
    if let Some(crop) = crop {
        video_filters.push(crop_filter(crop));
    }
    if speed != PlaybackSpeed::Normal {
        video_filters.push(video_speed_filter(speed));
    }
    video_filters.push("format=yuv420p".to_string());
    graph.push_str(&format!("[vcat]{}[vout]", video_filters.join(",")));

    if has_audio {
        let filters = audio_filters(volume, muted, speed);
        if filters.is_empty() {
            graph.push_str(";[acat]anull[aout]");
        } else {
            graph.push_str(&format!(";[acat]{}[aout]", filters.join(",")));
        }
    }
    graph
}

/// Trim/cut/crop/volume/speed dengan re-encode H.264/AAC MP4.
pub fn reencode_mp4_args(
    ffmpeg: &Path,
    request: &ReencodeRequest,
) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    validate_segments(&request.segments)?;
    validate_volume(request.volume)?;
    if request.crf > 51 {
        return Err(EncodeError::InvalidCrf {
            codec: "libx264",
            crf: request.crf,
            max: 51,
        });
    }
    let crop = validate_crop(request.crop)?;
    let graph = segment_filter_graph(
        &request.segments,
        crop,
        request.volume,
        request.muted,
        request.speed,
        request.has_audio,
    );

    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-filter_complex", graph);
    push_pair(&mut args, "-map", "[vout]");
    if request.has_audio {
        push_pair(&mut args, "-map", "[aout]");
    }
    push_pair(&mut args, "-c:v", "libx264");
    push_pair(&mut args, "-preset", request.preset.as_str());
    push_pair(&mut args, "-crf", request.crf.to_string());
    if request.has_audio {
        push_pair(&mut args, "-c:a", "aac");
        push_pair(&mut args, "-b:a", "160k");
    } else {
        push_arg(&mut args, "-an");
    }
    push_pair(&mut args, "-movflags", "+faststart");
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

/// GIF satu perintah dengan palettegen/paletteuse.
pub fn gif_args(ffmpeg: &Path, request: &GifRequest) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    if request.range.end <= request.range.start {
        return Err(EncodeError::InvalidSegment(request.range));
    }
    if !(1..=60).contains(&request.fps) {
        return Err(EncodeError::InvalidGifFps(request.fps));
    }
    if !(16..=3840).contains(&request.width) {
        return Err(EncodeError::InvalidGifWidth(request.width));
    }
    let width = request.width & !1;
    let filter = format!(
        "fps={},scale={width}:-2:flags=lanczos,split[s0][s1];[s0]palettegen=stats_mode=diff[p];[s1][p]paletteuse=dither=bayer:bayer_scale=5",
        request.fps
    );
    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-ss", format_seconds(request.range.start));
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-t", format_seconds(request.range.duration()));
    push_pair(&mut args, "-filter_complex", filter);
    push_arg(&mut args, "-an");
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

/// Langkah pertama GIF dua-pass: membuat palette PNG.
pub fn gif_palette_args(
    ffmpeg: &Path,
    request: &GifRequest,
    palette_output: &Path,
) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, palette_output)?;
    if request.range.end <= request.range.start {
        return Err(EncodeError::InvalidSegment(request.range));
    }
    if !(1..=60).contains(&request.fps) {
        return Err(EncodeError::InvalidGifFps(request.fps));
    }
    if !(16..=3840).contains(&request.width) {
        return Err(EncodeError::InvalidGifWidth(request.width));
    }
    let width = request.width & !1;
    let filter = format!(
        "fps={},scale={width}:-2:flags=lanczos,palettegen=stats_mode=diff",
        request.fps
    );
    let mut args = base_args(true);
    push_pair(&mut args, "-ss", format_seconds(request.range.start));
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-t", format_seconds(request.range.duration()));
    push_pair(&mut args, "-vf", filter);
    push_arg(&mut args, path_arg(palette_output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

/// Langkah kedua GIF dua-pass: memakai palette PNG dari langkah pertama.
pub fn gif_with_palette_args(
    ffmpeg: &Path,
    request: &GifRequest,
    palette_input: &Path,
) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    if palette_input.as_os_str().is_empty() {
        return Err(EncodeError::EmptyPath("palette"));
    }
    if request.range.end <= request.range.start {
        return Err(EncodeError::InvalidSegment(request.range));
    }
    if !(1..=60).contains(&request.fps) {
        return Err(EncodeError::InvalidGifFps(request.fps));
    }
    if !(16..=3840).contains(&request.width) {
        return Err(EncodeError::InvalidGifWidth(request.width));
    }
    let width = request.width & !1;
    let filter = format!(
        "fps={},scale={width}:-2:flags=lanczos[x];[x][1:v]paletteuse=dither=bayer:bayer_scale=5",
        request.fps
    );
    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-ss", format_seconds(request.range.start));
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-i", path_arg(palette_input));
    push_pair(&mut args, "-t", format_seconds(request.range.duration()));
    push_pair(&mut args, "-filter_complex", filter);
    push_arg(&mut args, "-an");
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

/// Export WebM VP9/Opus dengan segmen, crop, volume, dan speed yang sama.
pub fn webm_args(ffmpeg: &Path, request: &WebmRequest) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    validate_segments(&request.segments)?;
    validate_volume(request.volume)?;
    if request.crf > 63 {
        return Err(EncodeError::InvalidCrf {
            codec: "libvpx-vp9",
            crf: request.crf,
            max: 63,
        });
    }
    let crop = validate_crop(request.crop)?;
    let graph = segment_filter_graph(
        &request.segments,
        crop,
        request.volume,
        request.muted,
        request.speed,
        request.has_audio,
    );
    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-filter_complex", graph);
    push_pair(&mut args, "-map", "[vout]");
    if request.has_audio {
        push_pair(&mut args, "-map", "[aout]");
    }
    push_pair(&mut args, "-c:v", "libvpx-vp9");
    push_pair(&mut args, "-b:v", "0");
    push_pair(&mut args, "-crf", request.crf.to_string());
    push_pair(&mut args, "-row-mt", "1");
    if request.has_audio {
        push_pair(&mut args, "-c:a", "libopus");
        push_pair(&mut args, "-b:a", "128k");
    } else {
        push_arg(&mut args, "-an");
    }
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

/// Remux stream-copy untuk rekaman crash-safe dan finalisasi.
pub fn remux_args(ffmpeg: &Path, request: &RemuxRequest) -> Result<CommandSpec, EncodeError> {
    validate_paths(&request.input, &request.output)?;
    let mut args = base_args(request.overwrite);
    push_pair(&mut args, "-i", path_arg(&request.input));
    push_pair(&mut args, "-map", "0");
    push_pair(&mut args, "-c", "copy");
    match request.kind {
        RemuxKind::FragmentedMp4 => {
            push_pair(
                &mut args,
                "-movflags",
                "frag_keyframe+empty_moov+default_base_moof",
            );
            push_pair(&mut args, "-frag_duration", "2000000");
        }
        RemuxKind::Mkv => {}
        RemuxKind::StandardMp4 => {
            push_pair(&mut args, "-movflags", "+faststart");
        }
    }
    push_arg(&mut args, path_arg(&request.output));
    Ok(CommandSpec {
        program: ffmpeg.to_path_buf(),
        args,
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FfmpegProgress {
    pub frame: Option<u64>,
    pub fps: Option<f64>,
    pub time: Duration,
    pub speed: Option<f64>,
    /// 0.0..=100.0 bila total durasi output diketahui.
    pub percent: Option<f64>,
}

/// Parser baris status FFmpeg, misalnya:
/// `frame= 300 fps=30 q=28.0 size=1024KiB time=00:00:10.00 speed=1.5x`
pub fn parse_ffmpeg_progress_line(
    line: &str,
    total_duration: Option<Duration>,
) -> Option<FfmpegProgress> {
    let time_text = field_value(line, "time=")?;
    let time = parse_ffmpeg_time(time_text)?;
    let frame = field_value(line, "frame=").and_then(|value| value.parse().ok());
    let fps = field_value(line, "fps=").and_then(|value| value.parse().ok());
    let speed = field_value(line, "speed=").and_then(|value| {
        value
            .strip_suffix('x')
            .unwrap_or(value)
            .parse::<f64>()
            .ok()
            .filter(|speed| speed.is_finite())
    });
    let percent = total_duration
        .filter(|total| !total.is_zero())
        .map(|total| (time.as_secs_f64() / total.as_secs_f64() * 100.0).clamp(0.0, 100.0));
    Some(FfmpegProgress {
        frame,
        fps,
        time,
        speed,
        percent,
    })
}

fn field_value<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(key)? + key.len();
    let rest = line[start..].trim_start();
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let value = &rest[..end];
    (!value.is_empty() && value != "N/A").then_some(value)
}

fn parse_ffmpeg_time(value: &str) -> Option<Duration> {
    let mut parts = value.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || minutes >= 60 || !(0.0..60.0).contains(&seconds) {
        return None;
    }
    Some(Duration::from_secs_f64(
        hours as f64 * 3600.0 + minutes as f64 * 60.0 + seconds,
    ))
}

#[derive(Debug, Clone, PartialEq)]
pub enum EncodeError {
    EmptyPath(&'static str),
    InputEqualsOutput(PathBuf),
    NoSegments,
    InvalidSegment(TimeRange),
    OverlappingSegments,
    InvalidCrop(Rect),
    InvalidVolume(f32),
    InvalidCrf {
        codec: &'static str,
        crf: u8,
        max: u8,
    },
    InvalidGifFps(u32),
    InvalidGifWidth(u32),
    UnrecognizedFfmpegVersion(String),
}

impl fmt::Display for EncodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyPath(name) => write!(f, "Path {name} kosong."),
            Self::InputEqualsOutput(path) => {
                write!(
                    f,
                    "File output tidak boleh sama dengan input: {}",
                    path.display()
                )
            }
            Self::NoSegments => write!(f, "Tidak ada segmen video untuk di-encode."),
            Self::InvalidSegment(segment) => {
                write!(
                    f,
                    "Segmen tidak valid: {:?} sampai {:?}.",
                    segment.start, segment.end
                )
            }
            Self::OverlappingSegments => {
                write!(f, "Segmen video tumpang tindih atau tidak terurut.")
            }
            Self::InvalidCrop(crop) => write!(f, "Crop tidak valid untuk encoder: {crop:?}."),
            Self::InvalidVolume(volume) => {
                write!(f, "Volume harus antara 0.0 dan 2.0, diterima {volume}.")
            }
            Self::InvalidCrf { codec, crf, max } => {
                write!(f, "CRF {codec} harus 0..={max}, diterima {crf}.")
            }
            Self::InvalidGifFps(fps) => write!(f, "FPS GIF harus 1..=60, diterima {fps}."),
            Self::InvalidGifWidth(width) => {
                write!(f, "Lebar GIF harus 16..=3840, diterima {width}.")
            }
            Self::UnrecognizedFfmpegVersion(output) => {
                write!(f, "Output versi FFmpeg tidak dikenali: {output}")
            }
        }
    }
}

impl std::error::Error for EncodeError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    fn range(start: u64, end: u64) -> TimeRange {
        TimeRange::new(secs(start), secs(end)).unwrap()
    }

    fn args_text(spec: &CommandSpec) -> Vec<String> {
        spec.display_args()
    }

    #[test]
    fn candidates_prefer_portable_then_path() {
        let path_var = std::env::join_paths(["Tools", "Bin"]).unwrap();
        let candidates = ffmpeg_candidates(Some(Path::new("Luke Capture")), Some(&path_var));
        assert_eq!(candidates[0].source, FfmpegSource::PortableFolder);
        assert_eq!(candidates[1].source, FfmpegSource::Path);
        assert!(candidates[0].path.ends_with(ffmpeg_file_name()));
        let found = first_existing_candidate(&candidates, |path| path == candidates[1].path);
        assert_eq!(found, Some(candidates[1].clone()));
    }

    #[test]
    fn parses_ffmpeg_version() {
        assert_eq!(
            parse_ffmpeg_version("ffmpeg version 7.1.1-full_build Copyright"),
            Some("7.1.1-full_build".to_string())
        );
        assert_eq!(parse_ffmpeg_version("bukan ffmpeg"), None);
    }

    #[test]
    fn lossless_trim_keeps_hostile_path_as_one_argument() {
        let input = PathBuf::from("C:\\Video Saya\\a; rm -rf \"x\".mp4");
        let output = PathBuf::from("D:\\Hasil & aman\\b|c.mp4");
        let spec = lossless_trim_args(
            Path::new("ffmpeg.exe"),
            &LosslessTrimRequest {
                input: input.clone(),
                output: output.clone(),
                range: range(5, 15),
                overwrite: false,
            },
        )
        .unwrap();

        assert_eq!(
            spec.args
                .iter()
                .filter(|arg| *arg == input.as_os_str())
                .count(),
            1
        );
        assert_eq!(
            spec.args
                .iter()
                .filter(|arg| *arg == output.as_os_str())
                .count(),
            1
        );
        let text = args_text(&spec);
        assert!(text.contains(&"copy".to_string()));
        assert!(!text.iter().any(|arg| arg.contains("cmd") || arg == "/C"));
    }

    #[test]
    fn dash_prefixed_relative_path_is_not_an_option() {
        let spec = remux_args(
            Path::new("ffmpeg.exe"),
            &RemuxRequest {
                input: PathBuf::from("-input.mkv"),
                output: PathBuf::from("-output.mp4"),
                kind: RemuxKind::StandardMp4,
                overwrite: false,
            },
        )
        .unwrap();
        let text = args_text(&spec);
        assert!(text.contains(&"./-input.mkv".to_string()));
        assert!(text.contains(&"./-output.mp4".to_string()));
    }

    #[test]
    fn reencode_multiple_segments_crop_volume_and_speed() {
        let spec = reencode_mp4_args(
            Path::new("ffmpeg.exe"),
            &ReencodeRequest {
                input: PathBuf::from("in put.mp4"),
                output: PathBuf::from("out;put.mp4"),
                segments: vec![range(0, 10), range(20, 35)],
                crop: Some(Rect::new(10, 20, 1279, 721)),
                volume: 0.5,
                muted: false,
                speed: PlaybackSpeed::Double,
                has_audio: true,
                crf: 20,
                preset: X264Preset::VeryFast,
                overwrite: false,
            },
        )
        .unwrap();
        let text = args_text(&spec);
        let graph = text
            .iter()
            .find(|arg| arg.contains("concat=n=2"))
            .expect("filter graph");
        assert!(graph.contains("crop=1278:720:10:20"));
        assert!(graph.contains("volume=0.5000"));
        assert!(graph.contains("atempo=2.0000"));
        assert!(text.contains(&"libx264".to_string()));
        assert_eq!(text.iter().filter(|arg| *arg == "in put.mp4").count(), 1);
        assert_eq!(text.iter().filter(|arg| *arg == "out;put.mp4").count(), 1);
    }

    #[test]
    fn gif_palette_and_webm_builders() {
        let gif = GifRequest {
            input: PathBuf::from("in.mp4"),
            output: PathBuf::from("out.gif"),
            range: range(2, 7),
            fps: 15,
            width: 641,
            overwrite: false,
        };
        let single = gif_args(Path::new("ffmpeg.exe"), &gif).unwrap();
        assert!(
            args_text(&single)
                .iter()
                .any(|arg| arg.contains("palettegen"))
        );
        assert!(
            args_text(&single)
                .iter()
                .any(|arg| arg.contains("scale=640:-2"))
        );
        let palette =
            gif_palette_args(Path::new("ffmpeg.exe"), &gif, Path::new("pal.png")).unwrap();
        assert!(
            args_text(&palette)
                .iter()
                .any(|arg| arg.contains("palettegen"))
        );
        let two_pass =
            gif_with_palette_args(Path::new("ffmpeg.exe"), &gif, Path::new("pal.png")).unwrap();
        assert!(
            args_text(&two_pass)
                .iter()
                .any(|arg| arg.contains("paletteuse"))
        );

        let webm = webm_args(
            Path::new("ffmpeg.exe"),
            &WebmRequest {
                input: PathBuf::from("in.mp4"),
                output: PathBuf::from("out.webm"),
                segments: vec![range(0, 5)],
                crop: None,
                volume: 1.0,
                muted: true,
                speed: PlaybackSpeed::Half,
                has_audio: true,
                crf: 32,
                overwrite: false,
            },
        )
        .unwrap();
        let text = args_text(&webm);
        assert!(text.contains(&"libvpx-vp9".to_string()));
        assert!(text.contains(&"libopus".to_string()));
    }

    #[test]
    fn fragmented_and_mkv_remux() {
        for (kind, expected) in [
            (RemuxKind::FragmentedMp4, "frag_keyframe"),
            (RemuxKind::StandardMp4, "+faststart"),
        ] {
            let spec = remux_args(
                Path::new("ffmpeg.exe"),
                &RemuxRequest {
                    input: PathBuf::from("in.mkv"),
                    output: PathBuf::from("out.mp4"),
                    kind,
                    overwrite: false,
                },
            )
            .unwrap();
            assert!(args_text(&spec).iter().any(|arg| arg.contains(expected)));
        }
        let mkv = remux_args(
            Path::new("ffmpeg.exe"),
            &RemuxRequest {
                input: PathBuf::from("in.mp4"),
                output: PathBuf::from("out.mkv"),
                kind: RemuxKind::Mkv,
                overwrite: false,
            },
        )
        .unwrap();
        assert!(args_text(&mkv).contains(&"copy".to_string()));
    }

    #[test]
    fn validation_rejects_same_path_and_bad_values() {
        let same = lossless_trim_args(
            Path::new("ffmpeg.exe"),
            &LosslessTrimRequest {
                input: PathBuf::from("same.mp4"),
                output: PathBuf::from("same.mp4"),
                range: range(0, 1),
                overwrite: true,
            },
        );
        assert!(matches!(same, Err(EncodeError::InputEqualsOutput(_))));

        let bad_gif = gif_args(
            Path::new("ffmpeg.exe"),
            &GifRequest {
                input: PathBuf::from("in.mp4"),
                output: PathBuf::from("out.gif"),
                range: range(0, 1),
                fps: 0,
                width: 640,
                overwrite: false,
            },
        );
        assert!(matches!(bad_gif, Err(EncodeError::InvalidGifFps(0))));
    }

    #[test]
    fn parses_progress_line_and_percent() {
        let progress = parse_ffmpeg_progress_line(
            "frame=  300 fps=30 q=28.0 size=    1024KiB time=00:00:10.00 bitrate=838.9kbits/s speed=1.5x",
            Some(secs(20)),
        )
        .unwrap();
        assert_eq!(progress.frame, Some(300));
        assert_eq!(progress.fps, Some(30.0));
        assert_eq!(progress.time, secs(10));
        assert_eq!(progress.speed, Some(1.5));
        assert_eq!(progress.percent, Some(50.0));
        assert!(parse_ffmpeg_progress_line("time=N/A speed=N/A", None).is_none());
    }
}

pub fn rgba_to_nv12(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let width = width as usize;
    let height = height as usize;
    let mut out = vec![0u8; width * height * 3 / 2];
    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * 4;
            let (r, g, b) = (rgba[i] as f32, rgba[i + 1] as f32, rgba[i + 2] as f32);
            out[y * width + x] = (16.0 + 0.257 * r + 0.504 * g + 0.098 * b).clamp(0.0, 255.0) as u8;
        }
    }
    let uv_offset = width * height;
    for y in (0..height).step_by(2) {
        for x in (0..width).step_by(2) {
            let i = (y * width + x) * 4;
            let (r, g, b) = (rgba[i] as f32, rgba[i + 1] as f32, rgba[i + 2] as f32);
            let uv = uv_offset + (y / 2) * width + x;
            out[uv] = (128.0 - 0.148 * r - 0.291 * g + 0.439 * b).clamp(0.0, 255.0) as u8;
            out[uv + 1] = (128.0 + 0.439 * r - 0.368 * g - 0.071 * b).clamp(0.0, 255.0) as u8;
        }
    }
    out
}

#[cfg(test)]
mod nv12_tests {
    use super::rgba_to_nv12;

    #[test]
    fn nv12_size_and_black() {
        let nv12 = rgba_to_nv12(&[0, 0, 0, 255].repeat(4), 2, 2);
        assert_eq!(nv12.len(), 6);
        assert_eq!(nv12[0], 16);
    }
}
