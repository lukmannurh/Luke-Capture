//! Pure audio helpers for the recorder pipeline.
//!
//! WASAPI device access lives in the Windows layer. This module only owns
//! sample conversion, mixing, resampling, silence generation, and timestamp
//! arithmetic so every rule can be unit-tested without audio hardware.

#[cfg(windows)]
pub mod windows;

pub const TARGET_SAMPLE_RATE: u32 = 48_000;
pub const TARGET_CHANNELS: u16 = 2;
/// Media Foundation timestamps use 100-nanosecond units.
pub const HNS_PER_SECOND: i64 = 10_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
}

impl AudioFormat {
    pub const TARGET: Self = Self {
        sample_rate: TARGET_SAMPLE_RATE,
        channels: TARGET_CHANNELS,
    };

    pub fn new(sample_rate: u32, channels: u16) -> Self {
        Self {
            sample_rate,
            channels,
        }
    }

    pub fn is_valid(self) -> bool {
        self.sample_rate > 0 && self.channels > 0
    }

    pub fn frame_count(self, interleaved_samples: usize) -> usize {
        if self.channels == 0 {
            0
        } else {
            interleaved_samples / self.channels as usize
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceSettings {
    pub gain: f32,
    pub muted: bool,
}

impl SourceSettings {
    pub const UNITY: Self = Self {
        gain: 1.0,
        muted: false,
    };
    pub const MUTED: Self = Self {
        gain: 1.0,
        muted: true,
    };

    pub fn new(gain: f32, muted: bool) -> Self {
        Self {
            gain: sanitize_gain(gain),
            muted,
        }
    }

    /// Dari slider volume Pre-Record: 0-100% normal, boost sampai
    /// 150% untuk suara sistem. Mute memaksa gain efektif 0 tanpa
    /// menghapus nilai slider pengguna.
    pub fn from_volume_percent(percent: u32, muted: bool) -> Self {
        Self {
            gain: volume_percent_to_gain(percent),
            muted,
        }
    }

    /// RC9: slider mikrofon 0-300% (100% normal, 150-300% boost).
    /// Mic internal laptop tua sering hanya -20 dBFS; 150% lama
    /// (+3,5 dB) tidak cukup, 300% memberi +9,5 dB dengan soft
    /// limiter sebagai pengaman pecah.
    pub fn from_mic_volume_percent(percent: u32, muted: bool) -> Self {
        Self {
            gain: mic_volume_percent_to_gain(percent),
            muted,
        }
    }

    pub fn effective_gain(self) -> f32 {
        if self.muted {
            0.0
        } else {
            sanitize_gain(self.gain)
        }
    }
}

impl Default for SourceSettings {
    fn default() -> Self {
        Self::UNITY
    }
}

/// Batas slider volume suara sistem Pre-Record: 0% sampai 150%.
pub const MAX_VOLUME_PERCENT: u32 = 150;
/// RC9: batas slider mikrofon 0% sampai boost 300%.
pub const MAX_MIC_VOLUME_PERCENT: u32 = 300;
/// Langkah tombol -/+ slider volume.
pub const VOLUME_STEP_PERCENT: u32 = 5;

pub fn clamp_volume_percent(percent: u32) -> u32 {
    percent.min(MAX_VOLUME_PERCENT)
}

pub fn clamp_mic_volume_percent(percent: u32) -> u32 {
    percent.min(MAX_MIC_VOLUME_PERCENT)
}

/// Persen slider -> gain linear PCM: 0% = 0,0; 100% = 1,0; 150% = 1,5.
pub fn volume_percent_to_gain(percent: u32) -> f32 {
    clamp_volume_percent(percent) as f32 / 100.0
}

/// Persen slider mic -> gain linear: 100% = 1,0; 300% = 3,0.
pub fn mic_volume_percent_to_gain(percent: u32) -> f32 {
    clamp_mic_volume_percent(percent) as f32 / 100.0
}

/// Tombol -/+ slider: langkah tetap, berhenti tepat di batas.
pub fn step_volume_percent(percent: u32, up: bool) -> u32 {
    step_volume_percent_max(percent, up, MAX_VOLUME_PERCENT)
}

pub fn step_volume_percent_max(percent: u32, up: bool, max_percent: u32) -> u32 {
    let percent = percent.min(max_percent);
    if up {
        percent.saturating_add(VOLUME_STEP_PERCENT).min(max_percent)
    } else {
        percent.saturating_sub(VOLUME_STEP_PERCENT)
    }
}

/// Largest gain any single source may request. The microphone
/// slider and the microphone AGC share this total limit.
pub const MAX_SOURCE_GAIN: f32 = 3.0;

pub fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, MAX_SOURCE_GAIN)
    } else {
        0.0
    }
}

pub fn clamp_sample(sample: f32) -> f32 {
    if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    }
}

/// Soft limiter (soft-knee) RC8: di bawah ambang 0,8 sinyal lewat
/// apa adanya; di atasnya dikompresi halus menuju 1,0 tanpa
/// hard-clip. Hard-clip pada boost 150% / mix mic+sistem adalah
/// sumber bunyi pecah/kresek pada sinyal keras: gelombang sinus
/// terpotong rata menghasilkan harmonik kasar, soft-knee tidak.
/// Monotonik, ganjil (simetris), dan tidak pernah melewati 1,0.
pub fn soft_limit(sample: f32) -> f32 {
    if !sample.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.8;
    let magnitude = sample.abs();
    if magnitude <= KNEE {
        sample
    } else {
        let excess = magnitude - KNEE;
        let compressed = KNEE + (1.0 - KNEE) * (excess / (excess + (1.0 - KNEE)));
        compressed.copysign(sample)
    }
}

/// Peak level after the mixer soft limiter, for a level meter.
/// Callers must use this value, not the raw peak times gain, so
/// the meter shows the level that reaches the encoder. A
/// non-finite sample counts as silence.
pub fn encoder_peak(samples: &[f32], gain: f32) -> f32 {
    let peak = samples
        .iter()
        .fold(0.0f32, |acc, sample| {
            if sample.is_finite() {
                acc.max(sample.abs())
            } else {
                acc
            }
        });
    soft_limit(peak * sanitize_gain(gain)).abs()
}

pub fn i16_to_f32(sample: i16) -> f32 {
    sample as f32 / 32_768.0
}

pub fn f32_to_i16(sample: f32) -> i16 {
    (clamp_sample(sample) * 32_767.0).round() as i16
}

pub fn i16_slice_to_f32(input: &[i16]) -> Vec<f32> {
    input.iter().copied().map(i16_to_f32).collect()
}

pub fn f32_slice_to_i16(input: &[f32]) -> Vec<i16> {
    input.iter().copied().map(f32_to_i16).collect()
}

/// Apply gain and the soft limiter to one finished source.
/// Do not feed the result into the mixer: the mixer applies
/// the limiter once to the sum. The AGC stays linear for the
/// same reason.
pub fn apply_gain(input: &[f32], settings: SourceSettings) -> Vec<f32> {
    let gain = settings.effective_gain();
    input
        .iter()
        .map(|sample| soft_limit(*sample * gain))
        .collect()
}

/// Mixes two interleaved streams with the same channel count.
///
/// A missing source is treated as silence. This is the device-removal
/// fallback: the recorder keeps its timeline and emits silent samples rather
/// than stopping or shifting later audio. The output length follows the
/// longer source, rounded down to complete frames.
pub fn mix_interleaved(
    system: Option<&[f32]>,
    microphone: Option<&[f32]>,
    channels: u16,
    system_settings: SourceSettings,
    microphone_settings: SourceSettings,
) -> Vec<f32> {
    if channels == 0 {
        return Vec::new();
    }
    let channels = channels as usize;
    let frames = [system, microphone]
        .into_iter()
        .flatten()
        .map(|samples| samples.len() / channels)
        .max()
        .unwrap_or(0);
    let system_gain = system_settings.effective_gain();
    let microphone_gain = microphone_settings.effective_gain();
    let mut output = vec![0.0; frames * channels];

    for (index, sample) in output.iter_mut().enumerate() {
        let system_sample = system
            .and_then(|samples| samples.get(index))
            .copied()
            .unwrap_or(0.0);
        let microphone_sample = microphone
            .and_then(|samples| samples.get(index))
            .copied()
            .unwrap_or(0.0);
        *sample = soft_limit(system_sample * system_gain + microphone_sample * microphone_gain);
    }
    output
}

/// Convenience mixer for already-normalized 48 kHz stereo sources.
pub fn mix_system_and_microphone(
    system: Option<&[f32]>,
    microphone: Option<&[f32]>,
    system_settings: SourceSettings,
    microphone_settings: SourceSettings,
) -> Vec<f32> {
    mix_interleaved(
        system,
        microphone,
        TARGET_CHANNELS,
        system_settings,
        microphone_settings,
    )
}

/// Most channels the resampler and downmix read. WASAPI speaker
/// masks name 18 positions. Extra channels keep their frame
/// stride and are ignored.
pub const MAX_RESAMPLE_CHANNELS: usize = 18;

/// Read one source frame at `position` for the target rate.
///
/// Upsampling uses linear interpolation. Downsampling averages
/// every source frame under one output frame (a box filter).
/// Plain linear interpolation at 96 kHz or 192 kHz folds sound
/// above 24 kHz back into the recording as alias tones. The box
/// average has a null at each multiple of 48 kHz and cuts the
/// rest. It is not a sharp filter, but it removes the worst
/// alias energy with no state and no added delay.
///
/// `get` returns `None` outside the received data. Edge weights
/// are renormalised, so the first and last frames do not fade.
/// A non-finite sample counts as silence and cannot poison
/// neighbouring output frames.
fn resample_frame_at<F>(
    position: f64,
    source_rate: u32,
    channels: usize,
    get: F,
) -> [f32; MAX_RESAMPLE_CHANNELS]
where
    F: Fn(i64, usize) -> Option<f32>,
{
    let read = |frame: i64, channel: usize| -> Option<f32> {
        get(frame, channel).map(|sample| if sample.is_finite() { sample } else { 0.0 })
    };
    let mut frame = [0.0f32; MAX_RESAMPLE_CHANNELS];
    let width = source_rate as f64 / TARGET_SAMPLE_RATE as f64;
    if width <= 1.0 {
        let first = position.floor() as i64;
        let fraction = (position - first as f64) as f32;
        for (channel, slot) in frame.iter_mut().enumerate().take(channels) {
            let a = read(first, channel).unwrap_or(0.0);
            let b = read(first + 1, channel).unwrap_or(a);
            *slot = a + (b - a) * fraction;
        }
        return frame;
    }
    let half = width / 2.0;
    let start = position - half;
    let end = position + half;
    // Source frame i covers [i - 0.5, i + 0.5].
    let first = (start - 0.5).ceil() as i64;
    let last = (end + 0.5).floor() as i64;
    let mut weight_sum = 0.0f64;
    for source in first..=last {
        let overlap = (end.min(source as f64 + 0.5) - start.max(source as f64 - 0.5)).max(0.0);
        if overlap <= 0.0 {
            continue;
        }
        let mut present = false;
        for (channel, slot) in frame.iter_mut().enumerate().take(channels) {
            if let Some(sample) = read(source, channel) {
                *slot += sample * overlap as f32;
                present = true;
            }
        }
        if present {
            weight_sum += overlap;
        }
    }
    if weight_sum > 0.0 {
        for slot in frame.iter_mut().take(channels) {
            *slot /= weight_sum as f32;
        }
    }
    frame
}

/// Last source frame index a downsampled output frame needs,
/// or `None` when linear interpolation is enough.
fn downsample_last_frame(position: f64, source_rate: u32) -> Option<i64> {
    let width = source_rate as f64 / TARGET_SAMPLE_RATE as f64;
    if width <= 1.0 {
        None
    } else {
        Some((position + width / 2.0 + 0.5).floor() as i64)
    }
}

/// Resamples interleaved PCM to 48 kHz stereo.
///
/// Mono is duplicated; surround (5.1/7.1) is downmixed including
/// the center channel (M5). Downsampling uses the anti-alias
/// average in `resample_frame_at`. Invalid formats and
/// incomplete trailing frames produce no output.
pub fn resample_linear_to_target(input: &[f32], format: AudioFormat) -> Vec<f32> {
    resample_to_target_masked(input, format, None)
}

/// Like `resample_linear_to_target`, with a WASAPI channel mask.
/// A mask whose bit count matches the channel count sets the
/// speaker position of each channel. Any other mask falls back
/// to the standard channel order for the channel count.
pub fn resample_to_target_masked(
    input: &[f32],
    format: AudioFormat,
    channel_mask: Option<u32>,
) -> Vec<f32> {
    if !format.is_valid() {
        return Vec::new();
    }
    let input_frames = format.frame_count(input.len());
    if input_frames == 0 {
        return Vec::new();
    }
    let output_frames = ((input_frames as u64 * TARGET_SAMPLE_RATE as u64)
        + (format.sample_rate as u64 / 2))
        / format.sample_rate as u64;
    let output_frames = output_frames.max(1) as usize;
    let channels = format.channels as usize;
    let mut output = Vec::with_capacity(output_frames * TARGET_CHANNELS as usize);

    let read_channels = channels.min(MAX_RESAMPLE_CHANNELS);
    for output_frame in 0..output_frames {
        let source_position =
            output_frame as f64 * format.sample_rate as f64 / TARGET_SAMPLE_RATE as f64;
        let interpolated = resample_frame_at(
            source_position,
            format.sample_rate,
            read_channels,
            |frame, channel| {
                if frame < 0 || frame as usize >= input_frames {
                    None
                } else {
                    input.get(frame as usize * channels + channel).copied()
                }
            },
        );
        let (left, right) =
            downmix_frame_masked(&interpolated[..read_channels], channel_mask, channels);
        output.push(clamp_sample(left));
        output.push(clamp_sample(right));
    }
    output
}

