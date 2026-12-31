//! Model non-destruktif editor video.
//!
//! Modul ini murni logika: tidak membaca file, tidak memutar media, dan tidak
//! menjalankan proses eksternal. UI/Media Foundation/FFmpeg memakai model ini
//! sebagai sumber kebenaran untuk trim, potongan tengah, crop, volume,
//! kecepatan, posisi playhead, dan zoom timeline.

pub mod gif;
#[cfg(windows)]
pub mod windows_audio_preview;
#[cfg(windows)]
pub mod windows_export;
#[cfg(windows)]
pub mod windows_reader;
#[cfg(windows)]
pub mod windows_ui;

use crate::geometry::Rect;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::Duration;

/// Rentang waktu setengah-terbuka `[start, end)` pada timeline sumber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Duration,
    pub end: Duration,
}

impl TimeRange {
    pub fn new(start: Duration, end: Duration) -> Result<Self, VideoEditError> {
        if end <= start {
            return Err(VideoEditError::EmptyRange { start, end });
        }
        Ok(Self { start, end })
    }

    pub fn duration(self) -> Duration {
        self.end.saturating_sub(self.start)
    }

    pub fn contains(self, time: Duration) -> bool {
        time >= self.start && time < self.end
    }

    pub fn intersection(self, other: Self) -> Option<Self> {
        let start = self.start.max(other.start);
        let end = self.end.min(other.end);
        (end > start).then_some(Self { start, end })
    }
}

/// Kecepatan putar yang didukung editor. Enum tertutup mencegah nilai liar
/// masuk ke filter FFmpeg/Media Foundation.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackSpeed {
    Half,
    #[default]
    Normal,
    OneAndHalf,
    Double,
}

impl PlaybackSpeed {
    pub const ALL: [Self; 4] = [Self::Half, Self::Normal, Self::OneAndHalf, Self::Double];

    pub fn factor(self) -> f64 {
        match self {
            Self::Half => 0.5,
            Self::Normal => 1.0,
            Self::OneAndHalf => 1.5,
            Self::Double => 2.0,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Half => "0.5x",
            Self::Normal => "1x",
            Self::OneAndHalf => "1.5x",
            Self::Double => "2x",
        }
    }
}

/// Dokumen edit video non-destruktif.
///
/// `trim_start..trim_end` adalah batas luar. `removed_ranges` adalah segmen
/// tengah yang dibuang. Segmen yang dipertahankan selalu dihitung dari kedua
/// data itu, sehingga UI dan encoder tidak dapat berbeda pendapat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VideoEdit {
    pub source_duration: Duration,
    pub source_width: u32,
    pub source_height: u32,
    pub trim_start: Duration,
    pub trim_end: Duration,
    pub removed_ranges: Vec<TimeRange>,
    pub crop: Option<Rect>,
    /// Gain linear 0.0..=2.0. Nilai 1.0 berarti volume asli.
    pub volume: f32,
    pub muted: bool,
    pub speed: PlaybackSpeed,
}

impl VideoEdit {
    pub fn new(
        source_duration: Duration,
        source_width: u32,
        source_height: u32,
    ) -> Result<Self, VideoEditError> {
        let edit = Self {
            source_duration,
            source_width,
            source_height,
            trim_start: Duration::ZERO,
            trim_end: source_duration,
            removed_ranges: Vec::new(),
            crop: None,
            volume: 1.0,
            muted: false,
            speed: PlaybackSpeed::Normal,
        };
        edit.validate()?;
        Ok(edit)
    }

    pub fn validate(&self) -> Result<(), VideoEditError> {
        if self.source_duration.is_zero() {
            return Err(VideoEditError::ZeroSourceDuration);
        }
        if self.source_width == 0 || self.source_height == 0 {
            return Err(VideoEditError::ZeroSourceDimensions {
                width: self.source_width,
                height: self.source_height,
            });
        }
        if self.trim_start >= self.trim_end || self.trim_end > self.source_duration {
            return Err(VideoEditError::InvalidTrim {
                start: self.trim_start,
                end: self.trim_end,
                source_duration: self.source_duration,
            });
        }
        for range in &self.removed_ranges {
            if range.end <= range.start || range.end > self.source_duration {
                return Err(VideoEditError::InvalidRemovedRange {
                    range: *range,
                    source_duration: self.source_duration,
                });
            }
        }
        if self.kept_segments().is_empty() {
            return Err(VideoEditError::NothingKept);
        }
        if let Some(crop) = self.crop {
            self.validate_crop(crop)?;
        }
        if !self.volume.is_finite() || !(0.0..=2.0).contains(&self.volume) {
            return Err(VideoEditError::InvalidVolume(self.volume));
        }
        Ok(())
    }

    fn validate_crop(&self, crop: Rect) -> Result<(), VideoEditError> {
        let inside = crop.x >= 0
            && crop.y >= 0
            && crop.width >= 2
            && crop.height >= 2
            && crop.right() <= self.source_width as i32
            && crop.bottom() <= self.source_height as i32;
        if inside {
            Ok(())
        } else {
            Err(VideoEditError::InvalidCrop {
                crop,
                source_width: self.source_width,
                source_height: self.source_height,
            })
        }
    }

    pub fn set_trim(&mut self, start: Duration, end: Duration) -> Result<(), VideoEditError> {
        let old = (self.trim_start, self.trim_end);
        self.trim_start = start;
        self.trim_end = end;
        if let Err(error) = self.validate() {
            (self.trim_start, self.trim_end) = old;
            return Err(error);
        }
        Ok(())
    }

    /// Menandai segmen tengah untuk dibuang. Rentang yang tumpang tindih
    /// digabung dan rentang di luar trim dipotong, bukan membuat state rusak.
    pub fn add_cut(&mut self, range: TimeRange) -> Result<(), VideoEditError> {
        if range.end <= range.start {
            return Err(VideoEditError::EmptyRange {
                start: range.start,
                end: range.end,
            });
        }
        if range.end > self.source_duration {
            return Err(VideoEditError::InvalidRemovedRange {
                range,
                source_duration: self.source_duration,
            });
        }
        // A cut that does not intersect the trim changes nothing;
        // accepting it would create a phantom undo step.
        if range.intersection(self.trim_range()).is_none() {
            return Err(VideoEditError::CutOutsideTrim { range });
        }
        // A cut already fully covered by existing removed ranges
        // is a duplicate: reject it instead of reporting success
        // for a no-op (same phantom-undo problem).
        let covered = normalize_ranges(self.removed_ranges.clone())
            .iter()
            .any(|existing| existing.start <= range.start && range.end <= existing.end);
        if covered {
            return Err(VideoEditError::DuplicateCut { range });
        }
        let old = self.removed_ranges.clone();
        self.removed_ranges.push(range);
        self.removed_ranges = normalize_ranges(self.removed_ranges.clone());
        if let Err(error) = self.validate() {
            self.removed_ranges = old;
            return Err(error);
        }
        Ok(())
    }

    pub fn clear_cuts(&mut self) {
        self.removed_ranges.clear();
    }

    pub fn set_crop(&mut self, crop: Option<Rect>) -> Result<(), VideoEditError> {
        if let Some(crop) = crop {
            self.validate_crop(crop)?;
        }
        self.crop = crop;
        Ok(())
    }

    /// Crop yang aman untuk encoder H.264: dimensi selalu genap.
    pub fn encoder_crop(&self) -> Option<Rect> {
        self.crop.map(Rect::even_dimensions)
    }

    pub fn set_volume(&mut self, volume: f32) -> Result<(), VideoEditError> {
        if !volume.is_finite() || !(0.0..=2.0).contains(&volume) {
            return Err(VideoEditError::InvalidVolume(volume));
        }
        self.volume = volume;
        Ok(())
    }

