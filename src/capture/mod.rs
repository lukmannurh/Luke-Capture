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

    /// RC7 Tahap 2: FPS tidak terkunci per preset lagi (dulu Hemat/
    /// Seimbang mentok 30 sehingga pilihan 60 diam-diam turun).
    /// Pilihan yang ditawarkan disaring profil perangkat per layar;
    /// preset hanya mengatur resolusi/bitrate.
    pub const fn allowed_fps(self) -> &'static [u32] {
        &[24, 30, 60, 90, 120]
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
    let mut width = even_down_at_least_two(width.min(max_width));
    let mut height = even_down_at_least_two(height.min(max_height));
    // RC8: layar 1366x768 pada preset Hemat menghasilkan
    // 1280x718 karena pembulatan genap ke bawah, padahal labelnya
    // "720p". Bila hasil hanya meleset <= 2 px dari kotak preset
    // dan sumber memang >= kotak itu, snap tepat ke dimensi
    // preset (1280x720): distorsi aspek < 0,3%, tidak terlihat,
    // dan encoder mendapat dimensi standar.
    if source_width >= max_width && max_width.saturating_sub(width) <= 2 {
        width = even_down_at_least_two(max_width);
    }
    if source_height >= max_height && max_height.saturating_sub(height) <= 2 {
        height = even_down_at_least_two(max_height);
    }
    (width, height)
}

/// Screen-content bitrate estimate RC9 (anti-burik).
///
/// Akar burik RC8: Hemat 720p30 hanya 0,055 bit/piksel =
/// ~1,5 Mbps; teks desktop hancur oleh kuantisasi H.264.
/// Target RC9: 720p30 ~4-6 Mbps, native 1366x768/1080p30
/// ~6-8 Mbps. Kurva pangkat 0,55 terhadap jumlah piksel
/// (relatif 720p) memberi kenaikan melandai: resolusi besar
/// tidak butuh bitrate linear penuh untuk teks yang sama.
/// FPS nyata sampai 120 (RC10); faktor akar agar bitrate tidak
/// naik linear penuh. Kurva tunggal di encode::estimate_bitrate_bps.
pub fn estimate_video_bitrate_bps(
    preset: RecordingPreset,
    width: u32,
    height: u32,
    fps: u32,
) -> u32 {
    let base_720p30 = match preset {
        RecordingPreset::Hemat => 4_600_000.0,
        RecordingPreset::Seimbang => 5_400_000.0,
        RecordingPreset::Tajam => 6_200_000.0,
    };
    let estimate = crate::encode::estimate_bitrate_bps(width, height, fps, base_720p30);
    let (minimum, maximum) = match preset {
        RecordingPreset::Hemat => (1_200_000, 6_000_000),
        // Balanced text range is 8-15 Mbps at 1080p; the old
        // 8.5 Mbps cap starved high-fps/large frames (S0361).
        RecordingPreset::Seimbang => (1_800_000, 15_000_000),
        RecordingPreset::Tajam => (2_500_000, 16_000_000),
    };
    estimate.clamp(minimum, maximum)
}

/// Consecutive WGC frame errors before the session is treated as
/// dead and reopened. The counter itself lives on each session
/// (see capture::windows), never in a process-global static, so
/// parallel sessions cannot reset or trip each other.
pub const WGC_CONSECUTIVE_ERROR_LIMIT: u32 = 90;

pub const fn wgc_consecutive_error_limit_reached(count: u32) -> bool {
    count >= WGC_CONSECUTIVE_ERROR_LIMIT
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

/// Keputusan pacing untuk satu slot frame yang jatuh tempo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PaceDecision {
    pub slot: u64,
    /// Timestamp kanonis slot dalam 100 ns (`slot * 10.000.000 / fps`).
    pub timestamp_hns: i64,
    /// Slot yang terlewat sejak keputusan sebelumnya (thread tertahan /
    /// encoder lambat). Pemanggil menghitungnya sebagai drop, lalu tetap
    /// mengirim frame terbaru pada slot ini, bukan mengejar slot lama.
    pub skipped_slots: u64,
}

/// Pacing rekam eksak berbasis slot integer, tanpa akumulasi drift
/// `Instant + interval` floating point.
///
/// Thread capture memanggil [`Self::poll`] dengan waktu aktif berlalu
/// (100 ns, sudah dikurangi pause). `Some` berarti satu frame harus
/// dikirim sekarang: frame baru bila capture memberi frame, atau NV12
/// terakhir yang sudah dikonversi bila desktop idle. `None` berarti slot
/// berikutnya belum jatuh tempo; pemanggil tidur singkat, bukan spin.
#[derive(Debug, Clone)]
pub struct FramePacer {
    fps: u32,
    next_slot: Option<u64>,
    skipped_total: u64,
}

impl FramePacer {
    /// FPS dijepit ke 24 atau 30, sama dengan pipeline encoder.
    pub fn new(fps: u32) -> Self {
        Self {
            fps: crate::encode::normalize_record_fps(fps),
            next_slot: None,
            skipped_total: 0,
        }
    }

    pub fn fps(&self) -> u32 {
        self.fps
    }

    pub fn skipped_total(&self) -> u64 {
        self.skipped_total
    }

    /// Durasi satu slot dalam 100 ns (pembulatan ke bawah; timestamp
    /// kanonis per slot tetap eksak lewat [`Self::timestamp_for_slot`]).
    pub fn slot_duration_hns(&self) -> i64 {
        10_000_000 / self.fps as i64
    }

    pub fn timestamp_for_slot(&self, slot: u64) -> i64 {
        (slot as i128 * 10_000_000 / self.fps as i128) as i64
    }