/// Resampler stateful RC8: fase pecahan dan sampel terakhir
/// dibawa antar-paket WASAPI. Resampler stateless lama mereset
/// fase di setiap batas paket dan membulatkan jumlah frame keluar
/// per paket, sehingga gelombang 44,1 kHz -> 48 kHz mengalami
/// lompatan fase/diskontinuitas berkala = bunyi "kresek-kresek".
/// Di sini posisi sumber kontinu: frame keluar ke-n selalu membaca
/// posisi `n * rate / 48000` dari awal stream, berapa pun ukuran
/// paket masuknya.
#[derive(Debug, Clone)]
pub struct StatefulResampler {
    format: AudioFormat,
    /// WASAPI channel mask, when the device reported one.
    channel_mask: Option<u32>,
    /// Frame sumber yang sudah diterima (termasuk yang tertahan).
    received_frames: u64,
    /// Frame target yang sudah dikeluarkan.
    emitted_frames: u64,
    /// Frame sumber terakhir paket sebelumnya (untuk interpolasi
    /// yang menyeberangi batas paket), per channel sumber.
    last_frame: Vec<f32>,
    /// Sisa frame sumber yang belum terpakai penuh oleh posisi
    /// baca (maksimal beberapa frame), interleaved.
    pending: Vec<f32>,
    /// Indeks frame sumber absolut dari `pending[0]`.
    pending_start: u64,
}

impl StatefulResampler {
    pub fn new(format: AudioFormat) -> Self {
        Self::with_channel_mask(format, None)
    }

    pub fn with_channel_mask(format: AudioFormat, channel_mask: Option<u32>) -> Self {
        Self {
            format,
            channel_mask,
            received_frames: 0,
            emitted_frames: 0,
            last_frame: Vec::new(),
            pending: Vec::new(),
            pending_start: 0,
        }
    }

    pub fn format(&self) -> AudioFormat {
        self.format
    }

    pub fn channel_mask(&self) -> Option<u32> {
        self.channel_mask
    }

    /// Resample satu paket interleaved ke 48 kHz stereo. Paket
    /// kosong menghasilkan keluaran kosong tanpa mengubah fase.
    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if !self.format.is_valid() {
            return Vec::new();
        }
        let channels = self.format.channels as usize;
        let input_frames = input.len() / channels;
        if input_frames == 0 {
            return Vec::new();
        }
        if self.pending.is_empty() {
            self.pending_start = self.received_frames;
        }
        self.pending
            .extend_from_slice(&input[..input_frames * channels]);
        self.received_frames += input_frames as u64;
        // Frame keluar yang posisinya masih di dalam data yang
        // sudah diterima (butuh frame sumber berikutnya untuk
        // interpolasi, kecuali frame terakhir stream).
        let rate = self.format.sample_rate as f64;
        let read_channels = channels.min(MAX_RESAMPLE_CHANNELS);
        let mut output = Vec::new();
        loop {
            let source_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
            // Wait until every source frame this output frame
            // reads has arrived. Downsampling reads a window of
            // source frames, not only the next one.
            let ready = match downsample_last_frame(source_position, self.format.sample_rate) {
                Some(last) => last >= 0 && (last as u64) < self.received_frames,
                None => {
                    let first = source_position.floor();
                    first < self.received_frames as f64
                        && (source_position == first
                            || first as u64 + 1 < self.received_frames)
                }
            };
            if !ready {
                break;
            }
            let interpolated = resample_frame_at(
                source_position,
                self.format.sample_rate,
                read_channels,
                |frame, channel| self.sample_at(frame, channel),
            );
            let (left, right) =
                downmix_frame_masked(&interpolated[..read_channels], self.channel_mask, channels);
            output.push(clamp_sample(left));
            output.push(clamp_sample(right));
            self.emitted_frames += 1;
        }
        // Drop pending frames no later output frame can read.
        // Keep the anti-alias window behind the next position,
        // and keep the last dropped frame as a packet anchor.
        let next_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
        let half_window = (rate / TARGET_SAMPLE_RATE as f64 / 2.0).max(0.5);
        let keep_from = ((next_position - half_window).floor().max(0.0) as u64)
            .min(self.received_frames);
        if keep_from > self.pending_start {
            let drop_frames = (keep_from - self.pending_start) as usize;
            let drop_samples = (drop_frames * channels).min(self.pending.len());
            if drop_samples >= channels {
                self.last_frame = self.pending[drop_samples - channels..drop_samples].to_vec();
            }
            self.pending.drain(..drop_samples);
            self.pending_start = keep_from;
        }
        output
    }

    /// RC10: kuras ekor resample di akhir stream. Frame keluar
    /// yang posisinya masih di dalam data diterima dikeluarkan
    /// dengan frame terakhir ditahan (bukan hilang), lalu state
    /// fase direset agar stream berikutnya mulai bersih.
    pub fn flush(&mut self) -> Vec<f32> {
        if !self.format.is_valid() || self.received_frames == 0 {
            self.reset();
            return Vec::new();
        }
        let channels = self.format.channels as usize;
        let read_channels = channels.min(MAX_RESAMPLE_CHANNELS);
        let rate = self.format.sample_rate as f64;
        let target = ((self.received_frames as f64 * TARGET_SAMPLE_RATE as f64 / rate).round()
            as u64)
            .max(self.emitted_frames);
        let mut output = Vec::new();
        while self.emitted_frames < target {
            let source_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
            // Missing tail frames renormalise the average, so
            // the tail keeps its level and its exact duration.
            let interpolated = resample_frame_at(
                source_position,
                self.format.sample_rate,
                read_channels,
                |frame, channel| self.sample_at(frame, channel),
            );
            let (left, right) =
                downmix_frame_masked(&interpolated[..read_channels], self.channel_mask, channels);
            output.push(clamp_sample(left));
            output.push(clamp_sample(right));
            self.emitted_frames += 1;
        }
        self.reset();
        output
    }

    /// Reset fase/antrean tanpa mengubah format.
    pub fn reset(&mut self) {
        self.received_frames = 0;
        self.emitted_frames = 0;
        self.last_frame.clear();
        self.pending.clear();
        self.pending_start = 0;
    }

    fn sample_at(&self, frame: i64, channel: usize) -> Option<f32> {
        if frame < 0 || frame as u64 >= self.received_frames {
            return None;
        }
        let frame = frame as u64;
        let channels = self.format.channels as usize;
        if frame < self.pending_start {
            // Only the anchor frame survives pruning. Older
            // frames report as missing and renormalise out.
            if frame + 1 == self.pending_start {
                return self.last_frame.get(channel).copied();
            }
            return None;
        }
        let index = (frame - self.pending_start) as usize * channels + channel;
        self.pending.get(index).copied()
    }
}

/// Antrean sampel stereo 48 kHz RC8 untuk thread audio rekaman:
/// sampel hasil mix yang belum terkirim TIDAK dibuang di akhir
/// iterasi 20 ms (bug lama: kelebihan sampel dipotong, kekurangan
/// diisi nol, timeline bergeser = kresek + drift). Pemanggil
/// mendorong mix baru lalu mengambil tepat sejumlah frame yang
/// dibutuhkan timeline; sisa tetap di antrean untuk iterasi
/// berikutnya. Kekurangan nyata (device sunyi) diisi silence.
#[derive(Debug)]
pub struct StereoSampleQueue {
    samples: std::collections::VecDeque<f32>,
    max_frames: usize,
    dropped_frames: u64,
    high_water_frames: usize,
    last_logged_dropped: u64,
}

impl Default for StereoSampleQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl StereoSampleQueue {
    /// Queue cap: two seconds of stereo audio. A stalled
    /// encoder must not grow memory or delay audio without
    /// limit. Past the cap the oldest frames drop, because
    /// stale audio helps no one, and the drop is counted and
    /// logged.
    pub const MAX_QUEUED_FRAMES: usize = TARGET_SAMPLE_RATE as usize * 2;

    pub fn new() -> Self {
        Self::with_max_frames(Self::MAX_QUEUED_FRAMES)
    }

    pub fn with_max_frames(max_frames: usize) -> Self {
        Self {
            samples: std::collections::VecDeque::new(),
            max_frames: max_frames.max(1),
            dropped_frames: 0,
            high_water_frames: 0,
            last_logged_dropped: 0,
        }
    }

    /// Push complete stereo frames. An odd tail sample is not
    /// a frame and is ignored, so channels never shift.
    /// Returns the frames dropped to enforce the cap.
    pub fn push(&mut self, interleaved_stereo: &[f32]) -> usize {
        let complete = interleaved_stereo.len() / 2 * 2;
        self.samples
            .extend(interleaved_stereo[..complete].iter().copied());
        self.enforce_cap(true)
    }

    /// Return frames to the front of the queue after a failed
    /// send to the encoder. The returned frames are the oldest
    /// audio, so a cap overflow here drops the newest frames
    /// at the back instead. Returns the dropped frame count.
    pub fn push_front(&mut self, samples: &[f32]) -> usize {
        let complete = samples.len() / 2 * 2;
        for sample in samples[..complete].iter().rev() {
            self.samples.push_front(*sample);
        }
        self.enforce_cap(false)
    }

    fn enforce_cap(&mut self, drop_oldest: bool) -> usize {
        self.high_water_frames = self.high_water_frames.max(self.queued_frames());
        let excess = self.queued_frames().saturating_sub(self.max_frames);
        if excess == 0 {
            return 0;
        }
        for _ in 0..excess * 2 {
            if drop_oldest {
                self.samples.pop_front();
            } else {
                self.samples.pop_back();
            }
        }
        self.dropped_frames += excess as u64;
        self.log_depth_if_due();
        excess
    }

    /// Log the first drop, then at most once per second of
    /// dropped audio. Depth and high-water mark show how far
    /// the encoder fell behind.
    fn log_depth_if_due(&mut self) {
        let due = self.last_logged_dropped == 0
            || self.dropped_frames - self.last_logged_dropped >= TARGET_SAMPLE_RATE as u64;
        if !due {
            return;
        }
        self.last_logged_dropped = self.dropped_frames;
        #[cfg(not(test))]
        crate::logging::log(&format!(
            "audio queue full: depth {}, high-water {}, dropped {} frames total (cap {})",
            self.queued_frames(),
            self.high_water_frames,
            self.dropped_frames,
            self.max_frames
        ));
    }

    pub fn queued_frames(&self) -> usize {
        self.samples.len() / TARGET_CHANNELS as usize
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }

    pub fn high_water_frames(&self) -> usize {
        self.high_water_frames
    }

    pub fn max_frames(&self) -> usize {
        self.max_frames
    }

    /// Take exactly `frames` stereo frames. A short queue is
    /// padded with silence, so the timeline duration stays
    /// exact.
    pub fn take_frames(&mut self, frames: usize) -> Vec<f32> {
        let wanted = frames.saturating_mul(TARGET_CHANNELS as usize);
        let mut output = vec![0.0; wanted];
        let available = wanted.min(self.samples.len());
        for slot in output.iter_mut().take(available) {
            *slot = self.samples.pop_front().unwrap_or(0.0);
        }
        output
    }
}

pub fn silence_frames(frames: usize) -> Vec<f32> {
    vec![0.0; frames * TARGET_CHANNELS as usize]
}

pub fn silence_for_duration_ms(duration_ms: u64) -> Vec<f32> {
    silence_frames(duration_ms_to_frames(duration_ms, TARGET_SAMPLE_RATE))
}

/// Pads with silence or truncates to an exact stereo frame count.
///
/// The encoder thread uses this when a WASAPI device disappears mid-buffer:
/// timeline duration is preserved even though the source produced no samples.
pub fn fit_stereo_frames(input: &[f32], frames: usize) -> Vec<f32> {
    let wanted = frames * TARGET_CHANNELS as usize;
    let mut output = vec![0.0; wanted];
    let copied = wanted.min(input.len());
    output[..copied].copy_from_slice(&input[..copied]);
    for sample in &mut output {
        *sample = clamp_sample(*sample);
    }
    output
}

pub fn duration_ms_to_frames(duration_ms: u64, sample_rate: u32) -> usize {
    if sample_rate == 0 {
        return 0;
    }
    ((duration_ms as u128 * sample_rate as u128 + 500) / 1_000) as usize
}

pub fn frames_to_duration_ms(frames: usize, sample_rate: u32) -> u64 {
    if sample_rate == 0 {
        return 0;
    }
    ((frames as u128 * 1_000 + (sample_rate as u128 / 2)) / sample_rate as u128) as u64
}

pub fn frames_to_hns(frames: usize, sample_rate: u32) -> i64 {
    if sample_rate == 0 {
        return 0;
    }
    ((frames as i128 * HNS_PER_SECOND as i128) / sample_rate as i128) as i64
}