    pub fn effective_volume(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    pub fn trim_range(&self) -> TimeRange {
        TimeRange {
            start: self.trim_start,
            end: self.trim_end,
        }
    }

    /// Segmen sumber yang benar-benar masuk output, terurut dan tanpa celah
    /// nol. Inilah daftar yang harus dipakai encoder.
    pub fn kept_segments(&self) -> Vec<TimeRange> {
        let trim = self.trim_range();
        let removed = normalize_ranges(
            self.removed_ranges
                .iter()
                .filter_map(|range| range.intersection(trim))
                .collect(),
        );

        let mut kept = Vec::new();
        let mut cursor = trim.start;
        for range in removed {
            if range.start > cursor {
                kept.push(TimeRange {
                    start: cursor,
                    end: range.start,
                });
            }
            cursor = cursor.max(range.end);
        }
        if cursor < trim.end {
            kept.push(TimeRange {
                start: cursor,
                end: trim.end,
            });
        }
        kept
    }

    /// Kalau `time` jatuh di bagian yang dibuang, kembalikan awal segmen
    /// yang dipertahankan sesudahnya. Selain itu kembalikan `time` apa adanya,
    /// dan `trim_end` bila sudah melewati semua segmen.
    ///
    /// Satu sumber kebenaran: memakai `kept_segments()` yang sama dengan
    /// encoder, bukan `removed_ranges` mentah yang bisa tumpang tindih.
    pub fn snap_to_kept(&self, time: Duration) -> Duration {
        for segment in self.kept_segments() {
            if time < segment.start {
                return segment.start;
            }
            if time < segment.end {
                return time;
            }
        }
        self.trim_end
    }

    /// Backward variant of `snap_to_kept` for J / seek-back: a
    /// time inside a removed range (or past the trim) lands at
    /// the end of the previous kept segment instead of jumping
    /// forward over the gap. The 1 ms step back keeps the
    /// playhead inside that segment, not on the removed frame.
    pub fn snap_to_kept_backward(&self, time: Duration) -> Duration {
        let mut previous_end: Option<Duration> = None;
        for segment in self.kept_segments() {
            if segment.contains(time) {
                return time;
            }
            if time < segment.start {
                break;
            }
            previous_end = Some(segment.end);
        }
        match previous_end {
            Some(end) => end
                .saturating_sub(Duration::from_millis(1))
                .max(self.trim_start),
            None => self.trim_start,
        }
    }

    /// Nearest kept time for click-seek: inside a removed range
    /// the closer kept boundary wins, so clicking a hole near
    /// its start does not jump to its far end.
    pub fn nearest_kept_time(&self, time: Duration) -> Duration {
        let clamped = time.clamp(self.trim_start, self.trim_end);
        if self.source_to_output(clamped).is_some() || clamped >= self.trim_end {
            return clamped.min(self.trim_end);
        }
        let forward = self.snap_to_kept(clamped);
        let backward = self.snap_to_kept_backward(clamped);
        if forward >= self.trim_end
            || clamped.saturating_sub(backward) <= forward.saturating_sub(clamped)
        {
            backward
        } else {
            forward
        }
    }

    /// Output position for display: like `source_to_output`,
    /// but a playhead inside a removed range shows the output
    /// position of the nearest kept boundary instead of the
    /// total output duration.
    pub fn source_to_output_nearest(&self, source_time: Duration) -> Duration {
        if let Some(output) = self.source_to_output(source_time) {
            return output;
        }
        let mut kept_before = Duration::ZERO;
        for segment in self.kept_segments() {
            if source_time < segment.start {
                return divide_duration(kept_before, self.speed.factor());
            }
            kept_before += segment.duration();
        }
        self.output_duration()
    }

    /// Durasi materi sumber yang dipertahankan, sebelum perubahan kecepatan.
    pub fn kept_source_duration(&self) -> Duration {
        self.kept_segments()
            .iter()
            .map(|segment| segment.duration())
            .sum()
    }

    /// Durasi file output setelah kecepatan diterapkan.
    pub fn output_duration(&self) -> Duration {
        divide_duration(self.kept_source_duration(), self.speed.factor())
    }

    pub fn is_lossless_trim_possible(&self) -> bool {
        self.removed_ranges.is_empty()
            && self.crop.is_none()
            && self.speed == PlaybackSpeed::Normal
            && !self.muted
            && (self.volume - 1.0).abs() < f32::EPSILON
    }

    /// Memetakan posisi pada output ke posisi sumber. Berguna saat preview
    /// melompati segmen yang dibuang.
    pub fn output_to_source(&self, output_time: Duration) -> Option<Duration> {
        let mut source_elapsed = multiply_duration(output_time, self.speed.factor());
        for segment in self.kept_segments() {
            if source_elapsed < segment.duration() {
                return Some(segment.start + source_elapsed);
            }
            source_elapsed -= segment.duration();
        }
        None
    }

    /// Memetakan posisi sumber ke output. `None` bila posisi itu dibuang.
    pub fn source_to_output(&self, source_time: Duration) -> Option<Duration> {
        let mut kept_before = Duration::ZERO;
        for segment in self.kept_segments() {
            if segment.contains(source_time) {
                let elapsed = kept_before + (source_time - segment.start);
                return Some(divide_duration(elapsed, self.speed.factor()));
            }
            if source_time >= segment.end {
                kept_before += segment.duration();
            }
        }
        None
    }
}

fn normalize_ranges(mut ranges: Vec<TimeRange>) -> Vec<TimeRange> {
    ranges.retain(|range| range.end > range.start);
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<TimeRange> = Vec::new();
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn multiply_duration(duration: Duration, factor: f64) -> Duration {
    Duration::from_secs_f64(duration.as_secs_f64() * factor)
}

fn divide_duration(duration: Duration, factor: f64) -> Duration {
    Duration::from_secs_f64(duration.as_secs_f64() / factor)
}

/// State playhead dan zoom timeline, terpisah dari dokumen edit.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimelineState {
    pub duration: Duration,
    pub playhead: Duration,
    /// Piksel per detik. Dibatasi agar zoom tidak membuat koordinat meledak.
    pub pixels_per_second: f64,
    pub viewport_start: Duration,
    pub fps: f64,
}

impl TimelineState {
    pub const MIN_PIXELS_PER_SECOND: f64 = 0.05;
    pub const MAX_PIXELS_PER_SECOND: f64 = 2_000.0;

    pub fn new(duration: Duration, fps: f64) -> Result<Self, VideoEditError> {
        if duration.is_zero() {
            return Err(VideoEditError::ZeroSourceDuration);
        }
        if !fps.is_finite() || fps <= 0.0 || fps > 1_000.0 {
            return Err(VideoEditError::InvalidFps(fps));
        }
        Ok(Self {
            duration,
            playhead: Duration::ZERO,
            pixels_per_second: 50.0,
            viewport_start: Duration::ZERO,
            fps,
        })
    }

    pub fn scrub_to(&mut self, time: Duration) -> Duration {
        self.playhead = time.min(self.duration);
        self.playhead
    }

    pub fn scrub_by(&mut self, delta: Duration, forward: bool) -> Duration {
        let target = if forward {
            self.playhead.saturating_add(delta)
        } else {
            self.playhead.saturating_sub(delta)
        };
        self.scrub_to(target)
    }

    /// Melangkah sejumlah frame. Nilai negatif mundur, positif maju.
    pub fn step_frames(&mut self, frames: i32) -> Duration {
        let delta_seconds = frames as f64 / self.fps;
        let target =
            (self.playhead.as_secs_f64() + delta_seconds).clamp(0.0, self.duration.as_secs_f64());
        self.playhead = Duration::from_secs_f64(target);
        self.playhead
    }

    pub fn set_zoom(&mut self, pixels_per_second: f64) -> f64 {
        if pixels_per_second.is_finite() {
            self.pixels_per_second =
                pixels_per_second.clamp(Self::MIN_PIXELS_PER_SECOND, Self::MAX_PIXELS_PER_SECOND);
        }
        self.pixels_per_second
    }

    pub fn zoom_by(&mut self, factor: f64) -> f64 {
        if factor.is_finite() && factor > 0.0 {
            self.set_zoom(self.pixels_per_second * factor)
        } else {
            self.pixels_per_second
        }
    }

    pub fn time_to_x(&self, time: Duration) -> f64 {
        (time.as_secs_f64() - self.viewport_start.as_secs_f64()) * self.pixels_per_second
    }

    pub fn x_to_time(&self, x: f64) -> Duration {
        if !x.is_finite() {
            return self.playhead;
        }
        let seconds = self.viewport_start.as_secs_f64() + x / self.pixels_per_second;
        Duration::from_secs_f64(seconds.clamp(0.0, self.duration.as_secs_f64()))
    }

