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

// ---------------------------------------------------------------------------
// Logika murni pipeline rekam MP4 (rc5).
//
// Bagian ini tidak menyentuh COM/Media Foundation sama sekali: normalisasi
// dimensi/fps/bitrate, timeline video 100 ns yang monotonik, konversi
// BGRA/RGBA -> NV12 integer BT.709 limited-range tanpa alokasi ulang, cache
// frame idle, dan tipe hasil validasi. Lapisan Windows
// (`encode::windows::Mp4Writer`) memakai aturan yang sama persis, sehingga
// perilaku timestamp/dimensi dapat diuji unit di Linux.
// ---------------------------------------------------------------------------

use std::sync::Arc;

/// Satuan timestamp Media Foundation: 100 nanodetik.
pub const HNS_PER_SECOND: i64 = 10_000_000;

/// Dimensi encoder H.264 yang sudah aman: genap, minimal 2, stride NV12
/// rapat sama dengan lebar (baris pertama adalah baris atas).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EncoderDimensions {
    pub width: u32,
    pub height: u32,
    /// `MF_MT_DEFAULT_STRIDE` untuk input NV12. Selalu positif (top-down)
    /// dan sama dengan `width`, jadi buffer NV12 rapat tanpa padding.
    pub stride: u32,
}

impl EncoderDimensions {
    /// Panjang buffer NV12 rapat: bidang Y `width*height` + bidang UV
    /// interleaved `width*height/2`.
    pub fn nv12_len(self) -> usize {
        self.width as usize * self.height as usize * 3 / 2
    }

    /// Offset bidang UV di dalam buffer NV12 rapat.
    pub fn uv_offset(self) -> usize {
        self.width as usize * self.height as usize
    }
}

/// Membulatkan dimensi ke bawah menjadi genap (syarat NV12 4:2:0/H.264).
/// Mengembalikan `None` bila sumber lebih kecil dari 2x2 atau lebih besar
/// dari batas wajar encoder (4096x2160); pemanggil wajib gagal terang,
/// bukan menulis stream setengah rusak.
pub fn normalize_encoder_dimensions(width: u32, height: u32) -> Option<EncoderDimensions> {
    if width < 2 || height < 2 || width > 4096 || height > 2160 {
        return None;
    }
    let width = width & !1;
    let height = height & !1;
    Some(EncoderDimensions {
        width,
        height,
        stride: width,
    })
}

/// FPS rekam yang didukung (RC10 S096): pilihan UI 24/30/60/90/120
/// kini BENAR-BENAR dipakai encoder/pacer, tidak lagi dijepit
/// diam-diam ke 30. Nilai lain di-snap ke terdekat (seri memilih
/// beban lebih rendah).
pub fn normalize_record_fps(requested_fps: u32) -> u32 {
    const ALLOWED: [u32; 5] = [24, 30, 60, 90, 120];
    let mut best = 30;
    let mut best_diff = u32::MAX;
    for fps in ALLOWED {
        let diff = fps.abs_diff(requested_fps);
        if diff < best_diff {
            best = fps;
            best_diff = diff;
        }
    }
    best
}

/// Estimator bitrate tunggal RC10 (dulu dua kurva berbeda di
/// capture::estimate_video_bitrate_bps dan
/// normalize_video_bitrate_bps): basis 720p30 per preset,
/// faktor piksel pangkat 0,55, faktor fps akar (fps nyata
/// sampai 120).
pub fn estimate_bitrate_bps(width: u32, height: u32, fps: u32, base_720p30: f64) -> u32 {
    let pixels = width.max(1) as f64 * height.max(1) as f64;
    let pixel_factor = (pixels / (1_280.0 * 720.0)).powf(0.55);
    let fps_factor = (fps.clamp(1, 120) as f64 / 30.0).sqrt();
    (base_720p30 * pixel_factor * fps_factor).round() as u32
}

/// Lantai bitrate desktop-teks RC11 (uji fisik: rekaman
/// 1366x768 hanya ~1,5 Mbps dan burik): untuk frame >= ~1 Mpx
/// target rata-rata tidak boleh di bawah kurva 720p30 =
/// 5,6 Mbps (1366x768/30 = ~6,0 Mbps, 1080p30 = ~8,8 Mbps,
/// di dalam rentang 6-12 Mbps), dibatasi 12 Mbps agar laptop
/// i3 Gen 2 tidak dibebani bitrate raksasa. Bitrate lebih
/// tinggi tidak menambah beban CPU per frame secara berarti;
/// yang menentukan beban adalah resolusi/fps/preset encoder.
/// Frame kecil (<1 Mpx, mis. preset Hemat 720p) tetap
/// menghormati permintaan eksplisit pemanggil.
pub fn desktop_text_floor_bps(dimensions: EncoderDimensions, fps: u32) -> u32 {
    let pixels = dimensions.width as u64 * dimensions.height as u64;
    if pixels < 1_000_000 {
        return 0;
    }
    estimate_bitrate_bps(dimensions.width, dimensions.height, fps, 5_600_000.0).min(12_000_000)
}

/// Bitrate video wajar: 0 berarti estimasi anti-burik
/// (720p30 ~5,6 Mbps); nilai eksplisit dijepit ke
/// 300 kbit/s..=20 Mbit/s dan diangkat ke lantai
/// desktop-teks untuk frame besar agar `MF_MT_AVG_BITRATE`
/// tidak pernah terlalu rendah untuk teks layar.
pub fn normalize_video_bitrate_bps(
    requested_bps: u32,
    dimensions: EncoderDimensions,
    fps: u32,
) -> u32 {
    let estimate = estimate_bitrate_bps(dimensions.width, dimensions.height, fps, 5_600_000.0);
    let chosen = if requested_bps == 0 {
        estimate
    } else {
        requested_bps
    };
    chosen
        .max(desktop_text_floor_bps(dimensions, fps))
        .clamp(300_000, 20_000_000)
}

/// Bitrate AAC yang benar-benar diterima encoder AAC Microsoft untuk
/// 48 kHz stereo: 96/128/160/192 kbit/s (12.000/16.000/20.000/24.000
/// byte/detik). Nilai lain dibulatkan ke yang terdekat; `None` atau
/// `Some(0)` berarti tanpa stream audio sama sekali (bersih, bukan stream
/// audio kosong yang setengah rusak).
pub fn normalize_aac_bitrate_bps(requested_bps: Option<u32>) -> Option<u32> {
    let requested = requested_bps.filter(|bps| *bps > 0)?;
    const SUPPORTED: [u32; 4] = [96_000, 128_000, 160_000, 192_000];
    SUPPORTED
        .into_iter()
        .min_by_key(|bps| bps.abs_diff(requested))
}

/// Format HRESULT sebagai `0x80004005` untuk pesan error/dialog UI.
pub fn format_hresult(code: i32) -> String {
    format!("0x{:08X}", code as u32)
}