pub fn hns_to_frames(duration_hns: i64, sample_rate: u32) -> usize {
    if duration_hns <= 0 || sample_rate == 0 {
        return 0;
    }
    ((duration_hns as i128 * sample_rate as i128) / HNS_PER_SECOND as i128) as usize
}

pub fn timestamp_hns_for_frame(start_hns: i64, frame_index: usize, sample_rate: u32) -> i64 {
    start_hns.saturating_add(frames_to_hns(frame_index, sample_rate))
}

/// Number of whole frames between two monotonic timestamps. Negative or
/// backwards intervals return zero rather than wrapping.
pub fn frames_between_hns(start_hns: i64, end_hns: i64, sample_rate: u32) -> usize {
    hns_to_frames(end_hns.saturating_sub(start_hns), sample_rate)
}

/// Batas pengisian silence sekali jalan (10 detik). Gap lebih besar dari
/// ini dianggap timestamp rusak/pause yang tidak dilaporkan; writer mengisi
/// sampai batas ini lalu melanjutkan, bukan menulis silence berjam-jam.
pub const MAX_SILENCE_FILL_FRAMES: usize = TARGET_SAMPLE_RATE as usize * 10;

/// Timestamp kanonis untuk posisi frame audio: `frame * 10.000.000 / 48.000`
/// integer eksak, tanpa drift. Frame 48.000 tepat 1 detik.
pub fn canonical_audio_timestamp_hns(total_frames: u64) -> i64 {
    (total_frames as i128 * HNS_PER_SECOND as i128 / TARGET_SAMPLE_RATE as i128) as i64
}

/// Durasi eksak sample audio yang mulai di `start_frame`.
pub fn audio_sample_duration_hns(start_frame: u64, frames: usize) -> i64 {
    canonical_audio_timestamp_hns(start_frame + frames as u64)
        - canonical_audio_timestamp_hns(start_frame)
}

/// Jumlah frame silence yang harus ditulis sebelum sample berikutnya agar
/// timeline audio sinkron dengan timestamp yang diminta pemanggil.
/// Timestamp yang mundur/tumpang tindih menghasilkan 0 (sample digeser ke
/// akhir media yang sudah ditulis, tidak pernah mundur). Gap dibatasi
/// [`MAX_SILENCE_FILL_FRAMES`].
pub fn silence_frames_before(supplied_timestamp_hns: i64, written_frames: u64) -> usize {
    if supplied_timestamp_hns <= 0 {
        return 0;
    }
    // Frame tujuan dari timestamp: pembulatan terdekat.
    let target_frame = ((supplied_timestamp_hns as i128 * TARGET_SAMPLE_RATE as i128
        + (HNS_PER_SECOND as i128 / 2))
        / HNS_PER_SECOND as i128) as u64;
    target_frame
        .saturating_sub(written_frames)
        .min(MAX_SILENCE_FILL_FRAMES as u64) as usize
}

/// Format sample WASAPI yang benar-benar dapat didecode. Format lain harus
/// membuat device dianggap tidak tersedia (writer mengisi silence), bukan
/// menghasilkan stream setengah rusak/sunyi tanpa penjelasan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PcmSampleFormat {
    IeeeFloat32,
    Pcm16,
    Pcm24,
    Pcm32,
}

impl PcmSampleFormat {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            Self::IeeeFloat32 | Self::Pcm32 => 4,
            Self::Pcm16 => 2,
            Self::Pcm24 => 3,
        }
    }
}

/// Klasifikasi format dari `WAVEFORMATEX`/`WAVEFORMATEXTENSIBLE`.
///
/// `format_tag`: 1 = PCM, 3 = IEEE float, 0xFFFE = extensible (tag asli ada
/// di `subformat_tag`, yaitu `Data1` GUID SubFormat). `container_bits`
/// adalah `wBitsPerSample`; untuk extensible, `valid_bits` adalah
/// `wValidBitsPerSample` (mis. 24 bit valid dalam kontainer 32 bit tetap
/// didecode sebagai PCM32 karena bit valid rata kiri).
pub fn classify_wasapi_format(
    format_tag: u16,
    subformat_tag: Option<u32>,
    container_bits: u16,
    valid_bits: u16,
) -> Option<PcmSampleFormat> {
    let effective_tag = if format_tag == 0xFFFE {
        subformat_tag?
    } else {
        format_tag as u32
    };
    let _ = valid_bits;
    match (effective_tag, container_bits) {
        (3, 32) => Some(PcmSampleFormat::IeeeFloat32),
        (1, 16) => Some(PcmSampleFormat::Pcm16),
        (1, 24) => Some(PcmSampleFormat::Pcm24),
        (1, 32) => Some(PcmSampleFormat::Pcm32),
        _ => None,
    }
}

/// Decode byte interleaved WASAPI menjadi f32 -1.0..=1.0 dengan pemeriksaan
/// batas penuh. Mengembalikan `None` bila `block_align` tidak cukup untuk
/// semua channel atau buffer terpotong; tidak pernah panic dan tidak pernah
/// membaca melewati buffer. Nilai float non-finite menjadi 0.
pub fn decode_pcm_bytes_to_f32(
    bytes: &[u8],
    format: PcmSampleFormat,
    channels: u16,
    block_align: u16,
) -> Option<Vec<f32>> {
    if channels == 0 {
        return None;
    }
    let channels = channels as usize;
    let sample_bytes = format.bytes_per_sample();
    let block_align = block_align as usize;
    // RC10: block_align harus persis channels*sample_bytes;
    // padding tak dikenal berarti layout frame tidak dapat
    // dipercaya (offset channel berikutnya bisa bergeser).
    if block_align != channels * sample_bytes {
        return None;
    }
    let frames = bytes.len() / block_align;
    let mut output = Vec::with_capacity(frames * channels);
    for frame in 0..frames {
        for channel in 0..channels {
            let offset = frame * block_align + channel * sample_bytes;
            let sample_bytes_slice = bytes.get(offset..offset + sample_bytes)?;
            let value = match format {
                PcmSampleFormat::IeeeFloat32 => {
                    clamp_sample(f32::from_le_bytes(sample_bytes_slice.try_into().ok()?))
                }
                PcmSampleFormat::Pcm16 => {
                    i16::from_le_bytes(sample_bytes_slice.try_into().ok()?) as f32 / 32_768.0
                }
                PcmSampleFormat::Pcm24 => {
                    let raw = i32::from_le_bytes([
                        sample_bytes_slice[0],
                        sample_bytes_slice[1],
                        sample_bytes_slice[2],
                        if sample_bytes_slice[2] & 0x80 != 0 {
                            0xFF
                        } else {
                            0
                        },
                    ]);
                    raw as f32 / 8_388_608.0
                }
                PcmSampleFormat::Pcm32 => {
                    i32::from_le_bytes(sample_bytes_slice.try_into().ok()?) as f32 / 2_147_483_648.0
                }
            };
            output.push(clamp_sample(value));
        }
    }
    Some(output)
}

/// Hasil baca WASAPI beserta status paket, agar pemanggil/log dapat
/// membedakan "sunyi" (loopback tanpa suara), diskontinuitas device, dan
/// benar-benar tidak ada paket. Timeline tetap dijaga pemanggil/writer
/// dengan silence; status ini tidak mengubah sample.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AudioRead {
    /// Sample ternormalisasi 48 kHz stereo f32.
    pub samples: Vec<f32>,
    pub packets: u32,
    pub silent_packets: u32,
    pub discontinuities: u32,
    pub timestamp_errors: u32,
}

/// WASAPI speaker position bits (`dwChannelMask`), in stream
/// order. The mask names each channel, so the downmix does not
/// have to guess the layout from the channel count alone.
pub mod speaker {
    pub const FRONT_LEFT: u32 = 1 << 0;
    pub const FRONT_RIGHT: u32 = 1 << 1;
    pub const FRONT_CENTER: u32 = 1 << 2;
    pub const LOW_FREQUENCY: u32 = 1 << 3;
    pub const BACK_LEFT: u32 = 1 << 4;
    pub const BACK_RIGHT: u32 = 1 << 5;
    pub const FRONT_LEFT_OF_CENTER: u32 = 1 << 6;
    pub const FRONT_RIGHT_OF_CENTER: u32 = 1 << 7;
    pub const BACK_CENTER: u32 = 1 << 8;
    pub const SIDE_LEFT: u32 = 1 << 9;
    pub const SIDE_RIGHT: u32 = 1 << 10;
    pub const TOP_CENTER: u32 = 1 << 11;
    pub const TOP_FRONT_LEFT: u32 = 1 << 12;
    pub const TOP_FRONT_CENTER: u32 = 1 << 13;
    pub const TOP_FRONT_RIGHT: u32 = 1 << 14;
    pub const TOP_BACK_LEFT: u32 = 1 << 15;
    pub const TOP_BACK_CENTER: u32 = 1 << 16;
    pub const TOP_BACK_RIGHT: u32 = 1 << 17;
}

/// Stereo coefficients for one speaker position, ITU-R BS.775
/// style: front channels at full level, center, back, and side
/// channels at -3 dB (0.707) into their ear, center and back
/// center into both ears, height channels at -6 dB (0.5), and
/// the LFE channel dropped. Bass management is not the job of
/// a screen recorder.
fn speaker_coefficients(position: u32) -> (f32, f32) {
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    match position {
        speaker::FRONT_LEFT => (1.0, 0.0),
        speaker::FRONT_RIGHT => (0.0, 1.0),
        speaker::FRONT_CENTER | speaker::BACK_CENTER => (SIDE, SIDE),
        speaker::BACK_LEFT | speaker::SIDE_LEFT | speaker::FRONT_LEFT_OF_CENTER => (SIDE, 0.0),
        speaker::BACK_RIGHT | speaker::SIDE_RIGHT | speaker::FRONT_RIGHT_OF_CENTER => (0.0, SIDE),
        speaker::TOP_CENTER | speaker::TOP_FRONT_CENTER | speaker::TOP_BACK_CENTER => (0.5, 0.5),
        speaker::TOP_FRONT_LEFT | speaker::TOP_BACK_LEFT => (0.5, 0.0),
        speaker::TOP_FRONT_RIGHT | speaker::TOP_BACK_RIGHT => (0.0, 0.5),
        _ => (0.0, 0.0),
    }
}

fn downmix_positions(frame: &[f32], positions: &[u32]) -> (f32, f32) {
    let clean = |index: usize| {
        let value = frame.get(index).copied().unwrap_or(0.0);
        if value.is_finite() {
            value
        } else {
            0.0
        }
    };
    if positions.len() == 1 {
        let value = clean(0);
        return (value, value);
    }
    if positions == [speaker::FRONT_LEFT, speaker::FRONT_RIGHT] {
        return (clean(0), clean(1));
    }
    const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
    let (mut left, mut right) = (0.0f32, 0.0f32);
    let (mut folded_left, mut folded_right) = (0.0f32, 0.0f32);
    for (index, position) in positions.iter().enumerate() {
        let (left_coeff, right_coeff) = speaker_coefficients(*position);
        let value = clean(index);
        left += value * left_coeff;
        right += value * right_coeff;
        // Count folded channels per ear. 5.0 and 5.1 fold the
        // same center and back channels into each ear, so both
        // use the same normalisation. The old count treated
        // 5.0 as one folded channel and made it too loud.
        if *position != speaker::FRONT_LEFT && left_coeff > 0.0 {
            folded_left += 1.0;
        }
        if *position != speaker::FRONT_RIGHT && right_coeff > 0.0 {
            folded_right += 1.0;
        }
    }
    // Soft normalisation: the divisor grows with the folded
    // channel count, so full 7.1 is not three times louder
    // than stereo, and center-only dialogue stays clear at
    // about 0.41 per ear in 5.1. The soft limiter is the last
    // guard when every channel is loud at once.
    let active_left = 1.0 + 0.5 * SIDE * folded_left;
    let active_right = 1.0 + 0.5 * SIDE * folded_right;
    (
        soft_limit(left / active_left),
        soft_limit(right / active_right),
    )
}

/// Standard channel order for a channel count, used when the
/// device reports no usable channel mask: 3 = 2.1, 4 = quad,
/// 5 = 5.0, 6 = 5.1, 7 = 6.1 (back center last), 8 = 7.1.
/// Counts above 8 without a mask use the first eight channels.
fn standard_positions(channels: usize) -> &'static [u32] {
    use speaker::*;
    match channels {
        0 => &[],
        1 => &[FRONT_CENTER],
        2 => &[FRONT_LEFT, FRONT_RIGHT],
        3 => &[FRONT_LEFT, FRONT_RIGHT, LOW_FREQUENCY],
        4 => &[FRONT_LEFT, FRONT_RIGHT, BACK_LEFT, BACK_RIGHT],
        5 => &[
            FRONT_LEFT,
            FRONT_RIGHT,
            FRONT_CENTER,
            BACK_LEFT,
            BACK_RIGHT,
        ],
        6 => &[
            FRONT_LEFT,
            FRONT_RIGHT,
            FRONT_CENTER,
            LOW_FREQUENCY,
            BACK_LEFT,
            BACK_RIGHT,
        ],
        7 => &[
            FRONT_LEFT,
            FRONT_RIGHT,
            FRONT_CENTER,
            LOW_FREQUENCY,
            BACK_LEFT,
            BACK_RIGHT,
            BACK_CENTER,
        ],
        _ => &[
            FRONT_LEFT,
            FRONT_RIGHT,
            FRONT_CENTER,
            LOW_FREQUENCY,
            BACK_LEFT,
            BACK_RIGHT,
            SIDE_LEFT,
            SIDE_RIGHT,
        ],
    }
}

