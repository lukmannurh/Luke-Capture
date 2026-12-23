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
        .map(|sample| clamp_sample(*sample * gain))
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
        *sample = clamp_sample(system_sample * system_gain + microphone_sample * microphone_gain);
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
}
