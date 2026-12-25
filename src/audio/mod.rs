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
    /// 150% (RC7 Tahap 2). Mute memaksa gain efektif 0 tanpa
    /// menghapus nilai slider pengguna.
    pub fn from_volume_percent(percent: u32, muted: bool) -> Self {
        Self {
            gain: volume_percent_to_gain(percent),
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

/// Batas slider volume Pre-Record: 0% (senyap) sampai boost 150%.
pub const MAX_VOLUME_PERCENT: u32 = 150;
/// Langkah tombol -/+ slider volume.
pub const VOLUME_STEP_PERCENT: u32 = 5;

pub fn clamp_volume_percent(percent: u32) -> u32 {
    percent.min(MAX_VOLUME_PERCENT)
}

/// Persen slider -> gain linear PCM: 0% = 0,0; 100% = 1,0; 150% = 1,5.
pub fn volume_percent_to_gain(percent: u32) -> f32 {
    clamp_volume_percent(percent) as f32 / 100.0
}

/// Tombol -/+ slider: langkah tetap, berhenti tepat di 0%/150%.
pub fn step_volume_percent(percent: u32, up: bool) -> u32 {
    let percent = clamp_volume_percent(percent);
    if up {
        clamp_volume_percent(percent.saturating_add(VOLUME_STEP_PERCENT))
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
/// Mono is duplicated. Sources with more than two channels use the first two
/// channels, which matches the recorder's stereo AAC target and avoids a
/// costly surround downmix on old hardware. Invalid formats and incomplete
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

        for channel in 0..TARGET_CHANNELS as usize {
            let source_channel = if channels == 1 { 0 } else { channel };
            let a = input[first * channels + source_channel];
            let b = input[second * channels + source_channel];
            output.push(clamp_sample(a + (b - a) * fraction));
        }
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
            for channel in 0..TARGET_CHANNELS as usize {
                let source_channel = if channels == 1 { 0 } else { channel };
                let a = self.sample_at(first, source_channel);
                let b = self.sample_at((first + 1).min(self.received_frames - 1), source_channel);
                output.push(clamp_sample(a + (b - a) * fraction));
            }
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
    if block_align < channels * sample_bytes {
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
}