    /// Menggeser viewport seperlunya agar playhead terlihat.
    pub fn ensure_playhead_visible(&mut self, viewport_width_px: f64) {
        if !viewport_width_px.is_finite() || viewport_width_px <= 0.0 {
            return;
        }
        let visible_seconds = viewport_width_px / self.pixels_per_second;
        let start = self.viewport_start.as_secs_f64();
        let playhead = self.playhead.as_secs_f64();
        let new_start = if playhead < start {
            playhead
        } else if playhead > start + visible_seconds {
            (playhead - visible_seconds).max(0.0)
        } else {
            start
        };
        self.viewport_start = Duration::from_secs_f64(new_start.min(self.duration.as_secs_f64()));
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum VideoEditError {
    ZeroSourceDuration,
    ZeroSourceDimensions {
        width: u32,
        height: u32,
    },
    EmptyRange {
        start: Duration,
        end: Duration,
    },
    InvalidTrim {
        start: Duration,
        end: Duration,
        source_duration: Duration,
    },
    InvalidRemovedRange {
        range: TimeRange,
        source_duration: Duration,
    },
    NothingKept,
    CutOutsideTrim {
        range: TimeRange,
    },
    DuplicateCut {
        range: TimeRange,
    },
    InvalidCrop {
        crop: Rect,
        source_width: u32,
        source_height: u32,
    },
    InvalidVolume(f32),
    InvalidFps(f64),
}

impl fmt::Display for VideoEditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSourceDuration => write!(f, "Durasi video sumber nol."),
            Self::ZeroSourceDimensions { width, height } => {
                write!(f, "Dimensi video sumber tidak valid: {width}x{height}.")
            }
            Self::EmptyRange { start, end } => {
                write!(f, "Rentang waktu kosong: {start:?} sampai {end:?}.")
            }
            Self::InvalidTrim {
                start,
                end,
                source_duration,
            } => write!(
                f,
                "Trim {start:?} sampai {end:?} di luar durasi sumber {source_duration:?}."
            ),
            Self::InvalidRemovedRange {
                range,
                source_duration,
            } => write!(
                f,
                "Potongan {:?} sampai {:?} di luar durasi sumber {source_duration:?}.",
                range.start, range.end
            ),
            Self::NothingKept => write!(f, "Semua bagian video dibuang; tidak ada output."),
            Self::CutOutsideTrim { range } => write!(
                f,
                "Potongan {:?} sampai {:?} di luar trim; tidak ada yang berubah.",
                range.start, range.end
            ),
            Self::DuplicateCut { range } => write!(
                f,
                "Potongan {:?} sampai {:?} sudah dibuang sebelumnya.",
                range.start, range.end
            ),
            Self::InvalidCrop {
                crop,
                source_width,
                source_height,
            } => write!(
                f,
                "Crop {:?} di luar frame sumber {source_width}x{source_height}.",
                crop
            ),
            Self::InvalidVolume(volume) => {
                write!(f, "Volume harus antara 0.0 dan 2.0, diterima {volume}.")
            }
            Self::InvalidFps(fps) => write!(f, "FPS timeline tidak valid: {fps}."),
        }
    }
}

impl VideoEditError {
    /// RC10: pesan dwibahasa untuk jalur tampil UI.
    pub fn display_lang(&self, language: &str) -> String {
        let en = language == "en";
        match self {
            Self::ZeroSourceDuration => if en {
                "Source video duration is zero."
            } else {
                "Durasi video sumber nol."
            }
            .to_string(),
            Self::ZeroSourceDimensions { width, height } => {
                if en {
                    format!("Invalid source video dimensions: {width}x{height}.")
                } else {
                    format!("Dimensi video sumber tidak valid: {width}x{height}.")
                }
            }
            Self::EmptyRange { start, end } => {
                if en {
                    format!("Empty time range: {start:?} to {end:?}.")
                } else {
                    format!("Rentang waktu kosong: {start:?} sampai {end:?}.")
                }
            }
            Self::InvalidTrim {
                start,
                end,
                source_duration,
            } => {
                if en {
                    format!(
                        "Trim {start:?} to {end:?} is outside the source duration {source_duration:?}."
                    )
                } else {
                    format!(
                        "Trim {start:?} sampai {end:?} di luar durasi sumber {source_duration:?}."
                    )
                }
            }
            Self::InvalidRemovedRange {
                range,
                source_duration,
            } => {
                if en {
                    format!(
                        "Cut {:?} to {:?} is outside the source duration {source_duration:?}.",
                        range.start, range.end
                    )
                } else {
                    format!(
                        "Potongan {:?} sampai {:?} di luar durasi sumber {source_duration:?}.",
                        range.start, range.end
                    )
                }
            }
            Self::NothingKept => if en {
                "All video parts were removed; no output."
            } else {
                "Semua bagian video dibuang; tidak ada output."
            }
            .to_string(),
            Self::CutOutsideTrim { range } => {
                if en {
                    format!(
                        "Cut {:?} to {:?} is outside the trim; nothing changed.",
                        range.start, range.end
                    )
                } else {
                    format!(
                        "Potongan {:?} sampai {:?} di luar trim; tidak ada yang berubah.",
                        range.start, range.end
                    )
                }
            }
            Self::DuplicateCut { range } => {
                if en {
                    format!(
                        "Cut {:?} to {:?} was already removed.",
                        range.start, range.end
                    )
                } else {
                    format!(
                        "Potongan {:?} sampai {:?} sudah dibuang sebelumnya.",
                        range.start, range.end
                    )
                }
            }
            Self::InvalidCrop {
                crop,
                source_width,
                source_height,
            } => {
                if en {
                    format!(
                        "Crop {crop:?} is outside the source frame {source_width}x{source_height}."
                    )
                } else {
                    format!("Crop {crop:?} di luar frame sumber {source_width}x{source_height}.")
                }
            }
            Self::InvalidVolume(volume) => {
                if en {
                    format!("Volume must be between 0.0 and 2.0, got {volume}.")
                } else {
                    format!("Volume harus antara 0.0 dan 2.0, diterima {volume}.")
                }
            }
            Self::InvalidFps(fps) => {
                if en {
                    format!("Invalid timeline FPS: {fps}.")
                } else {
                    format!("FPS timeline tidak valid: {fps}.")
                }
            }
        }
    }
}

impl std::error::Error for VideoEditError {}

/// Format frame mentah yang dapat diminta dari Source Reader
/// bila konversi RGB32 ditolak decoder (0xC00D36B4, RC8 1.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawFrameFormat {
    Rgb32,
    Nv12,
    Yuy2,
}

/// Konversi NV12/YUY2 ke RGBA memakai BT.709 limited-range.
///
/// `B06-N3`: dulu preview memilih BT.601 bila tinggi < 720, sedangkan
/// encoder selalu menulis BT.709. Berkas dan preview karena itu berbeda
/// warna untuk rekaman jendela kecil. Sekarang preview memakai matriks
/// yang sama dengan encoder. Tinggi piksel bukan bukti ruang warna;
/// sumber yang benar-benar BT.601 butuh metadata, bukan tebakan.
fn yuv_to_rgba(y: f32, u: f32, v: f32) -> [u8; 4] {
    // Limited range; koefisien BT.709.
    let y = (y - 16.0) * 1.164;
    let u = u - 128.0;
    let v = v - 128.0;
    let (r, g, b) = (y + 1.793 * v, y - 0.533 * v - 0.213 * u, y + 2.115 * u);
    [
        r.clamp(0.0, 255.0).round() as u8,
        g.clamp(0.0, 255.0).round() as u8,
        b.clamp(0.0, 255.0).round() as u8,
        255,
    ]
}