/// Buang semua token heksadesimal `0x...` (beserta pembungkus
/// `(HRESULT ...)` / `(...)` kosong yang tertinggal) dari teks
/// detail galat. `windows::core::Error` Display sudah menyertakan
/// `(0x...)`, jadi menempelkan HRESULT lagi mencetaknya ganda
/// (S140: 2-3x dalam satu pesan).
pub fn strip_hresult_tokens(detail: &str) -> String {
    let mut out = String::with_capacity(detail.len());
    let bytes = detail.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'0'
            && index + 2 < bytes.len()
            && (bytes[index + 1] == b'x' || bytes[index + 1] == b'X')
            && bytes[index + 2].is_ascii_hexdigit()
        {
            index += 2;
            while index < bytes.len() && bytes[index].is_ascii_hexdigit() {
                index += 1;
            }
            continue;
        }
        // Salin satu char UTF-8 utuh.
        let rest = &detail[index..];
        let ch_len = rest.chars().next().map_or(1, char::len_utf8);
        out.push_str(&rest[..ch_len]);
        index += ch_len;
    }
    // Rapikan sisa pembungkus: "(HRESULT )", "()", spasi ganda.
    // Also drop a bare "HRESULT"/"HRESULT:" label left behind by
    // the token removal, so the formatted message prints the
    // label exactly once as well as the code.
    let cleaned = out
        .replace("(HRESULT )", "")
        .replace("(HRESULT)", "")
        .replace("()", "")
        .replace("HRESULT:", "")
        .replace("HRESULT", "");
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Pesan galat bertahap dengan HRESULT tercetak TEPAT SEKALI
/// (S140), berapa pun token `0x...` yang sudah ada di detail.
pub fn format_stage_hresult_error(stage: &str, detail: &str, code: i32) -> String {
    let detail = strip_hresult_tokens(detail);
    if detail.is_empty() {
        format!("{stage} (HRESULT {})", format_hresult(code))
    } else {
        format!("{stage}: {detail} (HRESULT {})", format_hresult(code))
    }
}

/// Ring-pool slot for the Nth sample written by one writer.
/// Eight slots keep a sample/buffer pair out of reuse for eight
/// further samples, so the sink writer has finished with it in
/// practice before its buffer is rewritten (S0301/S0302).
pub const SAMPLE_POOL_SLOTS: usize = 8;

pub const fn sample_pool_slot(sequence: u64) -> usize {
    (sequence % SAMPLE_POOL_SLOTS as u64) as usize
}

/// Byte length as the u32 Media Foundation expects, rejecting
/// (never truncating) lengths above u32::MAX (S0171).
pub fn sample_len_u32(len: usize) -> Option<u32> {
    u32::try_from(len).ok()
}

/// Slot frame untuk timestamp: pembulatan ke slot fps terdekat.
/// Timestamp negatif dijepit ke slot 0.
pub fn video_slot_for_timestamp(timestamp_hns: i64, fps: u32) -> u64 {
    let fps = fps.max(1) as i128;
    let timestamp = timestamp_hns.max(0) as i128;
    ((timestamp * fps + (HNS_PER_SECOND as i128 / 2)) / HNS_PER_SECOND as i128) as u64
}

/// Timestamp kanonis awal slot: `slot * 10.000.000 / fps` (integer eksak,
/// tanpa drift floating point). Untuk 30 fps: 0, 333.333, 666.666,
/// 1.000.000, ... sehingga durasi bergantian 333.333/333.334 dan total
/// satu detik tepat 10.000.000.
pub fn video_timestamp_for_slot(slot: u64, fps: u32) -> i64 {
    (slot as i128 * HNS_PER_SECOND as i128 / fps.max(1) as i128) as i64
}

/// Durasi eksak satu slot: selisih timestamp kanonis slot berikutnya.
pub fn video_duration_for_slot(slot: u64, fps: u32) -> i64 {
    video_timestamp_for_slot(slot + 1, fps) - video_timestamp_for_slot(slot, fps)
}

/// Hasil penugasan timestamp satu frame video.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoAssignment {
    pub slot: u64,
    pub timestamp_hns: i64,
    pub duration_hns: i64,
    /// Slot kosong sebelum frame ini (desktop idle / frame terbuang).
    /// Pemanggil boleh mengisi ulang frame NV12 terakhir untuk slot ini.
    pub gap_slots: u64,
}

/// Timeline video monotonik. Frame yang jatuh ke slot yang sama atau lebih
/// awal dari frame sebelumnya (capture lebih cepat dari fps encoder, atau
/// timestamp mundur) dibuang dengan `None`, tidak pernah ditulis dengan
/// timestamp duplikat/mundur yang membuat MP4 tidak dapat diputar.
#[derive(Debug, Clone)]
pub struct VideoTimeline {
    fps: u32,
    last_slot: Option<u64>,
    dropped_duplicates: u64,
}

impl VideoTimeline {
    pub fn new(fps: u32) -> Self {
        Self {
            fps: normalize_record_fps(fps),
            last_slot: None,
            dropped_duplicates: 0,
        }
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    pub fn dropped_duplicates(&self) -> u64 {
        self.dropped_duplicates
    }

    pub fn last_slot(&self) -> Option<u64> {
        self.last_slot
    }

    /// Akhir media video (timestamp + durasi frame terakhir), 0 bila kosong.
    pub fn end_hns(&self) -> i64 {
        self.last_slot
            .map(|slot| video_timestamp_for_slot(slot + 1, self.fps))
            .unwrap_or(0)
    }

    /// Menghitung penugasan tanpa mengubah state. Panggil
    /// [`Self::commit`] hanya setelah `WriteSample` benar-benar sukses,
    /// agar retry fallback software memakai slot yang sama.
    pub fn plan(&self, timestamp_hns: i64) -> Option<VideoAssignment> {
        let slot = video_slot_for_timestamp(timestamp_hns, self.fps);
        if let Some(last) = self.last_slot
            && slot <= last
        {
            return None;
        }
        let gap_slots = self
            .last_slot
            .map(|last| slot.saturating_sub(last + 1))
            .unwrap_or(0);
        Some(VideoAssignment {
            slot,
            timestamp_hns: video_timestamp_for_slot(slot, self.fps),
            duration_hns: video_duration_for_slot(slot, self.fps),
            gap_slots,
        })
    }

    pub fn commit(&mut self, assignment: VideoAssignment) {
        self.last_slot = Some(assignment.slot);
    }

    /// `plan` + `commit` sekaligus; frame duplikat dihitung sebagai drop.
    pub fn assign(&mut self, timestamp_hns: i64) -> Option<VideoAssignment> {
        match self.plan(timestamp_hns) {
            Some(assignment) => {
                self.commit(assignment);
                Some(assignment)
            }
            None => {
                self.dropped_duplicates = self.dropped_duplicates.saturating_add(1);
                None
            }
        }
    }

    pub fn note_dropped_duplicate(&mut self) {
        self.dropped_duplicates = self.dropped_duplicates.saturating_add(1);
    }
}

/// Konversi satu piksel ke Y BT.709 limited-range (16..=235), integer
/// fixed-point agar murah di i3 Gen2 (tanpa float per piksel).
#[inline]
fn bt709_y(r: u32, g: u32, b: u32) -> u8 {
    ((47 * r + 157 * g + 16 * b + 128) >> 8) as u8 + 16
}

/// Konversi rata-rata 2x2 piksel ke pasangan UV BT.709 limited-range.
#[inline]
fn bt709_uv(r: u32, g: u32, b: u32) -> (u8, u8) {
    // r/g/b adalah rata-rata 0..=255 dari blok 2x2.
    let cb = 128 + ((-26 * r as i32 - 86 * g as i32 + 112 * b as i32 + 128) >> 8);
    let cr = 128 + ((112 * r as i32 - 102 * g as i32 - 10 * b as i32 + 128) >> 8);
    (cb.clamp(16, 240) as u8, cr.clamp(16, 240) as u8)
}

/// Inti konversi BGRA/RGBA (stride sumber eksplisit) ke NV12 rapat yang
/// sudah dialokasikan pemanggil. `red_offset` 2 untuk BGRA, 0 untuk RGBA.
/// Mengembalikan `false` tanpa menulis apa pun bila buffer tidak cukup.
fn convert_to_nv12_into(
    source: &[u8],
    source_stride: usize,
    dimensions: EncoderDimensions,
    red_offset: usize,
    out: &mut [u8],
) -> bool {
    let width = dimensions.width as usize;
    let height = dimensions.height as usize;
    if source_stride < width * 4
        || source.len() < source_stride * (height - 1) + width * 4
        || out.len() < dimensions.nv12_len()
    {
        return false;
    }
    let blue_offset = 2 - red_offset;
    // Bidang Y.
    for y in 0..height {
        let row = &source[y * source_stride..y * source_stride + width * 4];
        let y_row = &mut out[y * width..(y + 1) * width];
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            y_row[x] = bt709_y(
                pixel[red_offset] as u32,
                pixel[1] as u32,
                pixel[blue_offset] as u32,
            );
        }
    }
    // Bidang UV interleaved, chroma dirata-rata dari blok 2x2.
    let uv_offset = dimensions.uv_offset();
    for y in (0..height).step_by(2) {
        let row_a = &source[y * source_stride..y * source_stride + width * 4];
        let row_b = &source[(y + 1) * source_stride..(y + 1) * source_stride + width * 4];
        let uv_row_start = uv_offset + (y / 2) * width;
        for x in (0..width).step_by(2) {
            let mut sum = [0u32; 3];
            for row in [row_a, row_b] {
                for dx in [0usize, 4] {
                    let pixel = &row[x * 4 + dx..x * 4 + dx + 4];
                    sum[0] += pixel[red_offset] as u32;
                    sum[1] += pixel[1] as u32;
                    sum[2] += pixel[blue_offset] as u32;
                }
            }
            let (cb, cr) = bt709_uv(sum[0] / 4, sum[1] / 4, sum[2] / 4);
            out[uv_row_start + x] = cb;
            out[uv_row_start + x + 1] = cr;
        }
    }
    true
}