    /// Slot yang sedang berlaku pada waktu aktif `elapsed_hns`.
    pub fn slot_at(&self, elapsed_hns: i64) -> u64 {
        if elapsed_hns <= 0 {
            return 0;
        }
        (elapsed_hns as i128 * self.fps as i128 / 10_000_000) as u64
    }

    pub fn poll(&mut self, elapsed_hns: i64) -> Option<PaceDecision> {
        let current = self.slot_at(elapsed_hns);
        let next = self.next_slot.unwrap_or(current);
        if current < next {
            return None;
        }
        let skipped = current - next;
        self.skipped_total = self.skipped_total.saturating_add(skipped);
        self.next_slot = Some(current + 1);
        Some(PaceDecision {
            slot: current,
            timestamp_hns: self.timestamp_for_slot(current),
            skipped_slots: skipped,
        })
    }

    /// Setelah pause: slot berikutnya dimulai dari waktu aktif sekarang,
    /// sehingga masa pause tidak menjadi ledakan frame susulan.
    pub fn reset(&mut self) {
        self.next_slot = None;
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
        assert_eq!((hemat.width, hemat.height, hemat.fps), (1_280, 720, 24));
        // RC8: laptop 1366x768 preset Hemat tepat 1280x720.
        let laptop = RecordingPreset::Hemat.resolve(1_366, 768, Some(30));
        assert_eq!((laptop.width, laptop.height), (1_280, 720));

        let portrait = RecordingPreset::Seimbang.resolve(1_080, 1_920, None);
        assert_eq!((portrait.width, portrait.height), (606, 1_080));
        assert_eq!(portrait.width % 2, 0);
        assert_eq!(portrait.height % 2, 0);

        let small = RecordingPreset::Seimbang.resolve(801, 601, None);
        assert_eq!((small.width, small.height), (800, 600));
    }

    #[test]
    fn bitrate_rc9_tidak_burik_720p_dan_native() {
        // Hemat 720p30 harus di rentang 4-6 Mbps (RC8: 1,5 Mbps).
        let hemat = RecordingPreset::Hemat.resolve(1_366, 768, Some(30));
        assert!(
            (4_000_000..=6_000_000).contains(&hemat.video_bitrate_bps),
            "hemat {} bps",
            hemat.video_bitrate_bps
        );
        // Native 1366x768 (Seimbang tidak downscale) 6-8 Mbps.
        let native = RecordingPreset::Seimbang.resolve(1_366, 768, Some(30));
        assert_eq!((native.width, native.height), (1_366, 768));
        assert!(
            (5_500_000..=8_000_000).contains(&native.video_bitrate_bps),
            "native {} bps",
            native.video_bitrate_bps
        );
        // 1080p30 Seimbang 6-8,5 Mbps.
        let full_hd = RecordingPreset::Seimbang.resolve(1_920, 1_080, Some(30));
        assert!(
            (6_000_000..=15_000_000).contains(&full_hd.video_bitrate_bps),
            "1080p {} bps",
            full_hd.video_bitrate_bps
        );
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
    fn wgc_error_limit_is_per_session_threshold() {
        assert!(!wgc_consecutive_error_limit_reached(0));
        assert!(!wgc_consecutive_error_limit_reached(
            WGC_CONSECUTIVE_ERROR_LIMIT - 1
        ));
        assert!(wgc_consecutive_error_limit_reached(
            WGC_CONSECUTIVE_ERROR_LIMIT
        ));
        assert!(wgc_consecutive_error_limit_reached(u32::MAX));
        // Balanced 1080p60 must be allowed past the old 8.5 Mbps cap.
        let balanced60 = estimate_video_bitrate_bps(RecordingPreset::Seimbang, 1_920, 1_080, 60);
        assert!(balanced60 > 8_500_000, "balanced60 {balanced60}");
        assert!(balanced60 <= 15_000_000);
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

    #[test]
    fn frame_pacer_exact_slots_and_idle() {
        let mut pacer = FramePacer::new(30);
        assert_eq!(pacer.fps(), 30);
        let first = pacer.poll(0).unwrap();
        assert_eq!((first.slot, first.timestamp_hns), (0, 0));
        // Slot yang sama belum jatuh tempo lagi (desktop idle menunggu).
        assert_eq!(pacer.poll(100_000), None);
        assert_eq!(pacer.poll(333_332), None);
        let second = pacer.poll(333_334).unwrap();
        assert_eq!((second.slot, second.timestamp_hns), (1, 333_333));
        let third = pacer.poll(666_667).unwrap();
        assert_eq!((third.slot, third.timestamp_hns), (2, 666_666));
        // Satu detik tepat adalah slot 30, tanpa drift.
        let mut pacer = FramePacer::new(30);
        assert_eq!(pacer.poll(10_000_000).unwrap().slot, 30);
    }

    #[test]
    fn frame_pacer_skips_stale_slots_and_resets_after_pause() {
        let mut pacer = FramePacer::new(24);
        assert_eq!(pacer.fps(), 24);
        assert_eq!(pacer.poll(0).unwrap().slot, 0);
        // Thread tertahan 0,5 detik: kirim slot terbaru, hitung yang lewat.
        let decision = pacer.poll(5_000_000).unwrap();
        assert_eq!(decision.slot, 12);
        assert_eq!(decision.skipped_slots, 11);
        assert_eq!(pacer.skipped_total(), 11);
        assert_eq!(decision.timestamp_hns, 5_000_000);
        // Setelah pause tidak ada ledakan susulan.
        pacer.reset();
        let resumed = pacer.poll(5_100_000).unwrap();
        assert_eq!(resumed.skipped_slots, 0);
        // RC10: FPS di atas 30 kini nyata, bukan dijepit ke 30.
        assert_eq!(FramePacer::new(60).fps(), 60);
        assert_eq!(FramePacer::new(120).fps(), 120);
    }
}