/// Konversi frame NV12 (Y plane + UV interleaved setengah
/// resolusi) menjadi RGBA rapat top-down. `stride` adalah pitch
/// baris Y dalam byte (>= width); UV plane mulai sesudah
/// `stride * height` byte. Mengembalikan None bila buffer kurang.
pub fn nv12_to_rgba(bytes: &[u8], width: u32, height: u32, stride: usize) -> Option<Vec<u8>> {
    // Odd dimensions are valid video (e.g. 853x480 crops): the
    // chroma plane holds ceil(w/2) pairs and ceil(h/2) rows, and
    // the last column/row reuses the final chroma sample. Every
    // index below is bounds-checked, so odd sizes convert
    // instead of being rejected or panicking.
    let width = width as usize;
    let height = height as usize;
    if width == 0 || height == 0 || stride < width {
        return None;
    }
    let uv_offset = stride.checked_mul(height)?;
    let uv_rows = height.div_ceil(2);
    // Tight odd-width buffers (normalize_nv12 output) store
    // chroma rows one byte wider than the luma rows.
    let chroma_width = width.div_ceil(2) * 2;
    let uv_stride = if stride == width && width % 2 == 1 {
        chroma_width
    } else {
        stride
    };
    if bytes.len() < uv_offset + uv_stride * (uv_rows - 1) + chroma_width.min(uv_stride) {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        for column in 0..width {
            let y = bytes[row * stride + column] as f32;
            let uv_index = uv_offset + (row / 2) * uv_stride + (column / 2) * 2;
            let u = *bytes.get(uv_index)? as f32;
            let v = *bytes.get(uv_index + 1)? as f32;
            rgba.extend_from_slice(&yuv_to_rgba(y, u, v));
        }
    }
    Some(rgba)
}

/// Konversi frame YUY2 (packed Y0 U Y1 V) menjadi RGBA rapat
/// top-down. `stride` pitch baris dalam byte (>= width * 2).
pub fn yuy2_to_rgba(bytes: &[u8], width: u32, height: u32, stride: usize) -> Option<Vec<u8>> {
    let width = width as usize;
    let height = height as usize;
    // Packed pairs cover ceil(w/2)*4 bytes; an odd last column
    // shares the final pair.
    if width == 0 || height == 0 || stride < width.div_ceil(2) * 4 {
        return None;
    }
    if bytes.len() < stride * height {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for row in 0..height {
        for column in 0..width {
            let pair = row * stride + (column / 2) * 4;
            let y = *bytes.get(pair + (column % 2) * 2)? as f32;
            let u = *bytes.get(pair + 1)? as f32;
            let v = *bytes.get(pair + 3)? as f32;
            rgba.extend_from_slice(&yuv_to_rgba(y, u, v));
        }
    }
    Some(rgba)
}

/// Format waktu editor `mm:ss` (atau `h:mm:ss` di atas 1 jam).
pub fn format_mm_ss(duration: Duration) -> String {
    // Round to the nearest second so 19.9 s reads 00:20, the
    // same value the one-decimal metadata summary shows,
    // instead of truncating to 00:19.
    let total = (duration.as_secs_f64()).round() as u64;
    let (hours, minutes, seconds) = (total / 3600, (total % 3600) / 60, total % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes:02}:{seconds:02}")
    }
}

/// Normalisasi frame NV12 ber-stride (termasuk stride NEGATIF
/// bottom-up, audit S038) menjadi NV12 rapat top-down.
///
/// `stride` adalah `MF_MT_DEFAULT_STRIDE` bertanda: positif =
/// top-down dengan padding per baris, negatif = baris pertama di
/// memori adalah baris BAWAH gambar. Bidang UV mengikuti sesudah
/// `|stride| * height` byte dengan orientasi yang sama.
/// Mengembalikan `None` bila buffer kurang — tidak pernah panic.
pub fn normalize_nv12(bytes: &[u8], width: u32, height: u32, stride: i32) -> Option<Vec<u8>> {
    let width = width as usize;
    let height = height as usize;
    let pitch = stride.unsigned_abs() as usize;
    if width == 0 || height == 0 || pitch < width || stride == 0 {
        return None;
    }
    let uv_offset = pitch.checked_mul(height)?;
    let uv_rows = height.div_ceil(2);
    // Chroma row width in bytes: ceil(w/2) interleaved pairs.
    let chroma_width = width.div_ceil(2) * 2;
    if bytes.len() < uv_offset + pitch * uv_rows {
        return None;
    }
    let bottom_up = stride < 0;
    let mut out = vec![0u8; width * height + chroma_width * uv_rows];
    for row in 0..height {
        let source_row = if bottom_up { height - 1 - row } else { row };
        out[row * width..(row + 1) * width]
            .copy_from_slice(&bytes[source_row * pitch..source_row * pitch + width]);
    }
    let uv_out = width * height;
    let copy_width = chroma_width.min(pitch);
    for row in 0..uv_rows {
        let source_row = if bottom_up { uv_rows - 1 - row } else { row };
        let source = uv_offset + source_row * pitch;
        out[uv_out + row * chroma_width..uv_out + row * chroma_width + copy_width]
            .copy_from_slice(&bytes[source..source + copy_width]);
    }
    Some(out)
}

/// Crop NV12 rapat top-down ke rect genap. `None` bila rect di
/// luar frame atau buffer kurang.
pub fn crop_nv12(bytes: &[u8], width: u32, height: u32, crop: Rect) -> Option<Vec<u8>> {
    let crop = crop.even_dimensions();
    let chroma_width = (width as usize).div_ceil(2) * 2;
    let uv_rows = (height as usize).div_ceil(2);
    if crop.x < 0
        || crop.y < 0
        || crop.right() > width as i32
        || crop.bottom() > height as i32
        || bytes.len() < width as usize * height as usize + chroma_width * uv_rows
    {
        return None;
    }
    let (w, h) = (width as usize, height as usize);
    // x/y genap agar sampel chroma NV12 tetap sejajar.
    let (cx, cy) = (crop.x as usize & !1, crop.y as usize & !1);
    let (cw, ch) = (crop.width as usize, crop.height as usize);
    let mut out = vec![0u8; cw * ch * 3 / 2];
    for row in 0..ch {
        let source = (cy + row) * w + cx;
        out[row * cw..(row + 1) * cw].copy_from_slice(&bytes[source..source + cw]);
    }
    let uv_source = w * h;
    let uv_out = cw * ch;
    for row in 0..ch / 2 {
        let source = uv_source + (cy / 2 + row) * chroma_width + cx;
        out[uv_out + row * cw..uv_out + (row + 1) * cw]
            .copy_from_slice(&bytes[source..source + cw]);
    }
    Some(out)
}

/// RC10 akar bug diagonal 1366x768: pitch baris SEBENARNYA dari
/// panjang buffer sample. MF video processor meng-align pitch
/// (NV12 1366 -> 1376, RGB32 1366x4 -> 5472), tetapi
/// MF_MT_DEFAULT_STRIDE tidak selalu ada di media type hasil
/// SetCurrentMediaType; fallback lama mengasumsikan rapat
/// (= lebar) sehingga tiap baris bergeser = garis diagonal +
/// segmen gelap. Bila buffer lebih panjang dari rapat dan
/// habis dibagi jumlah baris, pitch hasil bagi itulah yang
/// benar. Stride terdeklarasi yang lebih besar tetap menang;
/// tanda negatif (bottom-up) dipertahankan.
pub fn effective_stride(
    declared: i32,
    buffer_len: usize,
    width: u32,
    height: u32,
    format: RawFrameFormat,
) -> i32 {
    let row_bytes = match format {
        RawFrameFormat::Rgb32 => width as usize * 4,
        RawFrameFormat::Nv12 => width as usize,
        RawFrameFormat::Yuy2 => width as usize * 2,
    };
    let rows = match format {
        RawFrameFormat::Nv12 => height as usize + (height as usize).div_ceil(2),
        _ => height as usize,
    };
    let declared_pitch = declared.unsigned_abs() as usize;
    let inferred = if rows > 0 && buffer_len.is_multiple_of(rows) {
        buffer_len / rows
    } else {
        0
    };
    let pitch = if inferred > row_bytes && inferred > declared_pitch {
        inferred
    } else if declared_pitch >= row_bytes && declared_pitch > 0 {
        declared_pitch
    } else {
        row_bytes
    };
    if declared < 0 {
        -(pitch as i32)
    } else {
        pitch as i32
    }
}

/// Durasi dari hns (100 ns) tanpa overflow: `hns * 100` mentah
/// overflow untuk hns raksasa dari file rusak (RC10 S135).
pub fn duration_from_hns(hns: i64) -> Duration {
    Duration::from_nanos((hns.max(0) as u64).saturating_mul(100))
}