/// BGRA top-down (format native DXGI/WGC/GDI) langsung ke NV12 tanpa
/// perantara RGBA: satu-satunya copy adalah baca tekstur staging, lalu
/// konversi ini menulis langsung ke buffer NV12 milik pemanggil yang
/// dipakai ulang antar-frame. Dimensi ganjil dibulatkan ke bawah genap.
pub fn bgra_to_nv12_into(
    bgra: &[u8],
    source_stride: usize,
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) -> bool {
    let Some(dimensions) = normalize_encoder_dimensions(width, height) else {
        return false;
    };
    out.resize(dimensions.nv12_len(), 0);
    convert_to_nv12_into(bgra, source_stride, dimensions, 2, out)
}

/// RGBA top-down rapat ke NV12 di buffer pemanggil yang dipakai ulang.
pub fn rgba_to_nv12_into(rgba: &[u8], width: u32, height: u32, out: &mut Vec<u8>) -> bool {
    let Some(dimensions) = normalize_encoder_dimensions(width, height) else {
        return false;
    };
    out.resize(dimensions.nv12_len(), 0);
    convert_to_nv12_into(rgba, dimensions.width as usize * 4, dimensions, 0, out)
}

/// Skala BGRA nearest-neighbour ke dimensi encoder di buffer pemanggil
/// yang dipakai ulang. Dipakai thread rekam bila dimensi capture (mis.
/// layar 1920x1080) berbeda dari dimensi encoder preset (mis. Hemat
/// 1280x720); sesudahnya buffer hasil langsung masuk
/// [`Nv12FrameCache::convert_bgra`]. Mengembalikan `false` tanpa menulis
/// hasil valid bila dimensi/stride/buffer sumber tidak masuk akal.
pub fn scale_bgra_nearest_into(
    source: &[u8],
    source_stride: usize,
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
    out: &mut Vec<u8>,
) -> bool {
    if source_width == 0 || source_height == 0 || target_width == 0 || target_height == 0 {
        return false;
    }
    let source_width = source_width as usize;
    let source_height = source_height as usize;
    let target_width = target_width as usize;
    let target_height = target_height as usize;
    if source_stride < source_width * 4
        || source.len() < source_stride * (source_height - 1) + source_width * 4
    {
        return false;
    }
    out.resize(target_width * target_height * 4, 0);
    for y in 0..target_height {
        let source_y = y * source_height / target_height;
        let source_row = &source[source_y * source_stride..];
        let target_row = &mut out[y * target_width * 4..(y + 1) * target_width * 4];
        for x in 0..target_width {
            let source_x = x * source_width / target_width;
            target_row[x * 4..x * 4 + 4]
                .copy_from_slice(&source_row[source_x * 4..source_x * 4 + 4]);
        }
    }
    true
}

/// Downscale BGRA tajam RC9: rata-rata area (box filter dengan
/// bobot pecahan tepi) bila mengecil, bilinear bila membesar.
///
/// Akar burik kedua RC8: nearest-neighbor 1366->1280 membuang
/// piksel acak sehingga huruf teks patah/beralias. Area-average
/// memakai semua piksel sumber; teks tetap terbaca sesudah
/// downscale kecil. Biaya: satu lintasan atas piksel sumber,
/// buffer tujuan dipakai ulang pemanggil.
#[allow(clippy::too_many_arguments)]
pub fn scale_bgra_sharp_into(
    source: &[u8],
    source_stride: usize,
    source_width: u32,
    source_height: u32,
    target_width: u32,
    target_height: u32,
    out: &mut Vec<u8>,
) -> bool {
    if source_width == 0 || source_height == 0 || target_width == 0 || target_height == 0 {
        return false;
    }
    let (sw, sh) = (source_width as usize, source_height as usize);
    let (tw, th) = (target_width as usize, target_height as usize);
    if source_stride < sw * 4 || source.len() < source_stride * (sh - 1) + sw * 4 {
        return false;
    }
    out.resize(tw * th * 4, 0);
    if tw == sw && th == sh {
        for y in 0..sh {
            out[y * tw * 4..(y + 1) * tw * 4]
                .copy_from_slice(&source[y * source_stride..y * source_stride + sw * 4]);
        }
        return true;
    }
    // RC10: fixed-point integer (bobot 1/256) ringan untuk
    // i3 Gen 2; tanpa f64 per piksel.
    let x_ratio_q = ((sw as u64) << 16) / tw as u64;
    let y_ratio_q = ((sh as u64) << 16) / th as u64;
    for ty in 0..th {
        let y0_q = ty as u64 * y_ratio_q;
        let y1_q = (((ty + 1) as u64 * y_ratio_q).min((sh as u64) << 16)).max(y0_q + 1);
        let sy_start = (y0_q >> 16) as usize;
        let sy_end = (((y1_q + 0xFFFF) >> 16) as usize).min(sh).max(sy_start + 1);
        for tx in 0..tw {
            let x0_q = tx as u64 * x_ratio_q;
            let x1_q = (((tx + 1) as u64 * x_ratio_q).min((sw as u64) << 16)).max(x0_q + 1);
            let sx_start = (x0_q >> 16) as usize;
            let sx_end = (((x1_q + 0xFFFF) >> 16) as usize).min(sw).max(sx_start + 1);
            let mut acc = [0u64; 4];
            let mut weight_sum = 0u64;
            for sy in sy_start..sy_end {
                let wy = (y1_q.min(((sy + 1) as u64) << 16))
                    .saturating_sub(y0_q.max((sy as u64) << 16))
                    >> 8;
                if wy == 0 {
                    continue;
                }
                let row = sy * source_stride;
                for sx in sx_start..sx_end {
                    let wx = (x1_q.min(((sx + 1) as u64) << 16))
                        .saturating_sub(x0_q.max((sx as u64) << 16))
                        >> 8;
                    if wx == 0 {
                        continue;
                    }
                    let weight = wx * wy;
                    let pixel = row + sx * 4;
                    for channel in 0..4 {
                        acc[channel] += source[pixel + channel] as u64 * weight;
                    }
                    weight_sum += weight;
                }
            }
            let dst = (ty * tw + tx) * 4;
            for channel in 0..4 {
                if let Some(value) = (acc[channel] + weight_sum / 2).checked_div(weight_sum) {
                    out[dst + channel] = value.min(255) as u8;
                }
            }
            out[dst + 3] = 255;
        }
    }
    true
}