pub fn downmix_frame_to_stereo(frame: &[f32]) -> (f32, f32) {
    downmix_positions(frame, standard_positions(frame.len()))
}

/// Downmix with a WASAPI channel mask. The mask is used only
/// when its bit count matches the total channel count and the
/// whole frame is present. Otherwise the standard order for
/// the frame length applies, so a wrong mask cannot shift
/// channels.
pub fn downmix_frame_masked(
    frame: &[f32],
    channel_mask: Option<u32>,
    total_channels: usize,
) -> (f32, f32) {
    if let Some(mask) = channel_mask {
        if mask != 0
            && mask.count_ones() as usize == total_channels
            && frame.len() == total_channels
        {
            let positions: Vec<u32> = (0..18)
                .map(|bit| 1u32 << bit)
                .filter(|position| mask & position != 0)
                .collect();
            if positions.len() == total_channels {
                return downmix_positions(frame, &positions);
            }
        }
    }
    downmix_frame_to_stereo(frame)
}

/// Light microphone AGC.
///
/// The gate uses RMS level, peak level, and crest factor
/// together. Hiss with a peak just above the old peak gate
/// has low RMS and gets no boost. A single click has a high
/// crest factor and does not hold the envelope. Speech opens
/// the gate and starts a 200 ms hangover, so short gaps
/// between words do not pump the gain.
///
/// All time constants use the block duration in frames at
/// 48 kHz. Packet size cannot change the behaviour. Gain
/// ramps across each block, so a gain change cannot click.
///
/// The AGC is linear. It never soft-limits. The mixer applies
/// the one soft limiter to the summed signal, so the result
/// depends on total gain, not on the slider position.
///
/// Total gain, slider times AGC, never passes 3.0. A slider
/// above the limit makes the AGC gain drop below 1.0 to hold
/// the total. Loud speech also attenuates, down to 0.25.
/// A low slider stays low: the AGC does not undo the user
/// volume choice to reach its target.
#[derive(Debug, Clone)]
pub struct MicAgc {
    /// Smoothed RMS level of gated speech.
    envelope_rms: f32,
    gain: f32,
    /// Desired gain held through the hangover.
    held_desired: f32,
    hangover_frames: u64,
}

impl Default for MicAgc {
    fn default() -> Self {
        Self::new()
    }
}

impl MicAgc {
    /// Target speech RMS, about -18 dBFS. Speech peaks sit
    /// well above the RMS level, and the mixer limiter is
    /// the final guard.
    pub const TARGET_RMS: f32 = 0.12;
    /// RMS noise gate, -40 dBFS. Sustained hiss below this
    /// RMS level gets no boost, whatever its peak.
    pub const NOISE_GATE: f32 = 0.01;
    /// Peak noise gate. A steady tone or hum below this peak
    /// is not speech, even when its RMS passes the RMS gate.
    pub const PEAK_GATE: f32 = 0.02;
    /// Largest peak-to-RMS ratio that still counts as speech.
    /// A click in one block sits far above this ratio.
    pub const MAX_CREST_FACTOR: f32 = 10.0;
    /// Total gain limit, slider times AGC.
    pub const MAX_TOTAL_GAIN: f32 = MAX_SOURCE_GAIN;
    /// Lowest AGC gain for loud speech.
    pub const MIN_GAIN: f32 = 0.25;
    /// Gate hangover after speech, in milliseconds.
    pub const HANGOVER_MS: u64 = 200;

    pub fn new() -> Self {
        Self {
            envelope_rms: 0.0,
            gain: 1.0,
            held_desired: 1.0,
            hangover_frames: 0,
        }
    }

    pub fn current_gain(&self) -> f32 {
        self.gain
    }

    /// Reset envelope, hangover, and gain. Callers that mute
    /// the microphone can reset instead of leaving stale gain
    /// for the next unmute.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Smoothing coefficient for one block of `frames` frames
    /// and time constant `tau_ms`. Time-based, never per
    /// packet.
    fn coefficient(frames: usize, tau_ms: f32) -> f32 {
        let seconds = frames as f32 / TARGET_SAMPLE_RATE as f32;
        1.0 - (-seconds / (tau_ms / 1_000.0)).exp()
    }

    /// Process one interleaved stereo block in place.
    /// `user_gain` is the slider gain. Returns the AGC gain at
    /// the end of the block. Non-finite samples become
    /// silence before any level is measured.
    pub fn process(&mut self, samples: &mut [f32], user_gain: f32) -> f32 {
        let frames = samples.len().div_ceil(2);
        if frames == 0 {
            return self.gain;
        }
        for sample in samples.iter_mut() {
            if !sample.is_finite() {
                *sample = 0.0;
            }
        }
        if !user_gain.is_finite() || user_gain <= 0.0 {
            // Muted or invalid slider: let the state decay by
            // the block duration. Samples stay untouched apart
            // from the non-finite cleanup above. The mixer
            // applies the mute.
            self.decay(frames);
            return self.gain;
        }
        let peak = samples
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()))
            .min(1.0);
        let mean_square =
            samples.iter().map(|sample| sample * sample).sum::<f32>() / samples.len() as f32;
        let rms = mean_square.sqrt().min(1.0);
        // The AGC gain may go below 1.0. That is the only way
        // to hold the total limit when the slider alone passes
        // it, and it also tames loud speech.
        let max_agc = (Self::MAX_TOTAL_GAIN / user_gain).min(Self::MAX_TOTAL_GAIN);
        let min_agc = Self::MIN_GAIN.min(max_agc);
        // A sudden slider jump must not leave the ramp start
        // above the total limit for one block.
        self.gain = self.gain.clamp(min_agc, max_agc);
        let speech = rms >= Self::NOISE_GATE
            && peak >= Self::PEAK_GATE
            && peak <= rms * Self::MAX_CREST_FACTOR;
        let desired = if speech {
            let tau_ms = if rms > self.envelope_rms { 30.0 } else { 300.0 };
            let coeff = Self::coefficient(frames, tau_ms);
            self.envelope_rms += (rms - self.envelope_rms) * coeff;
            self.hangover_frames =
                Self::HANGOVER_MS * TARGET_SAMPLE_RATE as u64 / 1_000;
            self.held_desired =
                (Self::TARGET_RMS / self.envelope_rms.max(f32::EPSILON)).clamp(min_agc, max_agc);
            self.held_desired
        } else if self.hangover_frames > 0 {
            self.hangover_frames = self.hangover_frames.saturating_sub(frames as u64);
            self.envelope_rms *= 1.0 - Self::coefficient(frames, 300.0);
            self.held_desired.clamp(min_agc, max_agc)
        } else {
            self.envelope_rms *= 1.0 - Self::coefficient(frames, 300.0);
            // Gate closed: unity, or less when the slider alone
            // passes the total limit.
            1.0f32.min(max_agc)
        };
        // Rise slowly against pumping. Fall fast against a
        // sudden loud sound. Release to unity after the gate
        // closes at a medium rate, so the noise floor does
        // not step down between sentences.
        let tau_ms = if desired > self.gain {
            350.0
        } else if speech {
            50.0
        } else {
            250.0
        };
        let start_gain = self.gain;
        let coeff = Self::coefficient(frames, tau_ms);
        self.gain += (desired - self.gain) * coeff;
        self.gain = self.gain.clamp(min_agc, max_agc);
        // Linear gain only, ramped per frame. The mixer owns
        // the single soft limiter.
        for (index, sample) in samples.iter_mut().enumerate() {
            let frame = index / 2;
            let step = (frame + 1) as f32 / frames as f32;
            *sample *= start_gain + (self.gain - start_gain) * step;
        }
        self.gain
    }

    fn decay(&mut self, frames: usize) {
        self.hangover_frames = self.hangover_frames.saturating_sub(frames as u64);
        self.envelope_rms *= 1.0 - Self::coefficient(frames, 300.0);
        let coeff = Self::coefficient(frames, 250.0);
        self.gain += (1.0 - self.gain) * coeff;
        self.held_desired = 1.0;
    }
}

/// Time-stretch stereo pitch-preserving sederhana (OLA Hann)
/// untuk export native kecepatan 0,5x-2x tanpa FFmpeg.
///
/// Jendela 2048 frame, hop sintesis 512, hop analisis
/// 512*kecepatan. Tanpa pencarian WSOLA hasilnya sedikit
/// "phasiness" pada musik, tetapi pitch suara manusia tetap —
/// jauh lebih baik daripada resample yang mengubah pitch.
/// Streaming: `push` frame masuk, ambil frame keluar yang siap;
/// `finish` menguras sisa. Kecepatan 1,0 adalah pass-through
/// persis (tidak mengubah satu sampel pun).
#[derive(Debug, Clone)]
pub struct StereoTimeStretch {
    speed: f64,
    input: std::collections::VecDeque<f32>,
    /// Posisi analisis absolut (frame) di dalam `input` yang
    /// belum dibuang; input[0] adalah frame `input_start`.
    input_start: u64,
    analysis_pos: f64,
    received_frames: u64,
    output: std::collections::VecDeque<f32>,
    overlap: Vec<f32>,
    emitted_frames: u64,
    /// RC11 B08-N1: kompensasi keselarasan pusat jendela OLA.
    /// Pusat jendela analisis ke-j jatuh di keluaran j*HOP+W/2,
    /// padahal pemetaan idealnya (start_j+W/2)/speed =
    /// j*HOP + W/(2*speed). Selisihnya W/2*(1-1/speed) frame:
    /// di 0,5x onset tiba ~21 ms TERLALU AWAL sehingga keluaran
    /// wajib DITUNDA (pad sunyi), bukan dibuang — kompensasi
    /// RC10 yang membuang 1920/speed frame justru menggeser
    /// onset 80-110 ms lebih awal lagi. Di >1x onset terlambat
    /// W/2*(1-1/speed) frame dan sejumlah itu dibuang.
    pad_remaining: u64,
    skip_remaining: u64,
    /// Natural continuation of the last analysis segment, the
    /// target for the next WSOLA search. Length is
    /// `COMPARE_FRAMES` stereo frames.
    wsola_target: Vec<f32>,
    /// True after `finish`. Later input is ignored until
    /// `reset`, so a new segment cannot corrupt alignment.
    finished: bool,
}

impl StereoTimeStretch {
    pub const WINDOW: usize = 2048;
    pub const HOP: usize = 512;
    /// WSOLA search range on each side of the nominal frame.
    pub const SEARCH_FRAMES: i64 = 128;
    /// Frames compared for each WSOLA candidate.
    pub const COMPARE_FRAMES: usize = 512;

    pub fn new(speed: f64) -> Self {
        let speed = if speed.is_finite() && speed > 0.0 {
            speed.clamp(0.25, 4.0)
        } else {
            1.0
        };
        let shift = Self::alignment_shift_frames(speed);
        let pad = shift.max(0) as u64;
        let skip = (-shift).max(0) as u64;
        Self {
            speed,
            input: std::collections::VecDeque::new(),
            input_start: 0,
            analysis_pos: 0.0,
            received_frames: 0,
            output: std::collections::VecDeque::new(),
            overlap: vec![0.0; Self::WINDOW * 2],
            emitted_frames: 0,
            pad_remaining: pad,
            skip_remaining: skip,
            wsola_target: Vec::new(),
            finished: false,
        }
    }

    /// Pergeseran keselarasan keluaran (frame): positif berarti
    /// keluaran ditunda dengan sunyi (speed < 1), negatif berarti
    /// frame awal dibuang (speed > 1). Lihat `pad_remaining`.
    pub fn alignment_shift_frames(speed: f64) -> i64 {
        if !speed.is_finite() || speed <= 0.0 || (speed - 1.0).abs() < f64::EPSILON {
            return 0;
        }
        ((Self::WINDOW as f64 / 2.0) * (1.0 / speed - 1.0)).round() as i64
    }

    /// Kompensasi keselarasan untuk kecepatan instance ini.
    pub fn lag_frames(&self) -> i64 {
        Self::alignment_shift_frames(self.speed)
    }

    /// RC10: reset penuh per segmen split (flush state lama
    /// tidak boleh bocor ke segmen berikutnya) + arm kompensasi
    /// lag untuk segmen baru.
    pub fn reset(&mut self) {
        self.input.clear();
        self.input_start = 0;
        self.analysis_pos = 0.0;
        self.received_frames = 0;
        self.output.clear();
        self.overlap.iter_mut().for_each(|value| *value = 0.0);
        self.emitted_frames = 0;
        let shift = self.lag_frames();
        self.pad_remaining = shift.max(0) as u64;
        self.skip_remaining = (-shift).max(0) as u64;
        self.wsola_target.clear();
        self.finished = false;
    }