/// Timestamp hns dari Duration tanpa overflow i64.
pub fn hns_from_duration(duration: Duration) -> i64 {
    (duration.as_nanos() / 100).min(i64::MAX as u128) as i64
}

/// Path sama secara kanonis + case-insensitive (Windows):
/// `C:\Video\A.mp4` vs `c:\video\a.MP4` adalah file yang
/// sama dan export tidak boleh menghapus sumbernya (RC10 H-4).
pub fn same_path(a: &std::path::Path, b: &std::path::Path) -> bool {
    let canon = |path: &std::path::Path| {
        std::fs::canonicalize(path)
            .unwrap_or_else(|_| path.to_path_buf())
            .to_string_lossy()
            .replace('/', "\\")
            .to_lowercase()
    };
    canon(a) == canon(b)
}

/// Segmen di antara titik split/trim yang memuat `playhead`,
/// untuk aksi Hapus Bagian. Batas segmen adalah trim_start,
/// titik split terurut di dalam trim, dan trim_end. `None` bila
/// playhead di luar trim atau segmennya adalah seluruh trim
/// (menghapusnya tidak menyisakan apa pun).
pub fn segment_at(
    edit: &VideoEdit,
    split_points: &[Duration],
    playhead: Duration,
) -> Option<TimeRange> {
    if playhead < edit.trim_start || playhead >= edit.trim_end {
        return None;
    }
    // A playhead inside an already-removed range has no
    // deletable segment; the highlight must not cover the hole.
    if edit
        .removed_ranges
        .iter()
        .any(|range| range.contains(playhead))
    {
        return None;
    }
    let mut bounds: Vec<Duration> = vec![edit.trim_start];
    // Removed-range edges are segment bounds too, so the
    // returned segment never spans across a hole.
    let mut splits: Vec<Duration> = split_points
        .iter()
        .copied()
        .chain(
            edit.removed_ranges
                .iter()
                .flat_map(|range| [range.start, range.end]),
        )
        .filter(|point| *point > edit.trim_start && *point < edit.trim_end)
        .collect();
    splits.sort_unstable();
    splits.dedup();
    bounds.extend(splits);
    bounds.push(edit.trim_end);
    for pair in bounds.windows(2) {
        if playhead >= pair[0] && playhead < pair[1] {
            if pair[0] == edit.trim_start && pair[1] == edit.trim_end {
                return None;
            }
            return TimeRange::new(pair[0], pair[1]).ok();
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    fn edit() -> VideoEdit {
        VideoEdit::new(secs(60), 1920, 1080).unwrap()
    }

    #[test]
    fn trim_and_middle_cuts_produce_kept_segments() {
        let mut edit = edit();
        edit.set_trim(secs(5), secs(55)).unwrap();
        edit.add_cut(TimeRange::new(secs(15), secs(20)).unwrap())
            .unwrap();
        edit.add_cut(TimeRange::new(secs(18), secs(25)).unwrap())
            .unwrap();
        edit.add_cut(TimeRange::new(secs(40), secs(42)).unwrap())
            .unwrap();

        assert_eq!(
            edit.kept_segments(),
            vec![
                TimeRange::new(secs(5), secs(15)).unwrap(),
                TimeRange::new(secs(25), secs(40)).unwrap(),
                TimeRange::new(secs(42), secs(55)).unwrap(),
            ]
        );
        assert_eq!(edit.kept_source_duration(), secs(38));
    }

    #[test]
    fn output_duration_applies_speed() {
        let mut edit = edit();
        edit.set_trim(secs(10), secs(50)).unwrap();
        edit.speed = PlaybackSpeed::Double;
        assert_eq!(edit.output_duration(), secs(20));
        edit.speed = PlaybackSpeed::Half;
        assert_eq!(edit.output_duration(), secs(80));
    }

    #[test]
    fn invalid_trim_and_cut_all_are_rejected_without_corrupting_state() {
        let mut edit = edit();
        assert!(edit.set_trim(secs(50), secs(10)).is_err());
        assert_eq!(
            edit.trim_range(),
            TimeRange::new(secs(0), secs(60)).unwrap()
        );
        assert!(
            edit.add_cut(TimeRange::new(secs(0), secs(60)).unwrap())
                .is_err()
        );
        assert!(edit.removed_ranges.is_empty());
    }

    #[test]
    fn crop_validation_and_even_encoder_crop() {
        let mut edit = edit();
        edit.set_crop(Some(Rect::new(10, 20, 1279, 721))).unwrap();
        assert_eq!(edit.encoder_crop(), Some(Rect::new(10, 20, 1278, 720)));
        assert!(edit.set_crop(Some(Rect::new(1900, 0, 100, 100))).is_err());
        assert!(edit.set_crop(Some(Rect::new(-1, 0, 100, 100))).is_err());
    }

    #[test]
    fn volume_mute_and_lossless_eligibility() {
        let mut edit = edit();
        assert!(edit.is_lossless_trim_possible());
        edit.set_volume(0.5).unwrap();
        assert_eq!(edit.effective_volume(), 0.5);
        assert!(!edit.is_lossless_trim_possible());
        edit.muted = true;
        assert_eq!(edit.effective_volume(), 0.0);
        assert!(edit.set_volume(f32::NAN).is_err());
        assert!(edit.set_volume(2.1).is_err());
    }

    #[test]
    fn source_output_mapping_skips_removed_segment() {
        let mut edit = edit();
        edit.add_cut(TimeRange::new(secs(20), secs(30)).unwrap())
            .unwrap();
        assert_eq!(edit.source_to_output(secs(10)), Some(secs(10)));
        assert_eq!(edit.source_to_output(secs(25)), None);
        assert_eq!(edit.source_to_output(secs(40)), Some(secs(30)));
        assert_eq!(edit.output_to_source(secs(25)), Some(secs(35)));
        assert_eq!(edit.output_to_source(secs(50)), None);
    }

    #[test]
    fn timeline_scrub_frame_step_and_zoom() {
        let mut timeline = TimelineState::new(secs(10), 30.0).unwrap();
        assert_eq!(timeline.scrub_to(secs(99)), secs(10));
        timeline.scrub_to(secs(5));
        let stepped = timeline.step_frames(15);
        assert!((stepped.as_secs_f64() - 5.5).abs() < 0.001);
        timeline.step_frames(-999);
        assert_eq!(timeline.playhead, Duration::ZERO);

        timeline.set_zoom(100.0);
        assert_eq!(timeline.time_to_x(secs(2)), 200.0);
        assert_eq!(timeline.x_to_time(250.0), Duration::from_millis(2_500));
        assert_eq!(timeline.zoom_by(0.0), 100.0);
        assert_eq!(
            timeline.set_zoom(1_000_000.0),
            TimelineState::MAX_PIXELS_PER_SECOND
        );
    }

    #[test]
    fn nv12_dan_yuy2_ke_rgba_warna_dasar() {
        // NV12 2x2 abu-abu netral Y=128,U=V=128 -> RGB ~130.
        let nv12 = [128u8, 128, 128, 128, 128, 128];
        let rgba = nv12_to_rgba(&nv12, 2, 2, 2).unwrap();
        assert_eq!(rgba.len(), 16);
        assert!(rgba.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        assert!((rgba[0] as i32 - 130).abs() <= 2, "{rgba:?}");
        // YUY2 merah BT.709: Y=63,U=102,V=240 -> R tinggi, G/B rendah.
        let yuy2 = [63u8, 102, 63, 240];
        let rgba = yuy2_to_rgba(&yuy2, 2, 1, 4).unwrap();
        assert!(rgba[0] > 200 && rgba[1] < 60 && rgba[2] < 60, "{rgba:?}");
        // Buffer kurang / stride salah -> None, bukan panic.
        assert!(nv12_to_rgba(&[0u8; 3], 2, 2, 2).is_none());
        assert!(yuy2_to_rgba(&[0u8; 3], 2, 1, 4).is_none());
        assert!(nv12_to_rgba(&nv12, 2, 2, 1).is_none());
    }
    #[test]
    fn nv12_stride_negatif_bottom_up_dinormalisasi() {
        // S038: 4x2, pitch 6 (padding 2), bottom-up: baris bawah
        // gambar tersimpan lebih dulu.
        // Y bawah = [5,6,7,8], Y atas = [1,2,3,4]; UV 1 baris.
        let mut bytes = vec![0u8; 6 * 2 + 6];
        bytes[0..4].copy_from_slice(&[5, 6, 7, 8]);
        bytes[6..10].copy_from_slice(&[1, 2, 3, 4]);
        bytes[12..16].copy_from_slice(&[9, 10, 11, 12]);
        let tight = normalize_nv12(&bytes, 4, 2, -6).unwrap();
        assert_eq!(&tight[..8], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(&tight[8..], &[9, 10, 11, 12]);
        // Stride positif dengan padding.
        let tight = normalize_nv12(&bytes, 4, 2, 6).unwrap();
        assert_eq!(&tight[..8], &[5, 6, 7, 8, 1, 2, 3, 4]);
        // Buffer kurang / stride nol -> None.
        assert!(normalize_nv12(&bytes[..5], 4, 2, -6).is_none());
        assert!(normalize_nv12(&bytes, 4, 2, 0).is_none());
    }

    #[test]
    fn crop_nv12_dan_format_waktu_dan_segmen_split() {
        let mut nv12 = vec![0u8; 8 * 4 * 3 / 2];
        for (index, byte) in nv12.iter_mut().enumerate() {
            *byte = index as u8;
        }
        let cropped = crop_nv12(&nv12, 8, 4, Rect::new(2, 0, 4, 2)).unwrap();
        assert_eq!(cropped.len(), 4 * 2 * 3 / 2);
        assert_eq!(&cropped[..4], &[2, 3, 4, 5]);
        assert_eq!(&cropped[4..8], &[10, 11, 12, 13]);
        assert!(crop_nv12(&nv12, 8, 4, Rect::new(6, 0, 4, 2)).is_none());

        assert_eq!(format_mm_ss(Duration::from_secs(0)), "00:00");
        assert_eq!(format_mm_ss(Duration::from_secs(83)), "01:23");
        assert_eq!(format_mm_ss(Duration::from_secs(3723)), "1:02:03");

        let mut edit = edit();
        edit.set_trim(secs(5), secs(55)).unwrap();
        let splits = [secs(20), secs(35)];
        assert_eq!(
            segment_at(&edit, &splits, secs(25)),
            TimeRange::new(secs(20), secs(35)).ok()
        );
        assert_eq!(
            segment_at(&edit, &splits, secs(10)),
            TimeRange::new(secs(5), secs(20)).ok()
        );
        // Tanpa split, segmen = seluruh trim -> tidak boleh hapus.
        assert_eq!(segment_at(&edit, &[], secs(10)), None);
        assert_eq!(segment_at(&edit, &splits, secs(56)), None);
    }
}

#[cfg(test)]
mod rc10_tests {
    use super::*;

    #[test]
    fn stride_efektif_1366_tidak_diagonal() {
        // NV12 1366x768 pitch MF 1376: buffer 1376*1152.
        let len = 1376 * 768 * 3 / 2;
        assert_eq!(
            effective_stride(1366, len, 1366, 768, RawFrameFormat::Nv12),
            1376
        );
        // RGB32 1366 pitch 5472.
        assert_eq!(
            effective_stride(1366 * 4, 5472 * 768, 1366, 768, RawFrameFormat::Rgb32),
            5472
        );
        // YUY2 1282 pitch 2576 (align 16 dari 2564).
        assert_eq!(
            effective_stride(1282 * 2, 2576 * 722, 1282, 722, RawFrameFormat::Yuy2),
            2576
        );
        // Buffer rapat tetap rapat; stride negatif dipertahankan.
        assert_eq!(
            effective_stride(640, 640 * 360 * 3 / 2, 640, 360, RawFrameFormat::Nv12),
            640
        );
        assert_eq!(
            effective_stride(-1366, len, 1366, 768, RawFrameFormat::Nv12),
            -1376
        );
        // 1002x502 NV12 pitch 1008.
        assert_eq!(
            effective_stride(1002, 1008 * 502 * 3 / 2, 1002, 502, RawFrameFormat::Nv12),
            1008
        );
    }

    #[test]
    fn normalize_nv12_lebar_non_kelipatan_16_lurus() {
        // Pola vertikal: kolom 0 putih, sisanya hitam, pitch 1376.
        let (width, height, pitch) = (1366usize, 768usize, 1376usize);
        let mut bytes = vec![16u8; pitch * height * 3 / 2];
        for row in 0..height {
            bytes[row * pitch] = 235;
            bytes[row * pitch + width - 1] = 235;
        }
        let tight = normalize_nv12(&bytes, width as u32, height as u32, pitch as i32).unwrap();
        for row in 0..height {
            assert_eq!(tight[row * width], 235, "baris {row} kolom 0 bergeser");
            assert_eq!(
                tight[row * width + width - 1],
                235,
                "baris {row} kolom akhir"
            );
            assert_eq!(tight[row * width + 500], 16);
        }
    }

    #[test]
    fn dimensi_ganjil_ditolak_tanpa_panic() {
        // Odd sizes are valid video and now convert; only a
        // too-small buffer is rejected, never a panic.
        assert!(normalize_nv12(&[128u8; 64], 3, 3, 4).is_some());
        assert!(normalize_nv12(&[128u8; 4096], 1365, 767, 1366).is_none());
        assert_eq!(nv12_to_rgba(&[128u8; 64], 3, 3, 4).unwrap().len(), 36);
        assert_eq!(yuy2_to_rgba(&[128u8; 64], 3, 2, 8).unwrap().len(), 24);
        assert!(nv12_to_rgba(&[0u8; 4], 3, 3, 4).is_none());
    }

    #[test]
    fn preview_dan_encoder_memakai_matriks_yang_sama() {
        // Y=235, U=V=128 (putih penuh terbatas) harus putih di semua tinggi.
        for height in [360u32, 480, 720, 768, 1080] {
            let width = 2usize;
            let mut frame = vec![235u8; width * height as usize];
            frame.extend(std::iter::repeat_n(128u8, width * height as usize / 2));
            let rgba = nv12_to_rgba(&frame, width as u32, height, width).unwrap();
            for pixel in rgba.as_chunks::<4>().0 {
                assert_eq!(
                    &pixel[..3],
                    &[255, 255, 255],
                    "tinggi {height} bukan putih netral"
                );
            }
        }
    }

    #[test]
    fn hns_overflow_aman() {
        assert_eq!(duration_from_hns(i64::MAX), Duration::from_nanos(u64::MAX));
        assert_eq!(duration_from_hns(-5), Duration::ZERO);
        assert_eq!(hns_from_duration(Duration::MAX), i64::MAX);
        assert_eq!(hns_from_duration(Duration::from_secs(1)), 10_000_000);
    }

    #[test]
    fn same_path_case_insensitive() {
        assert!(same_path(
            std::path::Path::new("C:\\Video\\A.mp4"),
            std::path::Path::new("c:\\video\\a.MP4")
        ));
        assert!(!same_path(
            std::path::Path::new("C:\\Video\\A.mp4"),
            std::path::Path::new("C:\\Video\\B.mp4")
        ));
    }

    #[test]
    fn crop_nv12_genap_xywh() {
        let (width, height) = (64u32, 64u32);
        let bytes = vec![128u8; (width * height * 3 / 2) as usize];
        // x/y ganjil digeser ke genap di bawahnya, w/h genap.
        let cropped = crop_nv12(&bytes, width, height, Rect::new(5, 7, 31, 21)).unwrap();
        assert_eq!(cropped.len(), 30 * 20 * 3 / 2);
    }
}

/// Unique token for partial/backup names: pid + process-wide
/// counter + wall-clock nanos. Two exports to the same output
/// (or a leftover file from a crashed run) never share a path,
/// so no export deletes or truncates another export's file.
fn unique_file_token() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_nanos())
        .unwrap_or(0);
    format!("{}-{counter}-{nanos:x}", std::process::id())
}

/// Partial export path. The extension follows the target and
/// the name still ends in `.partial.<ext>` so the stale-orphan
/// sweep keeps recognising it, but a unique token sits before
/// that suffix: concurrent exports to one output do not race
/// on a single deterministic partial file.
pub fn partial_path(output: &std::path::Path) -> PathBufAlias {
    let mut name = output
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let extension = output
        .extension()
        .map(|ext| ext.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| "mp4".to_string());
    name.push('.');
    name.push_str(&unique_file_token());
    name.push_str(".partial.");
    name.push_str(&extension);
    output.with_file_name(name)
}

/// Alias agar helper di atas terbaca ringkas.
pub type PathBufAlias = std::path::PathBuf;

/// Recover an orphaned backup from a crash inside a previous
/// replace: if the output itself is missing but a unique
/// `*.luke-backup` sibling for it exists, rename the newest
/// one back. Only our unique-token pattern is touched; a
/// user's own `<name>.luke-backup` file is never read or
/// deleted.
fn recover_orphan_backup(output: &std::path::Path) {
    if output.exists() {
        return;
    }
    let Some(parent) = output.parent() else {
        return;
    };
    let parent = if parent.as_os_str().is_empty() {
        std::path::Path::new(".")
    } else {
        parent
    };
    let prefix = format!(
        "{}.",
        output.file_name().unwrap_or_default().to_string_lossy()
    );
    let Ok(entries) = std::fs::read_dir(parent) else {
        return;
    };
    let mut newest: Option<(std::time::SystemTime, PathBufAlias)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&prefix) && name.ends_with(".luke-backup") {
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            if newest.as_ref().is_none_or(|(at, _)| modified > *at) {
                newest = Some((modified, entry.path()));
            }
        }
    }
    if let Some((_, backup)) = newest {
        let _ = std::fs::rename(&backup, output);
    }
}

