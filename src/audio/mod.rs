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

pub fn sanitize_gain(gain: f32) -> f32 {
    if gain.is_finite() {
        gain.clamp(0.0, 4.0)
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

/// Resamples interleaved PCM to 48 kHz stereo with linear interpolation.
///
/// Mono is duplicated; surround (5.1/7.1) is downmixed including
/// the center channel (M5). Invalid formats and incomplete
/// trailing frames produce no output.
pub fn resample_linear_to_target(input: &[f32], format: AudioFormat) -> Vec<f32> {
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

    for output_frame in 0..output_frames {
        let source_position =
            output_frame as f64 * format.sample_rate as f64 / TARGET_SAMPLE_RATE as f64;
        let first = (source_position.floor() as usize).min(input_frames - 1);
        let second = (first + 1).min(input_frames - 1);
        let fraction = (source_position - first as f64) as f32;

        let mut interpolated = [0.0f32; 8];
        for (channel, slot) in interpolated.iter_mut().enumerate().take(channels.min(8)) {
            let a = input[first * channels + channel];
            let b = input[second * channels + channel];
            *slot = a + (b - a) * fraction;
        }
        let (left, right) = downmix_frame_to_stereo(&interpolated[..channels.min(8)]);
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
        Self {
            format,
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
        let mut output = Vec::new();
        loop {
            let source_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
            let first = source_position.floor() as u64;
            // Perlu frame `first` dan `first + 1`; bila `first + 1`
            // belum diterima, tunggu paket berikutnya (kecuali
            // posisi tepat di frame terakhir yang sudah ada).
            if first + 1 >= self.received_frames && source_position > first as f64 {
                break;
            }
            if first >= self.received_frames {
                break;
            }
            let fraction = (source_position - first as f64) as f32;
            let mut interpolated = [0.0f32; 8];
            for (channel, slot) in interpolated.iter_mut().enumerate().take(channels.min(8)) {
                let a = self.sample_at(first, channel);
                let b = self.sample_at((first + 1).min(self.received_frames - 1), channel);
                *slot = a + (b - a) * fraction;
            }
            // M5: downmix surround menyertakan center, bukan
            // hanya FL/FR.
            let (left, right) = downmix_frame_to_stereo(&interpolated[..channels.min(8)]);
            output.push(clamp_sample(left));
            output.push(clamp_sample(right));
            self.emitted_frames += 1;
        }
        // Buang frame pending yang sudah tidak akan dibaca lagi,
        // simpan frame terakhir sebagai jangkar batas paket.
        let next_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
        let keep_from = (next_position.floor() as u64).min(self.received_frames);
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
        let rate = self.format.sample_rate as f64;
        let target = ((self.received_frames as f64 * TARGET_SAMPLE_RATE as f64 / rate).round()
            as u64)
            .max(self.emitted_frames);
        let mut output = Vec::new();
        while self.emitted_frames < target {
            let source_position = self.emitted_frames as f64 * rate / TARGET_SAMPLE_RATE as f64;
            let first = (source_position.floor() as u64).min(self.received_frames - 1);
            let fraction = (source_position - first as f64) as f32;
            let mut interpolated = [0.0f32; 8];
            for (channel, slot) in interpolated.iter_mut().enumerate().take(channels.min(8)) {
                let a = self.sample_at(first, channel);
                let b = self.sample_at((first + 1).min(self.received_frames - 1), channel);
                *slot = a + (b - a) * fraction;
            }
            let (left, right) = downmix_frame_to_stereo(&interpolated[..channels.min(8)]);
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

    fn sample_at(&self, frame: u64, channel: usize) -> f32 {
        let channels = self.format.channels as usize;
        if frame < self.pending_start {
            return self.last_frame.get(channel).copied().unwrap_or(0.0);
        }
        let index = (frame - self.pending_start) as usize * channels + channel;
        self.pending.get(index).copied().unwrap_or(0.0)
    }
}

/// Antrean sampel stereo 48 kHz RC8 untuk thread audio rekaman:
/// sampel hasil mix yang belum terkirim TIDAK dibuang di akhir
/// iterasi 20 ms (bug lama: kelebihan sampel dipotong, kekurangan
/// diisi nol, timeline bergeser = kresek + drift). Pemanggil
/// mendorong mix baru lalu mengambil tepat sejumlah frame yang
/// dibutuhkan timeline; sisa tetap di antrean untuk iterasi
/// berikutnya. Kekurangan nyata (device sunyi) diisi silence.
#[derive(Debug, Default)]
pub struct StereoSampleQueue {
    samples: std::collections::VecDeque<f32>,
}

impl StereoSampleQueue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, interleaved_stereo: &[f32]) {
        self.samples.extend(interleaved_stereo.iter().copied());
    }

    /// Kembalikan sampel ke depan antrean (pengiriman ke
    /// encoder gagal sesaat; timeline tidak boleh kehilangan
    /// sampel).
    pub fn push_front(&mut self, samples: &[f32]) {
        for sample in samples.iter().rev() {
            self.samples.push_front(*sample);
        }
    }

    pub fn queued_frames(&self) -> usize {
        self.samples.len() / TARGET_CHANNELS as usize
    }

    /// Ambil tepat `frames` frame stereo; bila antrean kurang,
    /// sisanya silence (durasi timeline tetap persis).
    pub fn take_frames(&mut self, frames: usize) -> Vec<f32> {
        let wanted = frames * TARGET_CHANNELS as usize;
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

/// Downmix satu frame multichannel ke stereo (audit M5/S058).
/// Urutan channel WASAPI standar: FL FR FC LFE BL BR SL SR.
/// Kanal center (dialog film/game) WAJIB ikut ke kedua telinga;
/// jalur lama hanya mengambil FL/FR sehingga dialog hilang pada
/// loopback 5.1/7.1. Koefisien ITU-R BS.775: center/surround
/// -3 dB (0,707), LFE dibuang (bass management bukan tugas
/// perekam layar), lalu dinormalisasi agar jumlah koefisien
/// tidak mendorong sinyal ke hard-clip.
pub fn downmix_frame_to_stereo(frame: &[f32]) -> (f32, f32) {
    let get = |index: usize| frame.get(index).copied().unwrap_or(0.0);
    match frame.len() {
        0 => (0.0, 0.0),
        1 => (get(0), get(0)),
        2 => (get(0), get(1)),
        _ => {
            const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
            // RC10 mapping eksplisit per jumlah kanal WASAPI:
            // 3 = 2.1 (FL FR LFE, LFE dibuang), 4 = quad
            // (FL FR BL BR), 5 = 5.0 (FL FR FC BL BR),
            // 6 = 5.1 (FL FR FC LFE BL BR), 7 = 6.1,
            // 8 = 7.1 (FL FR FC LFE BL BR SL SR).
            let (center, back_left, back_right, side_left, side_right) = match frame.len() {
                3 => (0.0, 0.0, 0.0, 0.0, 0.0),
                4 => (0.0, get(2), get(3), 0.0, 0.0),
                5 => (get(2), get(3), get(4), 0.0, 0.0),
                6 => (get(2), get(4), get(5), 0.0, 0.0),
                7 => (get(2), get(4), get(5), get(6), get(6)),
                _ => (get(2), get(4), get(5), get(6), get(7)),
            };
            let left = get(0) + SIDE * (center + back_left + side_left);
            let right = get(1) + SIDE * (center + back_right + side_right);
            // Normalisasi lunak: pembagi tumbuh dengan jumlah
            // kanal aktif agar 7.1 penuh tidak 3x lebih keras
            // dari stereo, tetapi center-saja tetap terdengar
            // jelas (~0,41 per telinga dari sinyal 1,0).
            // RC10: normalisasi mengikuti kanal yang benar-benar
            // dilipat (2.1 tanpa center tidak boleh dilemahkan).
            let folded = match frame.len() {
                3 => 0.0,
                4 | 5 => 1.0,
                6 | 7 => 2.0,
                _ => 3.0,
            };
            let active = 1.0 + 0.5 * SIDE * folded;
            (soft_limit(left / active), soft_limit(right / active))
        }
    }
}

/// AGC / auto-boost mikrofon ringan RC9.
///
/// Envelope peak mengikuti sinyal mic; bila level bicara jauh di
/// bawah target, gain tambahan dinaikkan perlahan (maks total
/// efektif 3,0x bersama gain slider pengguna, jadi slider 300%
/// tidak ditumpuk AGC lagi). Sinyal di bawah noise gate tidak
/// di-boost (desis ruangan tidak meledak), dan penurunan gain
/// lebih cepat dari kenaikan agar ledakan suara tidak pecah —
/// soft limiter di mixer tetap pengaman terakhir.
#[derive(Debug, Clone)]
pub struct MicAgc {
    envelope: f32,
    gain: f32,
}

impl Default for MicAgc {
    fn default() -> Self {
        Self::new()
    }
}

impl MicAgc {
    /// Target envelope peak bicara (~-7 dBFS).
    pub const TARGET_PEAK: f32 = 0.45;
    /// Di bawah ini dianggap sunyi/desir: jangan boost.
    /// RC10: -40 dBFS (naik dari -48 dBFS) agar desis kipas
    /// laptop tidak diangkat AGC selama jeda bicara.
    pub const NOISE_GATE: f32 = 0.01;
    /// Batas total gain mic (slider x AGC).
    pub const MAX_TOTAL_GAIN: f32 = 3.0;

    pub fn new() -> Self {
        Self {
            envelope: 0.0,
            gain: 1.0,
        }
    }

    pub fn current_gain(&self) -> f32 {
        self.gain
    }

    /// Proses satu blok stereo interleaved di tempat. `user_gain`
    /// adalah gain slider (0..=3); mengembalikan gain AGC yang
    /// benar-benar diterapkan ke blok ini.
    pub fn process(&mut self, samples: &mut [f32], user_gain: f32) -> f32 {
        if samples.is_empty() || !user_gain.is_finite() || user_gain <= 0.0 {
            return 1.0;
        }
        let peak = samples
            .iter()
            .fold(0.0f32, |acc, sample| acc.max(sample.abs()))
            .min(1.0);
        // Envelope: attack seketika, release lambat per blok
        // (~20 ms) agar jeda antar-kata tidak memompa gain.
        self.envelope = peak.max(self.envelope * 0.985);
        let max_agc = (Self::MAX_TOTAL_GAIN / user_gain).clamp(1.0, Self::MAX_TOTAL_GAIN);
        let desired = if self.envelope < Self::NOISE_GATE {
            1.0
        } else {
            (Self::TARGET_PEAK / self.envelope).clamp(1.0, max_agc)
        };
        // Naik perlahan (anti-pumping), turun lebih cepat
        // (anti-pecah saat suara tiba-tiba keras).
        let rate = if desired > self.gain { 0.06 } else { 0.35 };
        self.gain += (desired - self.gain) * rate;
        self.gain = self.gain.clamp(1.0, max_agc);
        if (self.gain - 1.0).abs() > f32::EPSILON {
            for sample in samples.iter_mut() {
                // RC10: soft limiter, bukan hard-clip.
                *sample = soft_limit(*sample * self.gain);
            }
        }
        self.gain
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
    /// Kontinuasi alami segmen analisis terakhir (256 frame
    /// stereo) sebagai target pencarian WSOLA berikutnya.
    wsola_target: Vec<f32>,
}

impl StereoTimeStretch {
    pub const WINDOW: usize = 2048;
    pub const HOP: usize = 512;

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
    }

    pub fn speed(&self) -> f64 {
        self.speed
    }

    pub fn push(&mut self, interleaved_stereo: &[f32]) {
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

    /// Kuras semua sisa sesudah input terakhir.
    pub fn finish(&mut self) {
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

    pub fn queued_output_frames(&self) -> usize {
        self.output.len() / 2
    }

    fn wsola_search(&self, nominal: i64, available_end: u64) -> u64 {
        const SEARCH: i64 = 128;
        const COMPARE: usize = 512;
        let low = (nominal - SEARCH).max(self.input_start as i64);
        let high =
            (nominal + SEARCH).min((available_end as i64 - Self::WINDOW as i64).max(nominal));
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
            for frame in 0..COMPARE {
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
            if nominal < 0 || (nominal as u64 + Self::WINDOW as u64 > available_end && !flush) {
                break;
            }
            if nominal as u64 >= self.received_frames {
                break;
            }
            // RC10 WSOLA sungguhan: cari offset analisis di
            // sekitar nominal yang paling selaras fase dengan
            // ekor overlap yang sudah tersintesis. OLA polos
            // membatalkan fase (RMS sinus 440 Hz @0,5x jatuh ke
            // 0,23x); pencarian korelasi silang ±384 frame
            // dengan panjang banding 256 frame menjaga RMS ~1,0.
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
            for frame in 0..512usize {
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
            // Buang input yang sudah dilewati posisi analisis.
            let keep_from = (self.analysis_pos.floor() as u64).min(available_end);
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
            assert!(
                (0.85..=1.15).contains(&ratio),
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