/// Kompatibilitas API lama. Input yang terlalu pendek atau dimensi tidak
/// valid menghasilkan buffer hitam berukuran benar, bukan panic.
pub fn rgba_to_nv12(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    if !rgba_to_nv12_into(rgba, width, height, &mut out)
        && let Some(dimensions) = normalize_encoder_dimensions(width, height)
    {
        out = vec![16u8; dimensions.nv12_len()];
        for byte in &mut out[dimensions.uv_offset()..] {
            *byte = 128;
        }
    }
    out
}

/// Cache frame NV12 terakhir yang sudah dikonversi. Saat desktop idle
/// (capture mengembalikan `None`), thread rekam mengirim ulang `Arc` yang
/// sama: tanpa konversi ulang, tanpa copy frame, hanya increment refcount.
/// Frame baru dialokasikan sekali lalu dibagikan ke cache + antrean encoder.
#[derive(Debug, Default)]
pub struct Nv12FrameCache {
    frame: Option<Arc<Vec<u8>>>,
    dimensions: Option<EncoderDimensions>,
    conversions: u64,
    reuses: u64,
}

impl Nv12FrameCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn conversions(&self) -> u64 {
        self.conversions
    }

    pub fn reuses(&self) -> u64 {
        self.reuses
    }

    pub fn dimensions(&self) -> Option<EncoderDimensions> {
        self.dimensions
    }

    /// Mengonversi frame BGRA baru dan menyimpannya sebagai frame idle.
    pub fn convert_bgra(
        &mut self,
        bgra: &[u8],
        source_stride: usize,
        width: u32,
        height: u32,
    ) -> Option<Arc<Vec<u8>>> {
        let dimensions = normalize_encoder_dimensions(width, height)?;
        // RC9: pakai ulang alokasi frame lama bila Arc-nya sudah
        // unik (encoder selesai), kurangi alokasi per frame.
        let mut buffer = match self.frame.take() {
            Some(old) => match Arc::try_unwrap(old) {
                Ok(mut vec) => {
                    vec.resize(dimensions.nv12_len(), 0);
                    vec
                }
                Err(shared) => {
                    self.frame = Some(shared);
                    vec![0u8; dimensions.nv12_len()]
                }
            },
            None => vec![0u8; dimensions.nv12_len()],
        };
        if !convert_to_nv12_into(bgra, source_stride, dimensions, 2, &mut buffer) {
            return None;
        }
        let frame: Arc<Vec<u8>> = Arc::new(buffer);
        self.frame = Some(frame.clone());
        self.dimensions = Some(dimensions);
        self.conversions = self.conversions.saturating_add(1);
        Some(frame)
    }

    /// Frame terakhir untuk slot idle; `None` bila belum ada frame sama
    /// sekali (pemanggil menunggu frame pertama, tidak menulis hitam).
    pub fn reuse_idle(&mut self) -> Option<Arc<Vec<u8>>> {
        let frame = self.frame.clone()?;
        self.reuses = self.reuses.saturating_add(1);
        Some(frame)
    }
}

/// Mode encoder yang akhirnya dipakai writer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderMode {
    /// Transform hardware (mis. Intel Quick Sync) diizinkan dan sample
    /// video pertama diterima.
    HardwarePreferred,
    /// Encoder H.264 software Microsoft. Dipakai bila probe hardware
    /// kosong atau sample pertama hardware gagal.
    Software,
}

impl EncoderMode {
    pub fn name(self) -> &'static str {
        match self {
            Self::HardwarePreferred => "hardware (Quick Sync/vendor)",
            Self::Software => "software Microsoft H.264",
        }
    }
}

/// Hasil validasi pasca-Stop lewat MF Source Reader. UI dialog dapat
/// menampilkan field ini apa adanya; semua nilai berasal dari file yang
/// dibuka ulang, bukan dari state writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp4Validation {
    pub path: PathBuf,
    pub file_bytes: u64,
    pub duration_hns: i64,
    pub video_width: u32,
    pub video_height: u32,
    pub has_audio: bool,
    pub audio_sample_rate: Option<u32>,
    pub audio_channels: Option<u32>,
    pub first_frame_timestamp_hns: i64,
    pub first_frame_bytes: u32,
}

impl Mp4Validation {
    pub fn duration_seconds(&self) -> f64 {
        self.duration_hns as f64 / HNS_PER_SECOND as f64
    }
}

/// Kegagalan finalisasi/validasi dengan tahap dan HRESULT bila ada, agar UI
/// dialog tidak hanya menampilkan "gagal" tanpa sebab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp4ValidationError {
    pub stage: &'static str,
    pub message: String,
    pub hresult: Option<i32>,
}

impl Mp4ValidationError {
    pub fn new(stage: &'static str, message: impl Into<String>) -> Self {
        Self {
            stage,
            message: message.into(),
            hresult: None,
        }
    }

    pub fn with_hresult(stage: &'static str, message: impl Into<String>, hresult: i32) -> Self {
        Self {
            stage,
            // S140: detail dari windows::core::Error sudah memuat
            // "(0x...)"; buang agar Display mencetak tepat sekali.
            message: strip_hresult_tokens(&message.into()),
            hresult: Some(hresult),
        }
    }
}

impl fmt::Display for Mp4ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.hresult {
            Some(code) => write!(
                f,
                "{}: {} (HRESULT {})",
                self.stage,
                self.message,
                format_hresult(code)
            ),
            None => write!(f, "{}: {}", self.stage, self.message),
        }
    }
}

impl std::error::Error for Mp4ValidationError {}

/// Laporan finalisasi lengkap untuk UI/log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mp4FinalizeReport {
    pub validation: Mp4Validation,
    pub encoder_mode: EncoderMode,
    pub video_frames_written: u64,
    pub dropped_duplicate_video_frames: u64,
    pub silence_frames_written: u64,
    pub hardware_encoders_found: Vec<String>,
}

/// Timer toolbar rekam `HH:MM:SS` dengan leading zero di semua komponen
/// (rc6 T6): 1 detik tampil `00:00:01`, bukan `00:00:1`. Jam boleh
/// melewati 99 untuk rekaman sangat panjang (`100:00:00`).
pub fn format_record_timer(total_seconds: u64) -> String {
    format!(
        "{:02}:{:02}:{:02}",
        total_seconds / 3600,
        total_seconds / 60 % 60,
        total_seconds % 60
    )
}

/// Penghitung frame drop rekam yang baru aktif setelah encoder siap dan
/// frame video pertama berhasil ditulis (rc6 T6, akar "drop 231").
///
/// Sebelum `arm_after_first_frame`, semua drop yang dilaporkan adalah
/// artefak inisialisasi: gate rekam terbuka sementara `Mp4Writer`
/// (MFStartup/probe hardware/BeginWriting) dan frame capture pertama
/// masih berjalan di i3 lama, sehingga slot pacing yang terlewat dan
/// antrean channel penuh terhitung ratusan dalam detik pertama. Drop
/// pra-arm diabaikan dan counter di-reset tepat saat arm, jadi badge
/// toolbar hanya menunjukkan drop nyata selama rekaman berjalan.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DropCounterGate {
    armed: bool,
    dropped: u64,
}

impl DropCounterGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_armed(&self) -> bool {
        self.armed
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Mencatat `count` frame drop. Sebelum arm: diabaikan (artefak init).
    pub fn note_drops(&mut self, count: u64) {
        if self.armed {
            self.dropped = self.dropped.saturating_add(count);
        }
    }

    /// Encoder siap + frame pertama tertulis: reset counter ke nol dan
    /// mulai menghitung drop nyata. Mengembalikan jumlah drop pra-arm
    /// yang dibuang (untuk log), selalu 0 karena tidak pernah dicatat.
    pub fn arm_after_first_frame(&mut self) -> u64 {
        let discarded = if self.armed { 0 } else { self.dropped };
        self.dropped = 0;
        self.armed = true;
        discarded
    }
}

