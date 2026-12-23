//! Pure capture policy: backend fallback, recording presets, and the bounded
//! frame queue. Win32, WGC, DXGI, and GDI calls live in the Windows layer.

#[cfg(windows)]
pub mod windows;

use std::collections::VecDeque;

/// Windows 10 version 1903. `IGraphicsCaptureItemInterop::CreateForWindow`
/// and `CreateForMonitor` require this build or later.
pub const WGC_INTEROP_MIN_BUILD: u32 = 18_362;
/// Windows 10 version 2004. `WDA_EXCLUDEFROMCAPTURE` requires this build.
pub const EXCLUDE_FROM_CAPTURE_MIN_BUILD: u32 = 19_041;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureBackend {
    WindowsGraphicsCapture,
    DxgiDesktopDuplication,
    GdiBitBlt,
}

impl CaptureBackend {
    pub const fn name(self) -> &'static str {
        match self {
            Self::WindowsGraphicsCapture => "Windows.Graphics.Capture",
            Self::DxgiDesktopDuplication => "DXGI Desktop Duplication",
            Self::GdiBitBlt => "GDI BitBlt",
        }
    }

    /// Next backend after a runtime failure. GDI is the final fallback.
    pub const fn fallback(self) -> Option<Self> {
        match self {
            Self::WindowsGraphicsCapture => Some(Self::DxgiDesktopDuplication),
            Self::DxgiDesktopDuplication => Some(Self::GdiBitBlt),
            Self::GdiBitBlt => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureCapabilities {
    pub os_build: u32,
    pub wgc_interop_supported: bool,
    pub exclude_from_capture_supported: bool,
    pub chain: Vec<CaptureBackend>,
}

impl CaptureCapabilities {
    pub fn preferred(&self) -> CaptureBackend {
        self.chain
            .first()
            .copied()
            .unwrap_or(CaptureBackend::GdiBitBlt)
    }
}

pub const fn supports_wgc_interop(os_build: u32) -> bool {
    os_build >= WGC_INTEROP_MIN_BUILD
}

pub const fn supports_exclude_from_capture(os_build: u32) -> bool {
    os_build >= EXCLUDE_FROM_CAPTURE_MIN_BUILD
}

/// Backend chain for a Windows build. Windows 10 LTSC 2019 (build 17763)
/// deliberately skips WGC interop and starts at DXGI.
pub fn backend_chain(os_build: u32) -> Vec<CaptureBackend> {
    if supports_wgc_interop(os_build) {
        vec![
            CaptureBackend::WindowsGraphicsCapture,
            CaptureBackend::DxgiDesktopDuplication,
            CaptureBackend::GdiBitBlt,
        ]
    } else {
        vec![
            CaptureBackend::DxgiDesktopDuplication,
            CaptureBackend::GdiBitBlt,
        ]
    }
}

pub fn capabilities_for_build(os_build: u32) -> CaptureCapabilities {
    CaptureCapabilities {
        os_build,
        wgc_interop_supported: supports_wgc_interop(os_build),
        exclude_from_capture_supported: supports_exclude_from_capture(os_build),
        chain: backend_chain(os_build),
    }
}

/// Chooses the first backend in the OS chain that has not already failed.
pub fn next_available_backend(os_build: u32, failed: &[CaptureBackend]) -> Option<CaptureBackend> {
    backend_chain(os_build)
        .into_iter()
        .find(|backend| !failed.contains(backend))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordingPreset {
    Hemat,
    Seimbang,
    Tajam,
}

impl RecordingPreset {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hemat => "Hemat",
            Self::Seimbang => "Seimbang",
            Self::Tajam => "Tajam",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "hemat" | "efficient" | "low" => Some(Self::Hemat),
            "seimbang" | "balanced" | "medium" => Some(Self::Seimbang),
            "tajam" | "sharp" | "high" | "native" => Some(Self::Tajam),
            _ => None,
        }
    }

    pub const fn max_dimensions(self) -> Option<(u32, u32)> {
        match self {
            Self::Hemat => Some((1_280, 720)),
            Self::Seimbang => Some((1_920, 1_080)),
            Self::Tajam => None,
        }
    }

    pub const fn default_fps(self) -> u32 {
        match self {
            Self::Hemat | Self::Seimbang => 30,
            Self::Tajam => 60,
        }
    }

    pub const fn allowed_fps(self) -> &'static [u32] {
        match self {
            Self::Hemat => &[24, 30],
            Self::Seimbang => &[24, 30],
            Self::Tajam => &[30, 60],
        }
    }

    fn normalized_fps(self, requested_fps: Option<u32>) -> u32 {
        let requested = requested_fps.unwrap_or_else(|| self.default_fps());
        *self
            .allowed_fps()
            .iter()
            .min_by_key(|fps| fps.abs_diff(requested))
            .unwrap_or(&30)
    }

    /// Resolves a preset against a physical source size. The source is never
    /// upscaled, aspect ratio is preserved, and encoder dimensions are even.
    pub fn resolve(
        self,
        source_width: u32,
        source_height: u32,
        requested_fps: Option<u32>,
    ) -> ResolvedPreset {
        let (width, height) = match self.max_dimensions() {
            Some((max_width, max_height)) => {
                fit_even_dimensions(source_width, source_height, max_width, max_height)
            }
            None => (
                even_down_at_least_two(source_width),
                even_down_at_least_two(source_height),
            ),
        };
        let fps = self.normalized_fps(requested_fps);
        ResolvedPreset {
            preset: self,
            width,
            height,
            fps,
            video_bitrate_bps: estimate_video_bitrate_bps(self, width, height, fps),
            audio_bitrate_bps: 128_000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedPreset {
    pub preset: RecordingPreset,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_bitrate_bps: u32,
    pub audio_bitrate_bps: u32,
}

impl ResolvedPreset {
    pub fn total_bitrate_bps(self) -> u32 {
        self.video_bitrate_bps
            .saturating_add(self.audio_bitrate_bps)
    }

    pub fn estimated_bytes_per_minute(self) -> u64 {
        self.total_bitrate_bps() as u64 * 60 / 8
    }
}

pub const fn even_down(value: u32) -> u32 {
    value & !1
}

pub const fn even_down_at_least_two(value: u32) -> u32 {
    let even = even_down(value);
    if even < 2 { 2 } else { even }
}

/// Fits a source into a bounding box without upscaling, then rounds both
/// dimensions down to even H.264-safe values.
pub fn fit_even_dimensions(
    source_width: u32,
    source_height: u32,
    max_width: u32,
    max_height: u32,
) -> (u32, u32) {
    if source_width == 0 || source_height == 0 || max_width == 0 || max_height == 0 {
        return (2, 2);
    }
    let scale = (max_width as f64 / source_width as f64)
        .min(max_height as f64 / source_height as f64)
        .min(1.0);
    let width = (source_width as f64 * scale).floor() as u32;
    let height = (source_height as f64 * scale).floor() as u32;
    (
        even_down_at_least_two(width.min(max_width)),
        even_down_at_least_two(height.min(max_height)),
    )
}

/// Screen-content bitrate estimate. Hemat favours small files, Tajam keeps
/// text edges cleaner. Values are clamped to practical H.264 ranges.
pub fn estimate_video_bitrate_bps(
    preset: RecordingPreset,
    width: u32,
    height: u32,
    fps: u32,
) -> u32 {
    let bits_per_pixel = match preset {
        RecordingPreset::Hemat => 0.055,
        RecordingPreset::Seimbang => 0.075,
        RecordingPreset::Tajam => 0.100,
    };
    let estimate = width as f64 * height as f64 * fps.max(1) as f64 * bits_per_pixel;
    let (minimum, maximum) = match preset {
        RecordingPreset::Hemat => (600_000, 3_500_000),
        RecordingPreset::Seimbang => (1_200_000, 8_000_000),
        RecordingPreset::Tajam => (2_500_000, 20_000_000),
    };
    (estimate.round() as u32).clamp(minimum, maximum)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FramePacket<T> {
    pub sequence: u64,
    pub timestamp_hns: i64,
    pub payload: T,
}

impl<T> FramePacket<T> {
    pub fn new(sequence: u64, timestamp_hns: i64, payload: T) -> Self {
        Self {
            sequence,
            timestamp_hns,
            payload,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FrameQueueStats {
    pub pushed: u64,
    pub popped: u64,
    pub dropped_oldest: u64,
}

/// Bounded video frame queue with controlled drop-oldest backpressure.
///
/// Capacity is clamped to 3..=5 frames, matching the recorder design. Audio
/// never passes through this queue, so dropping a stale video frame does not
/// shift the audio timeline; surviving frames keep their original timestamps.
#[derive(Debug)]
pub struct BoundedFrameQueue<T> {
    capacity: usize,
    frames: VecDeque<FramePacket<T>>,
    stats: FrameQueueStats,
}

impl<T> BoundedFrameQueue<T> {
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.clamp(3, 5);
        Self {
            capacity,
            frames: VecDeque::with_capacity(capacity),
            stats: FrameQueueStats::default(),
        }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.frames.len() >= self.capacity
    }

    pub fn stats(&self) -> FrameQueueStats {
        self.stats
    }

    /// Pushes a frame, returning the dropped oldest frame when full.
    pub fn push_drop_oldest(&mut self, frame: FramePacket<T>) -> Option<FramePacket<T>> {
        self.stats.pushed = self.stats.pushed.saturating_add(1);
        let dropped = if self.is_full() {
            self.stats.dropped_oldest = self.stats.dropped_oldest.saturating_add(1);
            self.frames.pop_front()
        } else {
            None
        };
        self.frames.push_back(frame);
        dropped
    }

    pub fn pop(&mut self) -> Option<FramePacket<T>> {
        let frame = self.frames.pop_front();
        if frame.is_some() {
            self.stats.popped = self.stats.popped.saturating_add(1);
        }
        frame
    }

    pub fn peek_oldest(&self) -> Option<&FramePacket<T>> {
        self.frames.front()
    }

    pub fn peek_newest(&self) -> Option<&FramePacket<T>> {
        self.frames.back()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }

    pub fn drop_rate(&self) -> f64 {
        if self.stats.pushed == 0 {
            0.0
        } else {
            self.stats.dropped_oldest as f64 / self.stats.pushed as f64
        }
    }
}

impl<T> Default for BoundedFrameQueue<T> {
    fn default() -> Self {
        Self::new(4)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ltsc_2019_skips_wgc_interop() {
        let capabilities = capabilities_for_build(17_763);
        assert!(!capabilities.wgc_interop_supported);
        assert!(!capabilities.exclude_from_capture_supported);
        assert_eq!(
            capabilities.chain,
            vec![
                CaptureBackend::DxgiDesktopDuplication,
                CaptureBackend::GdiBitBlt
            ]
        );
    }

    #[test]
    fn modern_windows_prefers_wgc_and_can_exclude_toolbar() {
        let capabilities = capabilities_for_build(22_631);
        assert!(capabilities.wgc_interop_supported);
        assert!(capabilities.exclude_from_capture_supported);
        assert_eq!(
            capabilities.preferred(),
            CaptureBackend::WindowsGraphicsCapture
        );
        assert_eq!(
            next_available_backend(
                22_631,
                &[
                    CaptureBackend::WindowsGraphicsCapture,
                    CaptureBackend::DxgiDesktopDuplication
                ]
            ),
            Some(CaptureBackend::GdiBitBlt)
        );
    }

    #[test]
    fn build_boundaries_are_exact() {
        assert!(!supports_wgc_interop(18_361));
        assert!(supports_wgc_interop(18_362));
        assert!(!supports_exclude_from_capture(19_040));
        assert!(supports_exclude_from_capture(19_041));
    }

    #[test]
    fn presets_fit_aspect_and_even_dimensions() {
        let hemat = RecordingPreset::Hemat.resolve(1_919, 1_079, Some(24));
        assert_eq!((hemat.width, hemat.height, hemat.fps), (1_280, 718, 24));

        let portrait = RecordingPreset::Seimbang.resolve(1_080, 1_920, None);
        assert_eq!((portrait.width, portrait.height), (606, 1_080));
        assert_eq!(portrait.width % 2, 0);
        assert_eq!(portrait.height % 2, 0);

        let small = RecordingPreset::Seimbang.resolve(801, 601, None);
        assert_eq!((small.width, small.height), (800, 600));
    }

    #[test]
    fn tajam_keeps_native_even_size_and_sixty_fps() {
        let tajam = RecordingPreset::Tajam.resolve(2_561, 1_441, Some(60));
        assert_eq!((tajam.width, tajam.height, tajam.fps), (2_560, 1_440, 60));
        assert!(
            tajam.video_bitrate_bps
                > RecordingPreset::Hemat
                    .resolve(2_560, 1_440, None)
                    .video_bitrate_bps
        );
        assert_eq!(
            RecordingPreset::parse("seimbang"),
            Some(RecordingPreset::Seimbang)
        );
    }

    #[test]
    fn bounded_queue_drops_oldest_and_keeps_timestamps() {
        let mut queue = BoundedFrameQueue::new(99);
        assert_eq!(queue.capacity(), 5);
        for sequence in 0..7 {
            let dropped = queue.push_drop_oldest(FramePacket::new(
                sequence,
                sequence as i64 * 333_333,
                sequence,
            ));
            if sequence >= 5 {
                assert_eq!(dropped.unwrap().sequence, sequence - 5);
            } else {
                assert!(dropped.is_none());
            }
        }
        assert_eq!(queue.len(), 5);
        assert_eq!(queue.peek_oldest().unwrap().sequence, 2);
        assert_eq!(queue.pop().unwrap().timestamp_hns, 666_666);
        assert_eq!(queue.stats().dropped_oldest, 2);
        assert!((queue.drop_rate() - (2.0 / 7.0)).abs() < f64::EPSILON);
    }
}