/// Replace the old output only after the new result is ready.
/// On Windows this is a single `MoveFileExW` with
/// REPLACE_EXISTING + WRITE_THROUGH: there is no crash window
/// where the output is missing, and no backup file is created
/// or deleted. Elsewhere (unit tests) a unique-token backup
/// is used and restored if the second rename fails; a
/// pre-existing user file is never removed.
pub fn replace_output_atomic(
    partial: &std::path::Path,
    output: &std::path::Path,
) -> std::io::Result<()> {
    recover_orphan_backup(output);
    // Flush the partial to disk before it becomes the output.
    if let Ok(file) = std::fs::File::open(partial) {
        let _ = file.sync_all();
    }
    #[cfg(windows)]
    {
        // SAFETY: both paths are NUL-terminated UTF-16 buffers
        // that live for the whole call; flags are documented
        // MoveFileExW constants.
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn MoveFileExW(existing: *const u16, new_name: *const u16, flags: u32) -> i32;
        }
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
        let wide = |path: &std::path::Path| {
            path.to_string_lossy()
                .encode_utf16()
                .chain([0])
                .collect::<Vec<u16>>()
        };
        let (from, to) = (wide(partial), wide(output));
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // Fall through to the backup path below (e.g. the
        // destination is locked by a player); it restores the
        // old file if the rename still fails.
    }
    if !output.exists() {
        return std::fs::rename(partial, output);
    }
    let backup = {
        let mut name = output
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        name.push('.');
        name.push_str(&unique_file_token());
        name.push_str(".luke-backup");
        output.with_file_name(name)
    };
    // The backup name is unique and never pre-deleted: if it
    // somehow exists, rename would fail rather than destroy a
    // file we do not own.
    std::fs::rename(output, &backup)?;
    match std::fs::rename(partial, output) {
        Ok(()) => {
            let _ = std::fs::remove_file(&backup);
            Ok(())
        }
        Err(error) => {
            let _ = std::fs::rename(&backup, output);
            Err(error)
        }
    }
}