/// Badge drop toolbar hanya muncul bila laju drop nyata melewati
/// 5 frame/detik (rc6 T6); drop sesekali tidak mengotori toolbar.
pub fn drop_badge_visible(drops_in_window: u64, window_seconds: f64) -> bool {
    window_seconds > 0.0 && drops_in_window as f64 / window_seconds > 5.0
}

/// Keputusan cleanup `Mp4Writer::drop` (rc6 T1): jalur `?` yang keluar
/// sebelum `finalize_validated()` tidak boleh menghilangkan rekaman.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mp4WriterDropAction {
    /// Writer sudah difinalisasi/ditutup eksplisit: tidak ada yang dilakukan.
    NoOp,
    /// Ada frame video tertulis: coba finalize best-effort agar file
    /// parsial tetap dapat diputar/dipulihkan.
    FinalizeBestEffort,
    /// Belum ada frame video: cukup lepas writer (buka file lock),
    /// file parsial dibiarkan untuk pemulihan/pembersihan berikutnya.
    ReleaseOnly,
}

pub fn mp4_writer_drop_action(
    inner_present: bool,
    video_frames_written: u64,
    first_video_written: bool,
) -> Mp4WriterDropAction {
    if !inner_present {
        Mp4WriterDropAction::NoOp
    } else if first_video_written && video_frames_written > 0 {
        Mp4WriterDropAction::FinalizeBestEffort
    } else {
        Mp4WriterDropAction::ReleaseOnly
    }
}

/// Perlakuan berkas `*.partial.mp4` sisa rekaman sebelumnya (rc6 T7):
/// 0 byte tidak berisi apa pun dan aman dibersihkan otomatis; di atas
/// 0 byte harus ditanyakan ke pengguna, tidak pernah dihapus diam-diam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PartialFileAction {
    RemoveEmpty,
    PromptRecovery,
}

pub fn classify_partial_file(file_bytes: u64) -> PartialFileAction {
    if file_bytes == 0 {
        PartialFileAction::RemoveEmpty
    } else {
        PartialFileAction::PromptRecovery
    }
}

/// Hapus `path` hanya bila berkas itu ada dan berukuran tepat 0 byte
/// (RC7 Tahap 1, audit 1.4). Berkas berisi tidak pernah disentuh.
/// Mengembalikan true bila berkas kosong berhasil dihapus. Dipakai
/// sesudah Stop/Cancel/Error rekaman dan kegagalan `--encode-test`.
pub fn remove_file_if_empty(path: &Path) -> bool {
    let is_empty = std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() == 0);
    if !is_empty {
        return false;
    }
    match std::fs::remove_file(path) {
        Ok(()) => {
            crate::logging::log(&format!(
                "berkas 0 byte dibersihkan otomatis: {}",
                path.display()
            ));
            true
        }
        Err(error) => {
            crate::logging::log(&format!(
                "berkas 0 byte gagal dibersihkan {}: {error}",
                path.display()
            ));
            false
        }
    }
}