    pub fn is_finished(&self) -> bool {
        self.finished
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    /// Push input frames. Input after `finish` is ignored
    /// until `reset`. Accepting it would mix two segments and
    /// break the duration and alignment of both.
    pub fn push(&mut self, interleaved_stereo: &[f32]) {
        if self.finished {
            return;
        }
        let frames = interleaved_stereo.len() / 2;
        if (self.speed - 1.0).abs() < f64::EPSILON {
            self.output
                .extend(interleaved_stereo[..frames * 2].iter().copied());
            self.received_frames += frames as u64;
            self.emitted_frames += frames as u64;
            return;
        }
        self.input
            .extend(interleaved_stereo[..frames * 2].iter().copied());
        self.received_frames += frames as u64;
        self.render(false);
    }

    /// Drain all remaining output. A second call does
    /// nothing. Call `reset` before the next segment.
    pub fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if (self.speed - 1.0).abs() >= f64::EPSILON {
            self.render(true);
            // Sisa overlap sesudah hop terakhir tetap bagian
            // dari ekor suara; keluarkan sampai target durasi.
            // Total terkirim = pad + (emitted - skip) harus sama
            // dengan received/speed agar durasi segmen persis.
            let shift = self.lag_frames();
            let target =
                ((self.received_frames as f64 / self.speed).round() as i64 - shift).max(0) as u64;
            // Flush render dapat melewati target (smear jendela
            // sesudah akhir segmen); pangkas ekor antrean agar
            // durasi terkirim persis received/speed. Kelebihan
            // hanya lahir di flush ini, belum terkirim pemanggil.
            if self.emitted_frames > target {
                let excess = ((self.emitted_frames - target) as usize).min(self.output.len() / 2);
                let keep = self.output.len() - excess * 2;
                self.output.truncate(keep);
                self.emitted_frames -= excess as u64;
            }
            while self.emitted_frames < target {
                let take = ((target - self.emitted_frames) as usize).min(Self::HOP);
                for frame in 0..take {
                    self.output.push_back(clamp_sample(self.overlap[frame * 2]));
                    self.output
                        .push_back(clamp_sample(self.overlap[frame * 2 + 1]));
                }
                self.overlap.drain(..take * 2);
                self.overlap.resize(Self::WINDOW * 2, 0.0);
                self.emitted_frames += take as u64;
            }
        }
    }

    pub fn take_output(&mut self) -> Vec<f32> {
        // RC11 B08-N1: terapkan kompensasi keselarasan pusat
        // jendela — pad sunyi di speed < 1 (onset OLA tiba awal),
        // buang frame awal di speed > 1 (onset tiba terlambat).
        if self.skip_remaining > 0 {
            let skip = (self.skip_remaining as usize).min(self.output.len() / 2);
            self.output.drain(..skip * 2);
            self.skip_remaining -= skip as u64;
        }
        let mut out = Vec::new();
        if self.pad_remaining > 0 {
            out.resize(self.pad_remaining as usize * 2, 0.0);
            self.pad_remaining = 0;
        }
        out.extend(self.output.drain(..));
        out
    }

    /// Frames `take_output` will return now: queued output,
    /// plus the silence pad, minus frames still to skip for
    /// alignment.
    pub fn queued_output_frames(&self) -> usize {
        let deliverable = (self.output.len() / 2).saturating_sub(self.skip_remaining as usize);
        deliverable + self.pad_remaining as usize
    }

    fn wsola_search(&self, nominal: i64, available_end: u64) -> u64 {
        // Candidates run from nominal - SEARCH_FRAMES to
        // nominal + SEARCH_FRAMES. Pruning keeps the frames
        // before the nominal position, so the negative half
        // of the range really exists.
        let low = (nominal - Self::SEARCH_FRAMES).max(self.input_start as i64).max(0);
        let high = (nominal + Self::SEARCH_FRAMES)
            .min((available_end as i64 - Self::WINDOW as i64).max(nominal));
        if high <= low {
            return nominal.max(0) as u64;
        }
        // Target: kontinuasi alami segmen analisis sebelumnya
        // (input[start_prev + HOP .. +COMPARE]) — kandidat yang
        // paling mirip dengannya selaras fase dengan gelombang
        // asli, sehingga overlap-add tidak saling membatalkan.
        let mut best = nominal;
        let mut best_score = f32::MIN;
        let mut candidate = low;
        while candidate <= high {
            let base = (candidate as u64 - self.input_start) as usize * 2;
            let mut score = 0.0f32;
            let mut energy = 0.0f32;
            for frame in 0..Self::COMPARE_FRAMES {
                let target_l = self.wsola_target.get(frame * 2).copied().unwrap_or(0.0);
                let target_r = self.wsola_target.get(frame * 2 + 1).copied().unwrap_or(0.0);
                let cand_l = self.input.get(base + frame * 2).copied().unwrap_or(0.0);
                let cand_r = self.input.get(base + frame * 2 + 1).copied().unwrap_or(0.0);
                score += target_l * cand_l + target_r * cand_r;
                energy += cand_l * cand_l + cand_r * cand_r;
            }
            let normalized = score / (energy.sqrt() + 1e-9);
            if normalized > best_score {
                best_score = normalized;
                best = candidate;
            }
            candidate += 1;
        }
        best.max(0) as u64
    }