/// RC10 waveform: puncak PCM16 stereo -> bucket 0..1.
pub fn peaks_from_pcm16_stereo(bytes: &[u8], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    let frames = bytes.len() / 4;
    let mut peaks = vec![0.0f32; buckets];
    if frames == 0 {
        return peaks;
    }
    for frame in 0..frames {
        let bucket = (frame * buckets / frames).min(buckets - 1);
        for channel in 0..2 {
            let offset = frame * 4 + channel * 2;
            let sample = i16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let value = (sample as f32 / 32768.0).abs();
            if value > peaks[bucket] {
                peaks[bucket] = value;
            }
        }
    }
    peaks
}

/// Streaming waveform peaks for arbitrarily long audio.
///
/// Buckets cover a span of frames that doubles (merging
/// neighbour pairs) whenever the stream outgrows the current
/// resolution, so memory stays at `buckets` floats no matter
/// how long the file is, and the finished peaks always map
/// across the whole duration instead of only the first
/// minutes. Partial PCM frames split across chunks are
/// carried over.
pub struct StreamingPeaks {
    buckets: usize,
    peaks: Vec<f32>,
    span_frames: u64,
    frames_seen: u64,
    carry: Vec<u8>,
}

impl StreamingPeaks {
    pub fn new(buckets: usize) -> Self {
        Self {
            buckets,
            peaks: vec![0.0; buckets],
            span_frames: 1,
            frames_seen: 0,
            carry: Vec::new(),
        }
    }

    pub fn push_pcm16_stereo(&mut self, bytes: &[u8]) {
        if self.buckets == 0 {
            return;
        }
        let mut data: &[u8] = bytes;
        let mut joined: Vec<u8>;
        if !self.carry.is_empty() {
            joined = std::mem::take(&mut self.carry);
            joined.extend_from_slice(bytes);
            data = &joined;
        }
        let frames = data.len() / 4;
        for frame in 0..frames {
            while self.frames_seen / self.span_frames >= self.buckets as u64 {
                // Merge neighbour pairs and double the span.
                for index in 0..self.buckets / 2 {
                    self.peaks[index] = self.peaks[index * 2].max(self.peaks[index * 2 + 1]);
                }
                if self.buckets % 2 == 1 {
                    self.peaks[self.buckets / 2] = self.peaks[self.buckets - 1];
                }
                for peak in &mut self.peaks[self.buckets.div_ceil(2)..] {
                    *peak = 0.0;
                }
                self.span_frames *= 2;
            }
            let bucket = (self.frames_seen / self.span_frames) as usize;
            for channel in 0..2 {
                let offset = frame * 4 + channel * 2;
                let sample = i16::from_le_bytes([data[offset], data[offset + 1]]);
                let value = (sample as f32 / 32768.0).abs();
                if value > self.peaks[bucket] {
                    self.peaks[bucket] = value;
                }
            }
            self.frames_seen += 1;
        }
        self.carry = data[frames * 4..].to_vec();
    }

    pub fn finish(self) -> Vec<f32> {
        if self.buckets == 0 || self.frames_seen == 0 {
            return vec![0.0; self.buckets];
        }
        let filled = (self.frames_seen.div_ceil(self.span_frames) as usize).min(self.buckets);
        // Resample the filled buckets across the full width so
        // bucket i always covers the same fraction of the
        // whole stream, however long it was.
        (0..self.buckets)
            .map(|index| {
                let start = index * filled / self.buckets;
                let end = ((index + 1) * filled / self.buckets)
                    .max(start + 1)
                    .min(filled);
                self.peaks[start..end]
                    .iter()
                    .copied()
                    .fold(0.0f32, f32::max)
            })
            .collect()
    }
}

#[cfg(test)]
mod rc10_peak_tests {
    use super::*;
    #[test]
    fn peaks_buckets() {
        let mut bytes = Vec::new();
        for sample in [0i16, 16384, -32768, 8192] {
            bytes.extend_from_slice(&sample.to_le_bytes());
            bytes.extend_from_slice(&0i16.to_le_bytes());
        }
        let peaks = peaks_from_pcm16_stereo(&bytes, 2);
        assert_eq!(peaks.len(), 2);
        assert!((peaks[0] - 0.5).abs() < 0.01);
        assert!((peaks[1] - 1.0).abs() < 0.01);
        assert!(peaks_from_pcm16_stereo(&[], 4).iter().all(|p| *p == 0.0));
    }
}

#[cfg(test)]
mod rc12_snap_tests {
    use super::*;