/// Bersihkan semua `*.partial.mp4` 0 byte di `directory` (startup
/// Hub, RC7 1.4) tanpa dialog: berkas kosong tidak berisi apa pun.
/// Parsial berisi (>0 byte) dan berkas lain dibiarkan persis apa
/// adanya untuk pemulihan. Mengembalikan path yang terhapus.
pub fn remove_empty_partial_files(directory: &Path) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return removed;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_partial = path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".partial.mp4"));
        if is_partial && remove_file_if_empty(&path) {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// RC12 B06-N1: hapus `*.partial.mp4` lama di folder review sementara.
/// Rekaman yang masih berjalan selalu lebih muda dari `max_age`, sehingga
/// berkas aktif tidak ikut terhapus. Sisa crash sebelumnya dibersihkan.
pub fn remove_stale_review_partials(
    directory: &Path,
    max_age: std::time::Duration,
) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return removed;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !name.ends_with(".partial.mp4") {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let too_old = modified.elapsed().map(|age| age > max_age).unwrap_or(false);
        if too_old && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// `B06-N7`: sapu sisa `.partial.gif` dan `.luke-backup` yatim.
///
/// Keduanya hanya artefak antara: GIF yang gagal ditulis dan cadangan
/// video sebelum edit. Yang lebih tua dari `max_age` adalah sisa crash.
/// Fungsi ini TIDAK menyentuh berkas lain: akhiran harus tepat.
pub fn remove_stale_orphans(directory: &Path, max_age: std::time::Duration) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return removed;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        if !(name.ends_with(".partial.gif") || name.ends_with(".luke-backup")) {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let too_old = modified.elapsed().map(|age| age > max_age).unwrap_or(false);
        if too_old && std::fs::remove_file(&path).is_ok() {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// Bersihkan folder temp Review (RC7 Tahap 2): hanya berkas
/// `*.partial.mp4`/`*.mp4` berukuran tepat 0 byte. Rekaman review
/// berisi (menunggu Simpan/Buang pengguna) tidak pernah disentuh.
/// Dipanggil saat startup Hub, awal rekaman, Cancel, dan sesudah
/// Buang/Kembali dari Review.
pub fn remove_empty_review_files(directory: &Path) -> Vec<PathBuf> {
    let mut removed = Vec::new();
    let Ok(entries) = std::fs::read_dir(directory) else {
        return removed;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        let is_review_video = name.ends_with(".partial.mp4") || name.ends_with(".mp4");
        if is_review_video && remove_file_if_empty(&path) {
            removed.push(path);
        }
    }
    removed.sort();
    removed
}

/// Skenario `--encode-test`: video saja dan video+audio sintetis, keduanya
/// lewat pipeline `IMFSinkWriter` yang sama dengan rekaman asli.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeTestScenario {
    VideoOnly,
    VideoAudio,
    /// RC10: 1366x768 (lebar tidak kelipatan 16) pola belah
    /// putih|hitam vertikal untuk uji piksel anti-diagonal CI.
    VideoAudio1366,
}

impl EncodeTestScenario {
    pub fn name(self) -> &'static str {
        match self {
            Self::VideoOnly => "video-only",
            Self::VideoAudio => "video+audio",
            Self::VideoAudio1366 => "video+audio-1366x768",
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Self::VideoOnly => "video-only",
            Self::VideoAudio => "video-audio",
            Self::VideoAudio1366 => "video-audio-1366x768",
        }
    }
}

/// Permintaan CLI encode-test yang sudah diurai (logika murni, diuji unit).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EncodeTestRequest {
    /// `--encode-test <path.mp4>`: dua skenario, file turunan
    /// `<stem>.video-only.mp4` dan `<stem>.video-audio.mp4`.
    Both(PathBuf),
    VideoOnly(PathBuf),
    VideoAudio(PathBuf),
    VideoAudio1366(PathBuf),
}

impl EncodeTestRequest {
    /// Pasangan (skenario, path output) yang harus dijalankan berurutan.
    pub fn jobs(&self) -> Vec<(EncodeTestScenario, PathBuf)> {
        match self {
            Self::Both(base) => vec![
                (
                    EncodeTestScenario::VideoOnly,
                    derived_encode_test_path(base, EncodeTestScenario::VideoOnly),
                ),
                (
                    EncodeTestScenario::VideoAudio,
                    derived_encode_test_path(base, EncodeTestScenario::VideoAudio),
                ),
            ],
            Self::VideoOnly(path) => vec![(EncodeTestScenario::VideoOnly, path.clone())],
            Self::VideoAudio(path) => vec![(EncodeTestScenario::VideoAudio, path.clone())],
            Self::VideoAudio1366(path) => {
                vec![(EncodeTestScenario::VideoAudio1366, path.clone())]
            }
        }
    }
}

/// `rekam.mp4` + video-only -> `rekam.video-only.mp4` di folder yang sama.
pub fn derived_encode_test_path(base: &Path, scenario: EncodeTestScenario) -> PathBuf {
    let stem = base
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .filter(|stem| !stem.is_empty())
        .unwrap_or_else(|| "encode-test".to_string());
    base.with_file_name(format!("{stem}.{}.mp4", scenario.suffix()))
}

/// Mengurai argumen CLI encode-test. Mengembalikan `None` bila argumen
/// pertama bukan flag encode-test, `Some(Err(..))` bila flag dikenal tetapi
/// path hilang. Pemanggil (app/main) cukup meneruskan `args` apa adanya.
pub fn parse_encode_test_args(args: &[String]) -> Option<Result<EncodeTestRequest, String>> {
    let flag = args.first()?.as_str();
    let path = || {
        args.get(1)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
            .ok_or_else(|| format!("{flag} membutuhkan path MP4"))
    };
    match flag {
        "--encode-test" => Some(path().map(EncodeTestRequest::Both)),
        "--encode-test-video-only" => Some(path().map(EncodeTestRequest::VideoOnly)),
        "--encode-test-video-audio" => Some(path().map(EncodeTestRequest::VideoAudio)),
        "--encode-test-1366" => Some(path().map(EncodeTestRequest::VideoAudio1366)),
        _ => None,
    }
}

#[cfg(test)]
mod nv12_tests {
    use super::*;

    #[test]
    fn nv12_size_black_white_red() {
        let black = rgba_to_nv12(&[0, 0, 0, 255].repeat(4), 2, 2);
        assert_eq!(black.len(), 6);
        assert_eq!(&black[..4], &[16, 16, 16, 16]);
        assert_eq!(&black[4..], &[128, 128]);

        let white = rgba_to_nv12(&[255, 255, 255, 255].repeat(4), 2, 2);
        assert_eq!(white[0], 235);
        assert_eq!(&white[4..], &[128, 128]);

        // Merah BT.709 limited: Y=63, Cb=102, Cr=240.
        let red = rgba_to_nv12(&[255, 0, 0, 255].repeat(4), 2, 2);
        assert_eq!(red[0], 63);
        assert_eq!(&red[4..], &[102, 240]);
    }

    #[test]
    fn bgra_and_rgba_agree_and_stride_is_honoured() {
        // Satu piksel merah + padding stride 8 byte per baris (2 piksel).
        let mut bgra = vec![0u8; 8 * 2];
        for y in 0..2 {
            for x in 0..2 {
                let i = y * 8 + x * 4;
                bgra[i..i + 4].copy_from_slice(&[0, 0, 255, 255]);
            }
        }
        let mut out = Vec::new();
        assert!(bgra_to_nv12_into(&bgra, 8, 2, 2, &mut out));
        assert_eq!(out, rgba_to_nv12(&[255, 0, 0, 255].repeat(4), 2, 2));
        // Buffer sumber terlalu pendek: gagal, bukan panic.
        assert!(!bgra_to_nv12_into(&bgra[..4], 8, 2, 2, &mut out));
        // Input RGBA pendek menghasilkan hitam berukuran benar.
        let fallback = rgba_to_nv12(&[255, 0, 0], 4, 4);
        assert_eq!(fallback.len(), 24);
        assert_eq!(fallback[0], 16);
    }

    #[test]
    fn dimensions_are_even_and_bounded() {
        let dims = normalize_encoder_dimensions(1365, 767).unwrap();
        assert_eq!((dims.width, dims.height, dims.stride), (1364, 766, 1364));
        assert_eq!(dims.nv12_len(), 1364 * 766 * 3 / 2);
        assert_eq!(normalize_encoder_dimensions(1, 720), None);
        assert_eq!(normalize_encoder_dimensions(0, 0), None);
        assert_eq!(normalize_encoder_dimensions(7680, 4320), None);
        assert_eq!(
            normalize_encoder_dimensions(1920, 1080)
                .unwrap()
                .uv_offset(),
            1920 * 1080
        );
    }

    #[test]
    fn fps_and_bitrates_are_normalized() {
        assert_eq!(normalize_record_fps(24), 24);
        assert_eq!(normalize_record_fps(30), 30);
        assert_eq!(normalize_record_fps(60), 60);
        assert_eq!(normalize_record_fps(90), 90);
        assert_eq!(normalize_record_fps(120), 120);
        assert_eq!(normalize_record_fps(999), 120);
        assert_eq!(normalize_record_fps(0), 24);

        let dims = normalize_encoder_dimensions(1280, 720).unwrap();
        assert_eq!(normalize_video_bitrate_bps(0, dims, 30), 5_600_000);
        assert_eq!(normalize_video_bitrate_bps(10, dims, 30), 300_000);
        assert_eq!(
            normalize_video_bitrate_bps(99_000_000, dims, 30),
            20_000_000
        );
        assert_eq!(normalize_video_bitrate_bps(1_500_000, dims, 30), 1_500_000);
        // RC11 lantai desktop-teks: 1366x768/1080p30 target
        // 6-12 Mbps walau pemanggil meminta ~1,5 Mbps.
        let laptop = normalize_encoder_dimensions(1366, 768).unwrap();
        let laptop_bps = normalize_video_bitrate_bps(1_500_000, laptop, 30);
        assert!(
            (6_000_000..=12_000_000).contains(&laptop_bps),
            "1366x768 {laptop_bps} bps"
        );
        assert_eq!(normalize_video_bitrate_bps(0, laptop, 30), laptop_bps);
        let full_hd = normalize_encoder_dimensions(1920, 1080).unwrap();
        let full_hd_bps = normalize_video_bitrate_bps(1_500_000, full_hd, 30);
        assert!(
            (6_000_000..=12_000_000).contains(&full_hd_bps),
            "1080p {full_hd_bps} bps"
        );
        // Permintaan eksplisit di atas lantai tetap dihormati.
        assert_eq!(
            normalize_video_bitrate_bps(10_000_000, laptop, 30),
            10_000_000
        );

        assert_eq!(normalize_aac_bitrate_bps(None), None);
        assert_eq!(normalize_aac_bitrate_bps(Some(0)), None);
        assert_eq!(normalize_aac_bitrate_bps(Some(96_000)), Some(96_000));
        assert_eq!(normalize_aac_bitrate_bps(Some(100_000)), Some(96_000));
        assert_eq!(normalize_aac_bitrate_bps(Some(128_000)), Some(128_000));
        assert_eq!(normalize_aac_bitrate_bps(Some(500_000)), Some(192_000));
    }

    #[test]
    fn video_timeline_is_monotonic_with_exact_durations() {
        let mut timeline = VideoTimeline::new(30);
        let first = timeline.assign(0).unwrap();
        assert_eq!((first.timestamp_hns, first.duration_hns), (0, 333_333));
        let second = timeline.assign(333_333).unwrap();
        assert_eq!(
            (second.timestamp_hns, second.duration_hns),
            (333_333, 333_333)
        );
        let third = timeline.assign(666_667).unwrap();
        assert_eq!(
            (third.timestamp_hns, third.duration_hns),
            (666_666, 333_334)
        );
        // Duplikat dan mundur dibuang, tidak ditulis.
        assert_eq!(timeline.assign(666_666), None);
        assert_eq!(timeline.assign(100), None);
        assert_eq!(timeline.dropped_duplicates(), 2);
        // Lompatan idle: slot kosong dilaporkan untuk reuse frame terakhir.
        let after_idle = timeline.assign(2_000_000).unwrap();
        assert_eq!(after_idle.slot, 6);
        assert_eq!(after_idle.gap_slots, 3);
        assert_eq!(timeline.end_hns(), video_timestamp_for_slot(7, 30));

        // 24 fps: durasi eksak 416.666/416.667 bergantian, total 1 detik pas.
        let total: i64 = (0..24).map(|slot| video_duration_for_slot(slot, 24)).sum();
        assert_eq!(total, HNS_PER_SECOND);
        let total30: i64 = (0..30).map(|slot| video_duration_for_slot(slot, 30)).sum();
        assert_eq!(total30, HNS_PER_SECOND);
    }

    #[test]
    fn plan_does_not_commit_until_success() {
        let mut timeline = VideoTimeline::new(30);
        let planned = timeline.plan(0).unwrap();
        assert_eq!(timeline.last_slot(), None);
        // Retry fallback memakai penugasan yang sama.
        assert_eq!(timeline.plan(0), Some(planned));
        timeline.commit(planned);
        assert_eq!(timeline.plan(0), None);
    }

    #[test]
    fn idle_cache_reuses_converted_frame_without_copy() {
        let mut cache = Nv12FrameCache::new();
        assert!(cache.reuse_idle().is_none());
        let bgra = [0u8, 0, 255, 255].repeat(4);
        let frame = cache.convert_bgra(&bgra, 8, 2, 2).unwrap();
        let idle = cache.reuse_idle().unwrap();
        assert!(Arc::ptr_eq(&frame, &idle));
        assert_eq!(cache.conversions(), 1);
        assert_eq!(cache.reuses(), 1);
    }

    #[test]
    fn bgra_scaling_nearest_down_and_up() {
        // 4x2: tiap piksel ditandai nilai B = indeks piksel.
        let mut source = vec![0u8; 4 * 2 * 4];
        for index in 0..8 {
            source[index * 4] = index as u8;
            source[index * 4 + 3] = 255;
        }
        let mut out = Vec::new();
        // Turun 4x2 -> 2x2 mengambil kolom 0,2 dari kedua baris.
        assert!(scale_bgra_nearest_into(&source, 16, 4, 2, 2, 2, &mut out));
        let picked: Vec<u8> = out.as_chunks::<4>().0.iter().map(|px| px[0]).collect();
        assert_eq!(picked, vec![0, 2, 4, 6]);
        // Naik 2x2 hasil -> 4x2 menggandakan tiap piksel.
        let small = out.clone();
        assert!(scale_bgra_nearest_into(&small, 8, 2, 2, 4, 2, &mut out));
        let picked: Vec<u8> = out.as_chunks::<4>().0.iter().map(|px| px[0]).collect();
        assert_eq!(picked, vec![0, 0, 2, 2, 4, 4, 6, 6]);
        // Stride/buffer tidak valid: gagal, bukan panic.
        assert!(!scale_bgra_nearest_into(&source, 8, 4, 2, 2, 2, &mut out));
        assert!(!scale_bgra_nearest_into(
            &source[..8],
            16,
            4,
            2,
            2,
            2,
            &mut out
        ));
        assert!(!scale_bgra_nearest_into(&source, 16, 0, 2, 2, 2, &mut out));
    }

    #[test]
    fn encode_test_args_parse_both_scenarios() {
        let both = parse_encode_test_args(&[
            "--encode-test".to_string(),
            "Video Saya/rekam.mp4".to_string(),
        ])
        .unwrap()
        .unwrap();
        let jobs = both.jobs();
        assert_eq!(jobs.len(), 2);
        assert_eq!(jobs[0].0, EncodeTestScenario::VideoOnly);
        assert!(jobs[0].1.ends_with("rekam.video-only.mp4"));
        assert_eq!(jobs[1].0, EncodeTestScenario::VideoAudio);
        assert!(jobs[1].1.ends_with("rekam.video-audio.mp4"));

        let single = parse_encode_test_args(&[
            "--encode-test-video-audio".to_string(),
            "out.mp4".to_string(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(single.jobs().len(), 1);
        assert!(parse_encode_test_args(&["--record".to_string()]).is_none());
        assert!(
            parse_encode_test_args(&["--encode-test".to_string()])
                .unwrap()
                .is_err()
        );
    }

    #[test]
    fn record_timer_always_has_leading_zeros() {
        assert_eq!(format_record_timer(0), "00:00:00");
        assert_eq!(format_record_timer(1), "00:00:01");
        assert_eq!(format_record_timer(9), "00:00:09");
        assert_eq!(format_record_timer(61), "00:01:01");
        assert_eq!(format_record_timer(3_661), "01:01:01");
        assert_eq!(format_record_timer(36_000), "10:00:00");
    }

    #[test]
    fn drop_counter_resets_after_encoder_and_first_frame_ready() {
        let mut gate = DropCounterGate::new();
        // Artefak init (kasus "drop 231"): tidak terhitung sebelum arm.
        gate.note_drops(231);
        assert_eq!(gate.dropped(), 0);
        assert!(!gate.is_armed());
        gate.arm_after_first_frame();
        assert!(gate.is_armed());
        assert_eq!(gate.dropped(), 0);
        // Drop nyata sesudah arm terhitung.
        gate.note_drops(3);
        gate.note_drops(2);
        assert_eq!(gate.dropped(), 5);
        // Badge hanya di atas 5 fps.
        assert!(!drop_badge_visible(5, 1.0));
        assert!(drop_badge_visible(6, 1.0));
        assert!(drop_badge_visible(11, 2.0));
        assert!(!drop_badge_visible(100, 0.0));
    }

    #[test]
    fn mp4_writer_drop_safety_decision() {
        // Sudah finalize eksplisit: Drop tidak menyentuh apa pun.
        assert_eq!(
            mp4_writer_drop_action(false, 90, true),
            Mp4WriterDropAction::NoOp
        );
        assert_eq!(
            mp4_writer_drop_action(false, 0, false),
            Mp4WriterDropAction::NoOp
        );
        // Error tulis di tengah rekaman: finalize best-effort, jaga parsial.
        assert_eq!(
            mp4_writer_drop_action(true, 90, true),
            Mp4WriterDropAction::FinalizeBestEffort
        );
        // Belum ada frame: lepas writer saja, jangan finalize stream kosong.
        assert_eq!(
            mp4_writer_drop_action(true, 0, false),
            Mp4WriterDropAction::ReleaseOnly
        );
        assert_eq!(
            mp4_writer_drop_action(true, 0, true),
            Mp4WriterDropAction::ReleaseOnly
        );
        // Klasifikasi parsial T7.
        assert_eq!(classify_partial_file(0), PartialFileAction::RemoveEmpty);
        assert_eq!(classify_partial_file(1), PartialFileAction::PromptRecovery);
    }

    #[test]
    fn empty_partial_cleanup_removes_only_zero_byte_partials() {
        // RC7 1.4: startup Hub / Stop / Cancel / Error / encode-test
        // gagal membersihkan 0 byte; berkas berisi tidak disentuh.
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-partial-cleanup-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let empty_partial = dir.join("recording-a.partial.mp4");
        let full_partial = dir.join("recording-b.partial.mp4");
        let empty_other = dir.join("catatan.txt");
        let empty_mp4 = dir.join("encode-test.mp4");
        std::fs::write(&empty_partial, b"").unwrap();
        std::fs::write(&full_partial, b"isi parsial").unwrap();
        std::fs::write(&empty_other, b"").unwrap();
        std::fs::write(&empty_mp4, b"").unwrap();

        // Sapuan folder hanya menghapus *.partial.mp4 0 byte.
        let removed = remove_empty_partial_files(&dir);
        assert_eq!(removed, vec![empty_partial.clone()]);
        assert!(!empty_partial.exists());
        assert!(full_partial.exists(), "parsial berisi wajib dipertahankan");
        assert!(empty_other.exists(), "berkas non-parsial tidak disentuh");
        assert!(empty_mp4.exists(), "sapuan folder khusus .partial.mp4");

        // Jalur berkas tunggal (encode-test gagal / parsial rekaman):
        // 0 byte terhapus, berisi dipertahankan, hilang = false.
        assert!(remove_file_if_empty(&empty_mp4));
        assert!(!empty_mp4.exists());
        assert!(!remove_file_if_empty(&full_partial));
        assert!(full_partial.exists());
        assert!(!remove_file_if_empty(&dir.join("tidak-ada.mp4")));
        // Folder tidak ada: tidak panik, tidak menghapus apa pun.
        assert!(remove_empty_partial_files(&dir.join("tidak-ada")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn review_temp_cleanup_removes_only_zero_byte_videos() {
        // RC7 Tahap 2: folder temp Review dibersihkan agresif untuk
        // 0 byte (partial maupun mp4), rekaman berisi menunggu
        // keputusan pengguna tidak pernah disentuh.
        let dir = std::env::temp_dir().join(format!(
            "luke-capture-review-cleanup-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let empty_partial = dir.join("recording-a.partial.mp4");
        let empty_review = dir.join("recording-b.mp4");
        let full_review = dir.join("recording-c.mp4");
        let full_partial = dir.join("recording-d.partial.mp4");
        let empty_other = dir.join("sidecar.lcmeta.json");
        std::fs::write(&empty_partial, b"").unwrap();
        std::fs::write(&empty_review, b"").unwrap();
        std::fs::write(&full_review, b"rekaman review").unwrap();
        std::fs::write(&full_partial, b"parsial berisi").unwrap();
        std::fs::write(&empty_other, b"").unwrap();

        let removed = remove_empty_review_files(&dir);
        assert_eq!(removed, vec![empty_partial.clone(), empty_review.clone()]);
        assert!(full_review.exists(), "review berisi wajib dipertahankan");
        assert!(full_partial.exists(), "parsial berisi wajib dipertahankan");
        assert!(empty_other.exists(), "berkas non-video tidak disentuh");
        assert!(remove_empty_review_files(&dir.join("tidak-ada")).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hresult_formatting_and_validation_error_display() {
        assert_eq!(format_hresult(0x8000_4005u32 as i32), "0x80004005");
        let error = Mp4ValidationError::with_hresult(
            "validasi MP4",
            "frame pertama gagal decode",
            0xC00D_36B3u32 as i32,
        );
        assert!(error.to_string().contains("0xC00D36B3"));
    }

    #[test]
    fn hresult_tercetak_tepat_sekali_per_pesan() {
        // S140: detail windows::core::Error sudah memuat
        // "(0x...)"; pesan akhir wajib tepat satu kemunculan 0x,
        // menolak >= 2 (dulu mf_error/validation_error mencetak
        // 2-3x, termasuk jalur --encode-test).
        let detail = "The parameter is incorrect. (0x80070057) (HRESULT 0x80070057)";
        let message =
            format_stage_hresult_error("SetInputMediaType", detail, 0x8007_0057u32 as i32);
        assert_eq!(message.matches("0x").count(), 1, "{message}");
        assert!(message.contains("0x80070057"), "{message}");
        assert!(message.contains("parameter is incorrect"), "{message}");

        let validation =
            Mp4ValidationError::with_hresult("validasi MP4", detail, 0x8007_0057u32 as i32);
        let shown = validation.to_string();
        assert_eq!(shown.matches("0x").count(), 1, "{shown}");

        // Detail kosong / hanya token: tetap satu HRESULT.
        let bare = format_stage_hresult_error("MFStartup", "(0x80004005)", 0x8000_4005u32 as i32);
        assert_eq!(bare.matches("0x").count(), 1, "{bare}");

        // A bare "HRESULT:" label in the detail must not survive
        // next to the formatted one.
        let labelled = format_stage_hresult_error(
            "WriteSample",
            "rejected HRESULT: 0x80070057",
            0x8007_0057u32 as i32,
        );
        assert_eq!(labelled.matches("HRESULT").count(), 1, "{labelled}");
        assert_eq!(labelled.matches("0x").count(), 1, "{labelled}");
    }

    #[test]
    fn sample_pool_slots_cycle_and_lengths_never_truncate() {
        let slots: Vec<usize> = (0..20).map(sample_pool_slot).collect();
        assert_eq!(slots[..8], [0, 1, 2, 3, 4, 5, 6, 7]);
        assert_eq!(slots[8], 0);
        assert_eq!(sample_pool_slot(u64::MAX), 7);
        assert_eq!(sample_len_u32(0), Some(0));
        assert_eq!(sample_len_u32(u32::MAX as usize), Some(u32::MAX));
        #[cfg(target_pointer_width = "64")]
        assert_eq!(sample_len_u32(u32::MAX as usize + 1), None);
    }
    #[test]
    fn scale_sharp_area_average_tidak_membuang_piksel() {
        // 4x1 hitam-putih bergantian -> 2x1 harus abu-abu 128
        // (area average), bukan hitam/putih nearest.
        let mut source = Vec::new();
        for value in [0u8, 255, 0, 255] {
            source.extend_from_slice(&[value, value, value, 255]);
        }
        let mut out = Vec::new();
        assert!(scale_bgra_sharp_into(&source, 16, 4, 1, 2, 1, &mut out));
        assert_eq!(out[0], 128);
        assert_eq!(out[4], 128);
        // Identitas menyalin persis.
        assert!(scale_bgra_sharp_into(&source, 16, 4, 1, 4, 1, &mut out));
        assert_eq!(out, source);
        // Buffer tidak valid gagal, bukan panic.
        assert!(!scale_bgra_sharp_into(&source, 4, 4, 1, 2, 1, &mut out));
    }
}

#[cfg(test)]
mod rc12_partial_sweep_tests {
    use super::*;

    #[test]
    fn parsial_basi_dihapus_mp4_biasa_tidak() {
        let dir = std::env::temp_dir().join("lc-rc12-partial-sweep");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let partial = dir.join("rekaman.partial.mp4");
        let final_mp4 = dir.join("rekaman.mp4");
        std::fs::write(&partial, b"isi parsial").unwrap();
        std::fs::write(&final_mp4, b"isi final").unwrap();

        // max_age nol: setiap berkas dianggap basi.
        let removed = remove_stale_review_partials(&dir, std::time::Duration::ZERO);
        assert_eq!(removed, vec![partial.clone()]);
        assert!(!partial.exists());
        assert!(final_mp4.exists(), "mp4 final tidak boleh disentuh");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parsial_baru_dipertahankan() {
        let dir = std::env::temp_dir().join("lc-rc12-partial-fresh");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let partial = dir.join("aktif.partial.mp4");
        std::fs::write(&partial, b"masih merekam").unwrap();

        let removed = remove_stale_review_partials(&dir, std::time::Duration::from_secs(3600));
        assert!(removed.is_empty());
        assert!(partial.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod rc12_orphan_sweep_tests {
    use super::*;

    fn touch(dir: &Path, name: &str, age_secs: u64) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").unwrap();
        let stamp = std::time::SystemTime::now() - std::time::Duration::from_secs(age_secs);
        let _ = std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(stamp));
        path
    }

    #[test]
    fn hanya_artefak_lama_yang_dihapus() {
        let dir = std::env::temp_dir().join(format!(
            "lc-orphan-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let old_gif = touch(&dir, "a.partial.gif", 10 * 24 * 3600);
        let old_backup = touch(&dir, "b.luke-backup", 10 * 24 * 3600);
        let young_gif = touch(&dir, "c.partial.gif", 60);
        let keep_mp4 = touch(&dir, "d.mp4", 10 * 24 * 3600);

        let removed = remove_stale_orphans(&dir, std::time::Duration::from_secs(24 * 3600));
        assert!(removed.contains(&old_gif), "gif lama harus dihapus");
        assert!(removed.contains(&old_backup), "backup lama harus dihapus");
        assert!(!old_gif.exists() && !old_backup.exists());
        assert!(young_gif.exists(), "artefak baru tidak boleh dihapus");
        assert!(keep_mp4.exists(), "video pengguna tidak boleh dihapus");
        assert_eq!(removed.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn direktori_tidak_ada_tidak_panic() {
        let missing = Path::new("Z:/tidak-ada/lc-orphan");
        assert!(remove_stale_orphans(missing, std::time::Duration::ZERO).is_empty());
    }
}