    fn render(&mut self, flush: bool) {
        loop {
            let nominal = self.analysis_pos.floor() as i64;
            let available_end = self.input_start + (self.input.len() / 2) as u64;
            // Wait for the full search range plus one window,
            // so candidates on both sides of nominal exist.
            let needed_end = nominal.max(0) as u64
                + Self::SEARCH_FRAMES as u64
                + Self::WINDOW as u64;
            if nominal < 0 || (needed_end > available_end && !flush) {
                break;
            }
            if nominal as u64 >= self.received_frames {
                break;
            }
            // WSOLA search: pick the analysis offset near the
            // nominal frame that best matches the natural
            // continuation of the last segment. Plain OLA
            // cancels phase. The search covers plus and minus
            // SEARCH_FRAMES (128) and compares COMPARE_FRAMES
            // (512) frames per candidate.
            let start = if self.wsola_target.is_empty() || flush {
                nominal as u64
            } else {
                self.wsola_search(nominal, available_end)
            };
            // Tambahkan jendela Hann ke akumulator overlap.
            for frame in 0..Self::WINDOW {
                let source = start + frame as u64;
                let (left, right) = if source >= self.input_start && source < available_end {
                    let index = (source - self.input_start) as usize * 2;
                    (self.input[index], self.input[index + 1])
                } else {
                    (0.0, 0.0)
                };
                let phase = frame as f32 / Self::WINDOW as f32;
                let window = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * phase).cos();
                // RC10 fix +2,5 dB: empat jendela Hann periodik
                // pada hop W/4 berjumlah 2,0 (bukan 1,5), jadi
                // pembagi wajib 2,0 agar RMS asli dipertahankan
                // dan puncak tidak terpotong clamp_sample.
                let scale = window / 2.0;
                self.overlap[frame * 2] += left * scale;
                self.overlap[frame * 2 + 1] += right * scale;
            }
            // Simpan kontinuasi alami untuk pencarian berikutnya.
            self.wsola_target.clear();
            for frame in 0..Self::COMPARE_FRAMES {
                let source = start + Self::HOP as u64 + frame as u64;
                let (left, right) = if source >= self.input_start && source < available_end {
                    let index = (source - self.input_start) as usize * 2;
                    (self.input[index], self.input[index + 1])
                } else {
                    (0.0, 0.0)
                };
                self.wsola_target.push(left);
                self.wsola_target.push(right);
            }
            for frame in 0..Self::HOP {
                self.output.push_back(clamp_sample(self.overlap[frame * 2]));
                self.output
                    .push_back(clamp_sample(self.overlap[frame * 2 + 1]));
            }
            self.overlap.drain(..Self::HOP * 2);
            self.overlap.resize(Self::WINDOW * 2, 0.0);
            self.emitted_frames += Self::HOP as u64;
            // RC11: posisi nominal maju tepat HOP*speed dari
            // nominal, BUKAN dari start terpilih pencarian WSOLA;
            // offset fase terpilih tidak boleh terakumulasi
            // menjadi drift sinkronisasi antar-segmen.
            self.analysis_pos = nominal as f64 + Self::HOP as f64 * self.speed;
            // Drop input behind the analysis position, but
            // keep SEARCH_FRAMES before it. Dropping up to the
            // position made every negative WSOLA candidate
            // impossible and halved the search range.
            let keep_from = (self.analysis_pos.floor() as u64)
                .saturating_sub(Self::SEARCH_FRAMES as u64)
                .min(available_end);
            if keep_from > self.input_start {
                let drop = ((keep_from - self.input_start) as usize * 2).min(self.input.len());
                self.input.drain(..drop);
                self.input_start = keep_from;
            }
            if flush && self.analysis_pos >= self.received_frames as f64 {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pcm_conversion_round_trips_and_clamps() {
        assert_eq!(i16_to_f32(0), 0.0);
        assert_eq!(i16_to_f32(-32_768), -1.0);
        assert_eq!(f32_to_i16(1.0), 32_767);
        assert_eq!(f32_to_i16(9.0), 32_767);
        assert_eq!(f32_to_i16(-9.0), -32_767);
        assert_eq!(f32_to_i16(f32::NAN), 0);
        assert_eq!(
            f32_slice_to_i16(&i16_slice_to_f32(&[-32_768, 0, 16_384])),
            vec![-32_767, 0, 16_384]
        );
    }

    #[test]
    fn mix_applies_gain_mute_and_silence_fallback() {
        let mixed = mix_system_and_microphone(
            Some(&[0.5, -0.5, 0.25, 0.25]),
            Some(&[0.5, 0.5]),
            SourceSettings::new(1.0, false),
            SourceSettings::new(0.5, false),
        );
        assert_eq!(mixed, vec![0.75, -0.25, 0.25, 0.25]);

        let muted = mix_system_and_microphone(
            Some(&[0.5, 0.5]),
            None,
            SourceSettings::MUTED,
            SourceSettings::UNITY,
        );
        assert_eq!(muted, vec![0.0, 0.0]);
        assert_eq!(
            mix_system_and_microphone(None, None, Default::default(), Default::default()),
            Vec::<f32>::new()
        );
    }

    #[test]
    fn volume_percent_gain_0_sampai_150_dan_mute() {
        // RC7 Tahap 2: gain slider benar-benar diterapkan ke PCM
        // sebelum encoder (mix_system_and_microphone).
        assert_eq!(volume_percent_to_gain(0), 0.0);
        assert_eq!(volume_percent_to_gain(50), 0.5);
        assert_eq!(volume_percent_to_gain(100), 1.0);
        assert_eq!(volume_percent_to_gain(150), 1.5);
        assert_eq!(volume_percent_to_gain(999), 1.5, "boost dibatasi 150%");
        assert_eq!(clamp_volume_percent(151), 150);

        let half = mix_system_and_microphone(
            Some(&[0.4, -0.4]),
            None,
            SourceSettings::from_volume_percent(50, false),
            SourceSettings::UNITY,
        );
        assert_eq!(half, vec![0.2, -0.2]);
        let boosted = mix_system_and_microphone(
            None,
            Some(&[0.4, -0.4]),
            SourceSettings::UNITY,
            SourceSettings::from_volume_percent(150, false),
        );
        assert_eq!(boosted, vec![0.6, -0.6]);
        // Boost tidak pernah melewati full-scale: soft limiter
        // mengompresi 0,9*1,5=1,35 menjadi di bawah 1,0 tanpa
        // hard-clip (RC8, anti kresek).
        let clipped = apply_gain(&[0.9], SourceSettings::from_volume_percent(150, false));
        assert!(clipped[0] > 0.9 && clipped[0] < 1.0, "{clipped:?}");
        // Mute menang atas slider berapa pun; 0% juga senyap.
        let muted = mix_system_and_microphone(
            Some(&[0.5, 0.5]),
            Some(&[0.5, 0.5]),
            SourceSettings::from_volume_percent(150, true),
            SourceSettings::from_volume_percent(0, false),
        );
        assert_eq!(muted, vec![0.0, 0.0]);
        // Tombol -/+ langkah 5%, berhenti di batas.
        assert_eq!(step_volume_percent(100, true), 105);
        assert_eq!(step_volume_percent(100, false), 95);
        assert_eq!(step_volume_percent(150, true), 150);
        assert_eq!(step_volume_percent(0, false), 0);
        assert_eq!(step_volume_percent(3, false), 0);
    }

    #[test]
    fn resample_mono_24k_to_stereo_48k() {
        let output = resample_linear_to_target(&[0.0, 1.0], AudioFormat::new(24_000, 1));
        assert_eq!(output.len(), 8);
        assert_eq!(&output[..2], &[0.0, 0.0]);
        assert_eq!(&output[2..4], &[0.5, 0.5]);
        assert_eq!(&output[6..], &[1.0, 1.0]);
    }

    #[test]
    fn resample_keeps_stereo_channels_separate() {
        let output = resample_linear_to_target(&[0.25, -0.25], AudioFormat::new(48_000, 2));
        assert_eq!(output, vec![0.25, -0.25]);
        assert!(resample_linear_to_target(&[0.0], AudioFormat::new(0, 2)).is_empty());
    }

    #[test]
    fn silence_and_frame_fitting_preserve_duration() {
        assert_eq!(silence_for_duration_ms(10).len(), 960);
        assert_eq!(
            fit_stereo_frames(&[0.5, -0.5, 2.0], 2),
            vec![0.5, -0.5, 1.0, 0.0]
        );
    }

    #[test]
    fn timestamp_helpers_use_100ns_units() {
        assert_eq!(frames_to_hns(48_000, 48_000), HNS_PER_SECOND);
        assert_eq!(hns_to_frames(HNS_PER_SECOND / 2, 48_000), 24_000);
        assert_eq!(timestamp_hns_for_frame(100, 48_000, 48_000), 10_000_100);
        assert_eq!(frames_between_hns(200, 100, 48_000), 0);
        assert_eq!(duration_ms_to_frames(1_000, 48_000), 48_000);
        assert_eq!(frames_to_duration_ms(24_000, 48_000), 500);
    }

    #[test]
    fn audio_timeline_canonical_and_silence_fill() {
        assert_eq!(canonical_audio_timestamp_hns(0), 0);
        assert_eq!(canonical_audio_timestamp_hns(48_000), HNS_PER_SECOND);
        assert_eq!(canonical_audio_timestamp_hns(1_600), 333_333);
        assert_eq!(audio_sample_duration_hns(0, 1_600), 333_333);
        assert_eq!(audio_sample_duration_hns(1_600, 1_600), 333_333);
        assert_eq!(audio_sample_duration_hns(3_200, 1_600), 333_334);

        // Belum ada audio, sample diminta di 0,5 detik: isi 24.000 silence.
        assert_eq!(silence_frames_before(HNS_PER_SECOND / 2, 0), 24_000);
        // Tepat di akhir media: tidak ada silence.
        assert_eq!(silence_frames_before(HNS_PER_SECOND, 48_000), 0);
        // Timestamp mundur: tidak ada silence, sample digeser maju.
        assert_eq!(silence_frames_before(0, 48_000), 0);
        assert_eq!(silence_frames_before(-5, 0), 0);
        // Gap absurd dibatasi 10 detik.
        assert_eq!(
            silence_frames_before(HNS_PER_SECOND * 3600, 0),
            MAX_SILENCE_FILL_FRAMES
        );
    }

    #[test]
    fn wasapi_format_classification() {
        assert_eq!(
            classify_wasapi_format(3, None, 32, 32),
            Some(PcmSampleFormat::IeeeFloat32)
        );
        assert_eq!(
            classify_wasapi_format(1, None, 16, 16),
            Some(PcmSampleFormat::Pcm16)
        );
        assert_eq!(
            classify_wasapi_format(0xFFFE, Some(1), 24, 24),
            Some(PcmSampleFormat::Pcm24)
        );
        // 24 bit valid dalam kontainer 32 bit: decode sebagai PCM32.
        assert_eq!(
            classify_wasapi_format(0xFFFE, Some(1), 32, 24),
            Some(PcmSampleFormat::Pcm32)
        );
        assert_eq!(
            classify_wasapi_format(0xFFFE, Some(3), 32, 32),
            Some(PcmSampleFormat::IeeeFloat32)
        );
        // Format terkompresi/tidak dikenal: device dianggap tidak tersedia.
        assert_eq!(classify_wasapi_format(0xFFFE, None, 32, 32), None);
        assert_eq!(classify_wasapi_format(6, None, 8, 8), None);
        assert_eq!(classify_wasapi_format(1, None, 8, 8), None);
    }

    #[test]
    fn pcm_byte_decode_all_formats_bounds_checked() {
        let pcm16 =
            decode_pcm_bytes_to_f32(&[0x00, 0x40, 0x00, 0xC0], PcmSampleFormat::Pcm16, 2, 4)
                .unwrap();
        assert_eq!(pcm16, vec![0.5, -0.5]);

        let pcm24 = decode_pcm_bytes_to_f32(
            &[0xFF, 0xFF, 0x7F, 0x00, 0x00, 0x80],
            PcmSampleFormat::Pcm24,
            2,
            6,
        )
        .unwrap();
        assert!(pcm24[0] > 0.999);
        assert_eq!(pcm24[1], -1.0);

        let mut float_bytes = Vec::new();
        float_bytes.extend_from_slice(&0.25f32.to_le_bytes());
        float_bytes.extend_from_slice(&f32::NAN.to_le_bytes());
        let floats =
            decode_pcm_bytes_to_f32(&float_bytes, PcmSampleFormat::IeeeFloat32, 2, 8).unwrap();
        assert_eq!(floats, vec![0.25, 0.0]);

        let mut pcm32_bytes = Vec::new();
        pcm32_bytes.extend_from_slice(&i32::MAX.to_le_bytes());
        pcm32_bytes.extend_from_slice(&i32::MIN.to_le_bytes());
        let pcm32 = decode_pcm_bytes_to_f32(&pcm32_bytes, PcmSampleFormat::Pcm32, 2, 8).unwrap();
        assert!(pcm32[0] > 0.999);
        assert_eq!(pcm32[1], -1.0);

        // Block align terlalu kecil / channel nol: None, bukan panic.
        assert!(decode_pcm_bytes_to_f32(&[0; 4], PcmSampleFormat::Pcm16, 2, 2).is_none());
        assert!(decode_pcm_bytes_to_f32(&[0; 4], PcmSampleFormat::Pcm16, 0, 4).is_none());
        // Frame terpotong diabaikan, frame utuh tetap didecode.
        assert_eq!(
            decode_pcm_bytes_to_f32(&[0, 0, 0], PcmSampleFormat::Pcm16, 1, 2)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn soft_limiter_tidak_hard_clip_dan_monotonik() {
        assert_eq!(soft_limit(0.0), 0.0);
        assert_eq!(soft_limit(0.5), 0.5);
        assert_eq!(soft_limit(-0.8), -0.8);
        assert!(soft_limit(1.5) < 1.0 && soft_limit(1.5) > 0.9);
        assert!(soft_limit(-1.5) > -1.0 && soft_limit(-1.5) < -0.9);
        assert_eq!(soft_limit(f32::NAN), 0.0);
        let mut previous = -1.0f32;
        for step in 0..=200 {
            let value = soft_limit(-2.0 + step as f32 * 0.02);
            assert!(value >= previous && value.abs() <= 1.0);
            previous = value;
        }
    }

    #[test]
    fn resampler_stateful_sinus_440hz_44100_ke_48000_tanpa_diskontinuitas() {
        // Sinus 440 Hz stereo 44,1 kHz float, dikirim dalam paket
        // WASAPI tidak rata (441, 512, 128, 1024 frame bergantian).
        // Keluaran stateful harus kontinu: selisih antar-sampel
        // berurutan tidak boleh melonjak jauh di atas kemiringan
        // sinus 440 Hz pada 48 kHz (maks ~2*pi*440/48000 = 0,058).
        let mut resampler = StatefulResampler::new(AudioFormat::new(44_100, 2));
        let total_source_frames = 44_100usize; // 1 detik
        let packet_sizes = [441usize, 512, 128, 1024, 333];
        let mut produced: Vec<f32> = Vec::new();
        let mut cursor = 0usize;
        let mut packet_index = 0usize;
        while cursor < total_source_frames {
            let size =
                packet_sizes[packet_index % packet_sizes.len()].min(total_source_frames - cursor);
            packet_index += 1;
            let mut packet = Vec::with_capacity(size * 2);
            for frame in cursor..cursor + size {
                let value =
                    (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 44_100.0).sin() * 0.9;
                packet.push(value);
                packet.push(value);
            }
            produced.extend(resampler.process(&packet));
            cursor += size;
        }
        let frames = produced.len() / 2;
        // 1 detik 44,1k -> ~48.000 frame (kurang 1 frame jangkar).
        assert!((47_990..=48_000).contains(&frames), "frame keluar {frames}");
        let mut max_step = 0.0f32;
        for pair in produced
            .as_chunks::<2>()
            .0
            .iter()
            .collect::<Vec<_>>()
            .windows(2)
        {
            max_step = max_step.max((pair[1][0] - pair[0][0]).abs());
        }
        assert!(
            max_step < 0.075,
            "diskontinuitas resampler: langkah maks {max_step}"
        );
        // Mix 150% sinus keras lewat soft limiter: tidak ada
        // sampel mentok 1,0 berurutan (hard-clip) dan tidak kresek.
        let mixed = mix_system_and_microphone(
            Some(&produced),
            Some(&produced),
            SourceSettings::from_volume_percent(150, false),
            SourceSettings::from_volume_percent(150, false),
        );
        assert!(mixed.iter().all(|sample| sample.abs() < 1.0));
        assert!(mixed.iter().all(|sample| sample.is_finite()));
    }

    #[test]
    fn antrean_sampel_tidak_membuang_kelebihan() {
        let mut queue = StereoSampleQueue::new();
        queue.push(&[0.1, 0.1, 0.2, 0.2, 0.3, 0.3]);
        assert_eq!(queue.queued_frames(), 3);
        assert_eq!(queue.take_frames(2), vec![0.1, 0.1, 0.2, 0.2]);
        // Sisa 1 frame tetap ada, kekurangan diisi silence persis.
        assert_eq!(queue.take_frames(3), vec![0.3, 0.3, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(queue.queued_frames(), 0);
    }
    #[test]
    fn mic_boost_sampai_300_persen() {
        assert_eq!(mic_volume_percent_to_gain(100), 1.0);
        assert_eq!(mic_volume_percent_to_gain(300), 3.0);
        assert_eq!(mic_volume_percent_to_gain(999), 3.0);
        assert_eq!(clamp_mic_volume_percent(301), 300);
        // Sistem tetap mentok 150%.
        assert_eq!(clamp_volume_percent(300), 150);
        assert_eq!(
            step_volume_percent_max(295, true, MAX_MIC_VOLUME_PERCENT),
            300
        );
        assert_eq!(
            step_volume_percent_max(300, true, MAX_MIC_VOLUME_PERCENT),
            300
        );
        let boosted = mix_system_and_microphone(
            None,
            Some(&[0.1, -0.1]),
            SourceSettings::UNITY,
            SourceSettings::from_mic_volume_percent(300, false),
        );
        assert!((boosted[0] - 0.3).abs() < 0.001, "{boosted:?}");
    }

    #[test]
    fn downmix_surround_menyertakan_center() {
        // 5.1 hanya center (dialog): harus terdengar di kedua
        // telinga, jalur lama FL/FR menghasilkan sunyi total.
        let (left, right) = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!(left > 0.3 && right > 0.3, "{left} {right}");
        assert!((left - right).abs() < 0.001);
        // 7.1 surround kiri saja masuk telinga kiri lebih keras.
        let (left, right) = downmix_frame_to_stereo(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);
        assert!(left > right + 0.1, "{left} {right}");
        // Stereo/mono tidak berubah.
        assert_eq!(downmix_frame_to_stereo(&[0.25, -0.5]), (0.25, -0.5));
        assert_eq!(downmix_frame_to_stereo(&[0.25]), (0.25, 0.25));
        // Resampler stateful 5.1 center -> stereo tidak sunyi.
        let mut resampler = StatefulResampler::new(AudioFormat::new(48_000, 6));
        let mut input = Vec::new();
        for _ in 0..480 {
            input.extend_from_slice(&[0.0, 0.0, 0.8, 0.0, 0.0, 0.0]);
        }
        let output = resampler.process(&input);
        assert!(output.iter().any(|sample| sample.abs() > 0.2), "{output:?}");
    }

    #[test]
    fn agc_mengangkat_mic_kecil_tanpa_meledakkan_sunyi() {
        let mut agc = MicAgc::new();
        // Sunyi total: gain tetap 1 (noise gate).
        let mut silence = vec![0.0f32; 960];
        for _ in 0..50 {
            agc.process(&mut silence, 1.0);
        }
        assert_eq!(agc.current_gain(), 1.0);
        // Bicara kecil peak 0,05: gain naik mendekati batas 3x.
        let mut gain = 1.0;
        for _ in 0..200 {
            let mut block = vec![0.05f32; 960];
            gain = agc.process(&mut block, 1.0);
            assert!(block.iter().all(|sample| sample.abs() <= 1.0));
        }
        assert!(gain > 2.0, "gain AGC {gain}");
        // Slider sudah 300%: AGC tidak menumpuk lagi.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = vec![0.05f32; 960];
            agc.process(&mut block, 3.0);
        }
        assert_eq!(agc.current_gain(), 1.0);
    }

    #[test]
    fn time_stretch_mempertahankan_pitch_dan_durasi() {
        // Sinus 440 Hz stereo 1 detik.
        let make = || {
            let mut samples = Vec::new();
            for frame in 0..48_000 {
                let value =
                    (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 48_000.0).sin() * 0.5;
                samples.push(value);
                samples.push(value);
            }
            samples
        };
        for (speed, expected_frames) in [(2.0, 24_000usize), (0.5, 96_000), (1.5, 32_000)] {
            let mut stretch = StereoTimeStretch::new(speed);
            let input = make();
            for chunk in input.chunks(4_800) {
                stretch.push(chunk);
            }
            stretch.finish();
            let output = stretch.take_output();
            let frames = output.len() / 2;
            assert!(
                frames.abs_diff(expected_frames) < 1_024,
                "speed {speed}: {frames} frame, perlu ~{expected_frames}"
            );
            // Pitch tetap ~440 Hz: hitung zero-crossing kanal kiri
            // di tengah keluaran.
            let middle = &output[output.len() / 4..output.len() * 3 / 4];
            let crossings = middle
                .iter()
                .step_by(2)
                .collect::<Vec<_>>()
                .windows(2)
                .filter(|pair| pair[0].signum() != pair[1].signum())
                .count();
            let seconds = (middle.len() / 2) as f64 / 48_000.0;
            let freq = crossings as f64 / 2.0 / seconds;
            assert!((freq - 440.0).abs() < 60.0, "speed {speed} pitch {freq} Hz");
        }
        // 1x pass-through persis.
        let mut stretch = StereoTimeStretch::new(1.0);
        stretch.push(&[0.1, -0.1, 0.2, -0.2]);
        stretch.finish();
        assert_eq!(stretch.take_output(), vec![0.1, -0.1, 0.2, -0.2]);
    }
}

#[cfg(test)]
mod rc10_tests {
    use super::*;

    fn sine_stereo(frames: usize, freq: f32, amplitude: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let value =
                amplitude * (2.0 * std::f32::consts::PI * freq * frame as f32 / 48_000.0).sin();
            out.push(value);
            out.push(value);
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn wsola_rms_tidak_naik_2_5db_di_semua_kecepatan() {
        // RC10 H-3: pembagi 1,5 membuat RMS 1,333x (+2,5 dB).
        for speed in [0.5, 1.5, 2.0] {
            let input = sine_stereo(48_000, 440.0, 0.5);
            let mut stretch = StereoTimeStretch::new(speed);
            stretch.push(&input);
            stretch.finish();
            let output = stretch.take_output();
            let expected_frames = (48_000.0 / speed) as usize;
            assert!(
                (output.len() / 2).abs_diff(expected_frames) < 2_048,
                "speed {speed}: {} frame, perlu ~{expected_frames}",
                output.len() / 2
            );
            // RMS bagian tengah (hindari ramp tepi jendela).
            let mid = &output[output.len() / 4..output.len() * 3 / 4];
            let ratio = rms(mid) / rms(&input);
            // Tight bound, about plus or minus 0.2 dB. The old
            // 0.85 to 1.15 bound let a 1 dB regression pass.
            assert!(
                (0.977..=1.023).contains(&ratio),
                "speed {speed}: rasio RMS {ratio}, harus ~1,0 bukan 1,333"
            );
            assert!(output.iter().all(|s| s.abs() <= 1.0));
        }
    }

    #[test]
    fn wsola_lag_kompensasi_sesuai_spesifikasi() {
        // B08-N1: 0,5x DITUNDA +1024 frame (pad), bukan dibuang
        // 3840 frame seperti RC10 (onset 80-110 ms lebih awal).
        assert_eq!(StereoTimeStretch::new(0.5).lag_frames(), 1_024);
        assert_eq!(StereoTimeStretch::new(1.5).lag_frames(), -341);
        assert_eq!(StereoTimeStretch::new(2.0).lag_frames(), -512);
        assert_eq!(StereoTimeStretch::new(1.0).lag_frames(), 0);
    }

    #[test]
    fn wsola_onset_nyata_selaras_video_di_semua_kecepatan() {
        // B08-N1 (RC11): onset nyata sesudah sunyi harus tiba di
        // frame keluaran onset/speed, bukan 80-90 ms lebih awal
        // di 0,5x. Ambang gerbang QA: |geser| < 20 ms (960 frame).
        const ONSET_FRAME: usize = 24_000; // 0,5 detik sunyi
        for speed in [0.5, 1.5, 2.0] {
            let mut input = vec![0.0f32; ONSET_FRAME * 2];
            input.extend(sine_stereo(48_000, 440.0, 0.5));
            let mut stretch = StereoTimeStretch::new(speed);
            for chunk in input.chunks(4_800) {
                stretch.push(chunk);
            }
            stretch.finish();
            let output = stretch.take_output();
            let detected = output
                .as_chunks::<2>()
                .0
                .iter()
                .position(|frame| frame[0].abs() > 0.05)
                .unwrap_or(usize::MAX);
            let expected = (ONSET_FRAME as f64 / speed).round() as usize;
            let shift_ms = (detected as f64 - expected as f64) * 1_000.0 / 48_000.0;
            println!(
                "wsola onset speed={speed} detected={detected} expected={expected} shift={shift_ms:.2}ms"
            );
            assert!(
                shift_ms.abs() < 20.0,
                "speed {speed}: onset geser {shift_ms:.2} ms (detected {detected}, expected {expected})"
            );
        }
    }
    // (assert per kecepatan di atas; println memberi angka nyata)

    #[test]
    fn wsola_reset_per_segmen_tidak_bocor() {
        let mut stretch = StereoTimeStretch::new(2.0);
        stretch.push(&sine_stereo(48_000, 440.0, 0.9));
        stretch.finish();
        let _ = stretch.take_output();
        stretch.reset();
        stretch.push(&vec![0.0f32; 48_000 * 2]);
        stretch.finish();
        let output = stretch.take_output();
        assert!(
            rms(&output) < 0.001,
            "sisa segmen lama bocor: {}",
            rms(&output)
        );
    }

    #[test]
    fn noise_gate_minus_40dbfs_dan_agc_soft_limit() {
        assert_eq!(MicAgc::NOISE_GATE, 0.01);
        // Desis 0,006 (-44 dBFS) tidak diangkat.
        let mut agc = MicAgc::new();
        let mut hiss = vec![0.006f32; 960];
        for _ in 0..50 {
            agc.process(&mut hiss, 1.0);
        }
        assert!(agc.current_gain() < 1.05, "gain {}", agc.current_gain());
        // Sinyal keras tidak hard-clip rata di 1,0.
        let mut agc = MicAgc::new();
        let mut loud = sine_stereo(960, 440.0, 0.95);
        for _ in 0..20 {
            loud = sine_stereo(960, 440.0, 0.95);
            agc.process(&mut loud, 3.0);
        }
        assert!(loud.iter().all(|s| s.abs() < 1.0));
    }

    #[test]
    fn downmix_2_1_dan_quad_benar() {
        // 2.1: FL FR LFE -> LFE dibuang.
        assert_eq!(downmix_frame_to_stereo(&[0.5, -0.5, 1.0]), (0.5, -0.5));
        // Quad: FL FR BL BR -> belakang dilipat -3 dB.
        let (left, right) = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0]);
        assert!(left > 0.3 && right.abs() < 0.001, "{left} {right}");
        let (left, right) = downmix_frame_to_stereo(&[0.0, 0.0, 0.0, 1.0]);
        assert!(right > 0.3 && left.abs() < 0.001, "{left} {right}");
        // 5.0 center ke dua telinga.
        let (left, right) = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0]);
        assert!(left > 0.3 && right > 0.3);
    }

    #[test]
    fn block_align_padding_ditolak() {
        // block_align 6 untuk stereo PCM16 (perlu 4): layout
        // tak dikenal -> None, bukan decode bergeser.
        assert!(decode_pcm_bytes_to_f32(&[0; 12], PcmSampleFormat::Pcm16, 2, 6).is_none());
        assert!(decode_pcm_bytes_to_f32(&[0; 12], PcmSampleFormat::Pcm16, 2, 4).is_some());
    }

    #[test]
    fn resampler_flush_menguras_ekor_dan_reset() {
        let format = AudioFormat {
            sample_rate: 44_100,
            channels: 2,
        };
        let mut resampler = StatefulResampler::new(format);
        let mut input = Vec::new();
        for frame in 0..4_410 {
            let value = (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 44_100.0).sin() * 0.5;
            input.push(value);
            input.push(value);
        }
        let main = resampler.process(&input);
        let tail = resampler.flush();
        let total_frames = (main.len() + tail.len()) / 2;
        assert!(
            (4_750..=4_850).contains(&total_frames),
            "total {total_frames} frame, perlu ~4800"
        );
        // Sesudah flush state bersih: flush kedua kosong.
        assert!(resampler.flush().is_empty());
    }

    #[test]
    fn resampler_flush_setelah_paket_kecil_total_persis() {
        // B08-N2: jalur Stop (stop_and_flush -> flush) sesudah
        // paket-paket kecil WASAPI: total frame keluar persis
        // round(masuk * 48000/44100), ekor tidak hilang dan
        // tidak berlebih.
        let mut resampler = StatefulResampler::new(AudioFormat::new(44_100, 2));
        let mut total = 0usize;
        let mut remaining = 44_100usize;
        while remaining > 0 {
            let frames = remaining.min(441);
            let packet = sine_stereo(frames, 440.0, 0.5);
            total += resampler.process(&packet).len() / 2;
            remaining -= frames;
        }
        let tail = resampler.flush();
        total += tail.len() / 2;
        assert_eq!(total, 48_000, "total {total} frame sesudah flush");
        assert!(resampler.flush().is_empty());
    }

    #[test]
    fn soft_limit_batas_dan_nan_inf() {
        assert_eq!(soft_limit(f32::NAN), 0.0);
        assert_eq!(soft_limit(f32::INFINITY), 0.0);
        assert!(soft_limit(9.0) < 1.0 && soft_limit(9.0) > 0.99);
        assert!(soft_limit(-9.0) > -1.0);
    }
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    fn sine_stereo(frames: usize, rate: f32, freq: f32, amplitude: f32) -> Vec<f32> {
        let mut out = Vec::with_capacity(frames * 2);
        for frame in 0..frames {
            let value = amplitude * (2.0 * std::f32::consts::PI * freq * frame as f32 / rate).sin();
            out.push(value);
            out.push(value);
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        if samples.is_empty() {
            return 0.0;
        }
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    #[test]
    fn agc_hiss_peak_above_old_gate_gets_no_boost() {
        // Sine hiss, peak 0.012, RMS about 0.0085. The old
        // peak-only gate boosted this by up to 3x.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = sine_stereo(480, 48_000.0, 1_000.0, 0.012);
            agc.process(&mut block, 1.0);
        }
        assert_eq!(agc.current_gain(), 1.0);
        // Steady hum at the same peak: RMS passes, peak fails.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = vec![0.012f32; 960];
            agc.process(&mut block, 1.0);
        }
        assert_eq!(agc.current_gain(), 1.0);
    }

    #[test]
    fn agc_click_does_not_open_or_hold_gate() {
        let mut agc = MicAgc::new();
        for _ in 0..100 {
            let mut block = vec![0.0f32; 960];
            block[0] = 1.0;
            agc.process(&mut block, 1.0);
        }
        assert_eq!(agc.current_gain(), 1.0);
    }

    #[test]
    fn agc_hangover_and_release_are_time_based() {
        // One second of quiet speech, split three ways. The
        // gain must land in the same place each time.
        let run = |frames_per_block: usize, blocks: usize| {
            let mut agc = MicAgc::new();
            for _ in 0..blocks {
                let mut block = vec![0.05f32; frames_per_block * 2];
                agc.process(&mut block, 1.0);
            }
            agc.current_gain()
        };
        let small = run(48, 1_000);
        let medium = run(480, 100);
        let large = run(4_800, 10);
        assert!(medium > 1.5, "gain {medium}");
        assert!((small - medium).abs() < 0.1, "{small} vs {medium}");
        assert!((large - medium).abs() < 0.1, "{large} vs {medium}");

        // After speech stops, the hangover holds the gain for
        // about 200 ms, then it releases toward unity.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = vec![0.05f32; 960];
            agc.process(&mut block, 1.0);
        }
        let speech_gain = agc.current_gain();
        for _ in 0..10 {
            // 100 ms of silence, inside the hangover.
            let mut block = vec![0.0f32; 960];
            agc.process(&mut block, 1.0);
        }
        assert!(
            agc.current_gain() > speech_gain - 0.05,
            "hangover gain {} vs speech {speech_gain}",
            agc.current_gain()
        );
        for _ in 0..300 {
            let mut block = vec![0.0f32; 960];
            agc.process(&mut block, 1.0);
        }
        assert!(agc.current_gain() < 1.1, "gain {}", agc.current_gain());
    }

    #[test]
    fn agc_total_gain_never_passes_three() {
        assert_eq!(sanitize_gain(4.0), 3.0);
        assert_eq!(SourceSettings::new(4.0, false).effective_gain(), 3.0);
        // Raw slider gain above the limit: AGC drops below 1.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = vec![0.05f32; 960];
            agc.process(&mut block, 4.0);
        }
        assert!(agc.current_gain() <= 0.75 + f32::EPSILON, "gain {}", agc.current_gain());
        assert!(agc.current_gain() * 4.0 <= 3.0 + 0.001);
    }