    fn edit_with_cut() -> VideoEdit {
        let mut edit = VideoEdit::new(Duration::from_secs(10), 1920, 1080).unwrap();
        edit.trim_start = Duration::from_secs(1);
        edit.trim_end = Duration::from_secs(9);
        edit.removed_ranges = vec![
            TimeRange::new(Duration::from_secs(3), Duration::from_secs(5)).unwrap(),
            TimeRange::new(Duration::from_secs(4), Duration::from_secs(6)).unwrap(),
        ];
        edit
    }

    #[test]
    fn waktu_di_bagian_terbuang_melompat_ke_segmen_berikutnya() {
        let edit = edit_with_cut();
        assert_eq!(
            edit.snap_to_kept(Duration::from_secs(4)),
            Duration::from_secs(6)
        );
        assert_eq!(
            edit.snap_to_kept(Duration::from_secs(5)),
            Duration::from_secs(6)
        );
    }

    #[test]
    fn waktu_di_segmen_dipertahankan_tidak_berubah() {
        let edit = edit_with_cut();
        for t in [1u64, 2, 6, 7, 8] {
            assert_eq!(
                edit.snap_to_kept(Duration::from_secs(t)),
                Duration::from_secs(t)
            );
        }
    }

    #[test]
    fn waktu_di_luar_trim_dipetakan_ke_batas() {
        let edit = edit_with_cut();
        assert_eq!(edit.snap_to_kept(Duration::ZERO), Duration::from_secs(1));
        assert_eq!(
            edit.snap_to_kept(Duration::from_secs(30)),
            Duration::from_secs(9)
        );
    }

    #[test]
    fn rentetan_snap_selalu_berakhir_di_segmen_dipertahankan() {
        let edit = edit_with_cut();
        let kept = edit.kept_segments();
        let mut t = Duration::ZERO;
        for _ in 0..20 {
            t = edit.snap_to_kept(t);
            // `trim_end` adalah batas akhir, bukan bagian terbuang:
            // tidak ada segmen yang memuatnya, dan playhead memang berhenti
            // di sana.
            assert!(
                t == edit.trim_end || kept.iter().any(|segment| segment.contains(t)),
                "snap menghasilkan waktu terbuang: {t:?}"
            );
            t += Duration::from_millis(500);
        }
    }
}

#[cfg(test)]
mod audit_fix_tests {
    use super::*;

    fn secs(value: u64) -> Duration {
        Duration::from_secs(value)
    }

    #[test]
    fn add_cut_rejects_empty_outside_trim_and_duplicate() {
        let mut edit = VideoEdit::new(secs(60), 1920, 1080).unwrap();
        edit.set_trim(secs(10), secs(50)).unwrap();
        // Empty range (constructed directly, bypassing ::new).
        assert!(matches!(
            edit.add_cut(TimeRange {
                start: secs(20),
                end: secs(20)
            }),
            Err(VideoEditError::EmptyRange { .. })
        ));
        // Fully outside the trim: no-op must not succeed.
        assert!(matches!(
            edit.add_cut(TimeRange::new(secs(52), secs(55)).unwrap()),
            Err(VideoEditError::CutOutsideTrim { .. })
        ));
        assert!(edit.removed_ranges.is_empty());
        edit.add_cut(TimeRange::new(secs(20), secs(30)).unwrap())
            .unwrap();
        // Exact duplicate and fully-covered sub-range.
        assert!(matches!(
            edit.add_cut(TimeRange::new(secs(20), secs(30)).unwrap()),
            Err(VideoEditError::DuplicateCut { .. })
        ));
        assert!(matches!(
            edit.add_cut(TimeRange::new(secs(22), secs(25)).unwrap()),
            Err(VideoEditError::DuplicateCut { .. })
        ));
        // Partial overlap that removes new material still works.
        edit.add_cut(TimeRange::new(secs(28), secs(35)).unwrap())
            .unwrap();
        assert_eq!(edit.removed_ranges.len(), 1);
    }

    #[test]
    fn segment_at_respects_removed_bounds() {
        let mut edit = VideoEdit::new(secs(60), 1920, 1080).unwrap();
        edit.add_cut(TimeRange::new(secs(20), secs(30)).unwrap())
            .unwrap();
        let splits = [secs(10), secs(40)];
        // Inside the hole: no deletable segment.
        assert_eq!(segment_at(&edit, &splits, secs(25)), None);
        // Kept part before the hole stops at the hole edge.
        assert_eq!(
            segment_at(&edit, &splits, secs(15)),
            TimeRange::new(secs(10), secs(20)).ok()
        );
        assert_eq!(
            segment_at(&edit, &splits, secs(35)),
            TimeRange::new(secs(30), secs(40)).ok()
        );
    }

    #[test]
    fn snap_backward_nearest_and_output_nearest() {
        let mut edit = VideoEdit::new(secs(60), 1920, 1080).unwrap();
        edit.set_trim(secs(5), secs(55)).unwrap();
        edit.add_cut(TimeRange::new(secs(20), secs(30)).unwrap())
            .unwrap();
        // Backward from inside the hole lands in the prior segment.
        let back = edit.snap_to_kept_backward(secs(25));
        assert!(back < secs(20) && back >= secs(19));
        assert_eq!(edit.snap_to_kept_backward(secs(2)), secs(5));
        // Nearest boundary wins for click-seek.
        assert!(edit.nearest_kept_time(secs(22)) < secs(20));
        assert_eq!(edit.nearest_kept_time(secs(28)), secs(30));
        assert_eq!(edit.nearest_kept_time(secs(2)), secs(5));
        // Display position inside the hole is the boundary
        // output time (15 s kept before it), not the total.
        assert_eq!(edit.source_to_output_nearest(secs(25)), secs(15));
        assert_eq!(edit.source_to_output_nearest(secs(2)), Duration::ZERO);
        assert_eq!(
            edit.source_to_output_nearest(secs(58)),
            edit.output_duration()
        );
    }

    #[test]
    fn timecode_rounds_and_uses_hours() {
        assert_eq!(format_mm_ss(Duration::from_millis(19_900)), "00:20");
        assert_eq!(format_mm_ss(Duration::from_millis(19_400)), "00:19");
        assert_eq!(format_mm_ss(Duration::from_secs(4_500)), "1:15:00");
        assert_eq!(format_mm_ss(Duration::from_millis(59_600)), "01:00");
    }

    #[test]
    fn partial_paths_are_unique_and_keep_suffix() {
        let output = std::path::Path::new("video.mp4");
        let (a, b) = (partial_path(output), partial_path(output));
        assert_ne!(a, b);
        assert!(a.to_string_lossy().ends_with(".partial.mp4"));
    }

    #[test]
    fn replace_output_keeps_user_backup_file() {
        let dir = std::env::temp_dir().join(format!("luke-replace-{}", unique_file_token()));
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("video.mp4");
        let partial = dir.join("new.partial.mp4");
        let user_backup = dir.join("video.mp4.luke-backup");
        std::fs::write(&output, b"old").unwrap();
        std::fs::write(&partial, b"new").unwrap();
        std::fs::write(&user_backup, b"mine").unwrap();
        replace_output_atomic(&partial, &output).unwrap();
        assert_eq!(std::fs::read(&output).unwrap(), b"new");
        assert_eq!(std::fs::read(&user_backup).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn streaming_peaks_cover_whole_stream_in_chunks() {
        // 100k frames: silence, then a loud tail. Peaks must
        // show the tail in the last buckets (whole-duration
        // mapping), fed in odd-sized chunks that split frames.
        let mut pcm = vec![0u8; 90_000 * 4];
        for _ in 0..10_000 {
            pcm.extend_from_slice(&30_000i16.to_le_bytes());
            pcm.extend_from_slice(&0i16.to_le_bytes());
        }
        let mut peaks = StreamingPeaks::new(10);
        for chunk in pcm.chunks(7_777) {
            peaks.push_pcm16_stereo(chunk);
        }
        let peaks = peaks.finish();
        assert_eq!(peaks.len(), 10);
        assert!(peaks[0] < 0.01, "{peaks:?}");
        assert!(peaks[9] > 0.9, "{peaks:?}");
        assert!(StreamingPeaks::new(4).finish().iter().all(|p| *p == 0.0));
    }
}