    #[test]
    fn agc_is_linear_so_limiter_runs_once() {
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = vec![0.05f32; 960];
            agc.process(&mut block, 1.0);
        }
        let mut block = vec![0.5f32; 960];
        let gain = agc.process(&mut block, 1.0);
        assert!(gain > 1.5, "gain {gain}");
        // AGC at slider 1x must match raw audio at slider
        // gain x AGC gain, through the one mixer limiter.
        let via_agc = mix_system_and_microphone(
            None,
            Some(&[block[958], block[959]]),
            SourceSettings::UNITY,
            SourceSettings::UNITY,
        );
        let via_slider = mix_system_and_microphone(
            None,
            Some(&[0.5, 0.5]),
            SourceSettings::UNITY,
            SourceSettings::new(gain, false),
        );
        assert!((via_agc[0] - via_slider[0]).abs() < 0.001, "{via_agc:?} {via_slider:?}");
    }

    #[test]
    fn agc_nan_cleaned_ramp_and_loud_attenuation() {
        let mut agc = MicAgc::new();
        let mut block = vec![0.05f32; 960];
        block[0] = f32::NAN;
        block[1] = f32::INFINITY;
        agc.process(&mut block, 1.0);
        assert!(block.iter().all(|sample| sample.is_finite()));
        assert_eq!(block[0], 0.0);
        assert_eq!(block[1], 0.0);

        // Gain ramps across the block: constant input comes
        // out rising while the gain rises, with no step.
        let mut agc = MicAgc::new();
        let mut block = vec![0.05f32; 960];
        agc.process(&mut block, 1.0);
        assert!(block[958] > block[0], "{} vs {}", block[958], block[0]);
        assert!(block.windows(2).all(|pair| pair[1] >= pair[0]));

        // Loud speech attenuates instead of staying at unity.
        let mut agc = MicAgc::new();
        for _ in 0..200 {
            let mut block = sine_stereo(480, 48_000.0, 440.0, 0.95);
            agc.process(&mut block, 1.0);
        }
        assert!(agc.current_gain() < 0.5, "gain {}", agc.current_gain());

        // Empty block keeps state. Muted blocks decay it.
        let gain = agc.current_gain();
        assert_eq!(agc.process(&mut [], 1.0), gain);
        for _ in 0..200 {
            let mut block = vec![0.0f32; 960];
            agc.process(&mut block, 0.0);
        }
        assert!(agc.current_gain() > 0.9, "gain {}", agc.current_gain());
    }

    #[test]
    fn encoder_peak_matches_mixer_limiter() {
        assert_eq!(encoder_peak(&[0.5, -0.25], 1.0), 0.5);
        assert!((encoder_peak(&[0.5], 3.0) - soft_limit(1.5)).abs() < f32::EPSILON);
        assert_eq!(encoder_peak(&[f32::NAN, 0.25], 1.0), 0.25);
        assert_eq!(encoder_peak(&[], 1.0), 0.0);
    }

    #[test]
    fn queue_cap_drops_oldest_and_counts() {
        let mut queue = StereoSampleQueue::with_max_frames(4);
        let mut input = Vec::new();
        for frame in 0..6 {
            input.push(frame as f32);
            input.push(frame as f32);
        }
        assert_eq!(queue.push(&input), 2);
        assert_eq!(queue.queued_frames(), 4);
        assert_eq!(queue.dropped_frames(), 2);
        assert_eq!(queue.high_water_frames(), 6);
        assert_eq!(queue.take_frames(1), vec![2.0, 2.0]);

        // Returned frames are the oldest audio. Overflow on
        // push_front drops the newest frames at the back.
        assert_eq!(queue.push_front(&[99.0, 99.0, 98.0, 98.0]), 1);
        assert_eq!(queue.queued_frames(), 4);
        assert_eq!(
            queue.take_frames(4),
            vec![99.0, 99.0, 98.0, 98.0, 3.0, 3.0, 4.0, 4.0]
        );
        assert_eq!(queue.dropped_frames(), 3);

        // An odd tail sample is not a frame.
        let mut queue = StereoSampleQueue::new();
        queue.push(&[0.1, 0.2, 0.3]);
        assert_eq!(queue.queued_frames(), 1);
        assert_eq!(queue.take_frames(1), vec![0.1, 0.2]);
        assert_eq!(StereoSampleQueue::MAX_QUEUED_FRAMES, 96_000);
    }

    #[test]
    fn wsola_search_can_pick_negative_offset() {
        let mut stretch = StereoTimeStretch::new(2.0);
        // Deterministic pseudo-random input, so only the true
        // match scores high.
        let mut state = 0x1234_5678u32;
        let mut next = move || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 9) as f32 / 8_388_608.0 - 1.0
        };
        let frames = 8_192usize;
        let mut input = Vec::with_capacity(frames * 2);
        for _ in 0..frames * 2 {
            input.push(next());
        }
        let nominal = 4_096i64;
        let wanted = nominal - 100;
        stretch.input_start = (nominal - StereoTimeStretch::SEARCH_FRAMES) as u64;
        stretch.input = input
            .iter()
            .skip(stretch.input_start as usize * 2)
            .copied()
            .collect();
        // Target equals the input at the wanted candidate.
        stretch.wsola_target = input[wanted as usize * 2..(wanted as usize + 512) * 2].to_vec();
        let available_end = frames as u64;
        assert_eq!(stretch.wsola_search(nominal, available_end), wanted as u64);
    }

    #[test]
    fn wsola_prune_keeps_search_frames_before_nominal() {
        let mut stretch = StereoTimeStretch::new(2.0);
        stretch.push(&sine_stereo(48_000, 48_000.0, 440.0, 0.5));
        let nominal = stretch.analysis_pos.floor() as u64;
        assert!(
            nominal - stretch.input_start >= StereoTimeStretch::SEARCH_FRAMES as u64,
            "nominal {nominal}, input_start {}",
            stretch.input_start
        );
    }

    #[test]
    fn wsola_finish_guard_and_queued_frames() {
        // Pad counts as queued output at slow speed.
        assert_eq!(StereoTimeStretch::new(0.5).queued_output_frames(), 1_024);

        let mut stretch = StereoTimeStretch::new(2.0);
        stretch.push(&sine_stereo(48_000, 48_000.0, 440.0, 0.5));
        stretch.finish();
        assert!(stretch.is_finished());
        let queued = stretch.queued_output_frames();
        let output = stretch.take_output();
        assert_eq!(output.len() / 2, queued);
        assert_eq!(queued, 24_000);
        // Input after finish is ignored, finish is idempotent.
        stretch.push(&sine_stereo(48_000, 48_000.0, 440.0, 0.5));
        stretch.finish();
        assert!(stretch.take_output().is_empty());
        // Reset makes the instance usable again.
        stretch.reset();
        assert!(!stretch.is_finished());
        stretch.push(&vec![0.0f32; 96_000]);
        stretch.finish();
        assert_eq!(stretch.take_output().len() / 2, 24_000);
    }

    #[test]
    fn wsola_extreme_speeds_duration_and_rms() {
        for (speed, expected) in [(0.25, 192_000usize), (4.0, 12_000)] {
            let input = sine_stereo(48_000, 48_000.0, 440.0, 0.5);
            let mut stretch = StereoTimeStretch::new(speed);
            for chunk in input.chunks(4_800) {
                stretch.push(chunk);
            }
            stretch.finish();
            let output = stretch.take_output();
            assert!(
                (output.len() / 2).abs_diff(expected) < 2_048,
                "speed {speed}: {} frames, want about {expected}",
                output.len() / 2
            );
            let mid = &output[output.len() / 4..output.len() * 3 / 4];
            let ratio = rms(mid) / rms(&input);
            assert!((0.8..=1.2).contains(&ratio), "speed {speed} RMS ratio {ratio}");
        }
    }

    #[test]
    fn resampler_upsamples_8k_to_48k() {
        let mut resampler = StatefulResampler::new(AudioFormat::new(8_000, 1));
        let mut total = resampler.process(&vec![0.25f32; 800]);
        total.extend(resampler.flush());
        assert_eq!(total.len() / 2, 4_800);
        assert!(total.iter().all(|sample| (sample - 0.25).abs() < 0.001));

        let input: Vec<f32> = (0..8_000)
            .map(|frame| {
                0.5 * (2.0 * std::f32::consts::PI * 440.0 * frame as f32 / 8_000.0).sin()
            })
            .collect();
        let output = resample_linear_to_target(&input, AudioFormat::new(8_000, 1));
        assert_eq!(output.len() / 2, 48_000);
        let ratio = rms(&output) / rms(&input);
        assert!((0.95..=1.05).contains(&ratio), "RMS ratio {ratio}");
    }

    #[test]
    fn resampler_downsample_anti_alias() {
        // A 48 kHz tone at a 96 kHz or 192 kHz source rate is
        // above the 24 kHz target limit. Linear interpolation
        // folds it back at full level. The box average has a
        // null at 48 kHz and removes it.
        for rate in [96_000u32, 192_000] {
            let frames = rate as usize / 10;
            let mut input = Vec::with_capacity(frames * 2);
            for frame in 0..frames {
                let value =
                    (2.0 * std::f32::consts::PI * 48_000.0 * frame as f32 / rate as f32).cos();
                input.push(value);
                input.push(value);
            }
            let output = resample_linear_to_target(&input, AudioFormat::new(rate, 2));
            assert_eq!(output.len() / 2, 4_800);
            assert!(rms(&output) < 0.05, "rate {rate} alias RMS {}", rms(&output));
        }
        // Passband level survives the average.
        let input = sine_stereo(9_600, 96_000.0, 1_000.0, 0.5);
        let output = resample_linear_to_target(&input, AudioFormat::new(96_000, 2));
        let ratio = rms(&output) / rms(&input);
        assert!((0.95..=1.05).contains(&ratio), "passband RMS ratio {ratio}");
    }

    #[test]
    fn resampler_downsample_stateful_exact_total_and_nan() {
        let mut resampler = StatefulResampler::new(AudioFormat::new(96_000, 2));
        let input = sine_stereo(96_000, 96_000.0, 440.0, 0.5);
        let mut total = 0usize;
        for chunk in input.chunks(2_000) {
            total += resampler.process(chunk).len() / 2;
        }
        total += resampler.flush().len() / 2;
        assert_eq!(total, 48_000);

        // One NaN frame must not poison the whole output.
        let mut input = vec![0.5f32; 9_600 * 2];
        input[100] = f32::NAN;
        let output = resample_linear_to_target(&input, AudioFormat::new(96_000, 2));
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(rms(&output) > 0.4, "RMS {}", rms(&output));
    }

    #[test]
    fn downmix_coefficients_per_layout() {
        // 5.0 and 5.1 fold the same channels per ear, so the
        // center coefficient must match: about 0.41 per ear.
        let center_50 = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0]);
        let center_51 = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0]);
        assert!((center_50.0 - center_51.0).abs() < 0.001, "{center_50:?} {center_51:?}");
        assert!((center_51.0 - 0.414).abs() < 0.01, "{center_51:?}");
        // Quad back channel: 0.707 / 1.354, about 0.52.
        let quad = downmix_frame_to_stereo(&[0.0, 0.0, 1.0, 0.0]);
        assert!((quad.0 - 0.522).abs() < 0.01, "{quad:?}");
        // 6.1 back center reaches both ears.
        let back_center = downmix_frame_to_stereo(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
        assert!(back_center.0 > 0.2 && (back_center.0 - back_center.1).abs() < 0.001);
        // Full 7.1 stays under full scale.
        let full = downmix_frame_to_stereo(&[1.0; 8]);
        assert!(full.0 < 1.0 && full.0 > 0.9, "{full:?}");
        // NaN center does not kill the front channels.
        let nan_center = downmix_frame_to_stereo(&[0.5, 0.5, f32::NAN, 0.0, 0.0, 0.0]);
        assert!(nan_center.0 > 0.2 && nan_center.0.is_finite(), "{nan_center:?}");
    }

    #[test]
    fn downmix_channel_mask_positions() {
        use speaker::*;
        // 5.1 surround mask: side channels, not back channels.
        let mask = FRONT_LEFT
            | FRONT_RIGHT
            | FRONT_CENTER
            | LOW_FREQUENCY
            | SIDE_LEFT
            | SIDE_RIGHT;
        let side = downmix_frame_masked(&[0.0, 0.0, 0.0, 0.0, 1.0, 0.0], Some(mask), 6);
        assert!(side.0 > side.1 + 0.1, "{side:?}");
        // A mask that does not match the channel count falls
        // back to the standard order instead of shifting.
        let fallback = downmix_frame_masked(
            &[0.0, 0.0, 1.0, 0.0, 0.0, 0.0],
            Some(FRONT_LEFT | FRONT_RIGHT),
            6,
        );
        assert!(fallback.0 > 0.3 && fallback.1 > 0.3, "{fallback:?}");
        // Ten channels with a mask: height channels fold in,
        // the frame stride stays correct in the resampler.
        let mask10 = FRONT_LEFT
            | FRONT_RIGHT
            | FRONT_CENTER
            | LOW_FREQUENCY
            | BACK_LEFT
            | BACK_RIGHT
            | SIDE_LEFT
            | SIDE_RIGHT
            | TOP_CENTER
            | TOP_FRONT_LEFT;
        let mut frame = [0.0f32; 10];
        frame[8] = 1.0;
        let top = downmix_frame_masked(&frame, Some(mask10), 10);
        assert!(top.0 > 0.05 && top.1 > 0.05, "{top:?}");
        // More than eight channels without a mask: extra
        // channels are ignored, front channels stay exact in
        // position.
        let mut input = vec![0.0f32; 10 * 480];
        for frame in 0..480 {
            input[frame * 10] = 0.25;
            input[frame * 10 + 1] = -0.25;
            input[frame * 10 + 9] = 1.0;
        }
        let output = resample_linear_to_target(&input, AudioFormat::new(48_000, 10));
        assert_eq!(output.len(), 960);
        assert!(output.iter().step_by(2).all(|sample| *sample > 0.0));
    }
}
