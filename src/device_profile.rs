//! Profil adaptif perangkat (RC7 Tahap 2, master prompt Bagian 2).
//!
//! Deteksi lokal sekali saat startup, tanpa jaringan dan tanpa polling:
//! refresh/resolusi layar (`EnumDisplaySettingsW`), logical core,
//! RAM (`GlobalMemoryStatusEx`), build OS (`RtlGetVersion`), dan probe
//! encoder H.264 hardware (`MFTEnumEx` lewat `encode::windows`, yang
//! juga menyediakan fallback software bila frame pertama gagal).
//! Hasilnya hanya *rekomendasi* preset/FPS — pengguna tetap bebas
//! memilih nilai lain; tidak ada kunci paksa.

use crate::capture::{CaptureBackend, backend_chain, supports_exclude_from_capture};
use crate::config::RecordingConfig;
use std::sync::OnceLock;

/// Kelas spek perangkat untuk rekomendasi rekaman.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecClass {
    /// CPU/iGPU lama atau RAM kecil (mis. i3 Gen 2 / 8 GB / LTSC).
    Rendah,
    /// Mesin modern biasa.
    Menengah,
    /// CPU banyak core + RAM lega + encoder hardware.
    Tinggi,
}

impl SpecClass {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Rendah => "Hemat",
            Self::Menengah => "Seimbang",
            Self::Tinggi => "Performa",
        }
    }

    pub fn label_lang(self, language: &str) -> &'static str {
        if language == "en" {
            match self {
                Self::Rendah => "Saver",
                Self::Menengah => "Balanced",
                Self::Tinggi => "Performance",
            }
        } else {
            self.label()
        }
    }
}

/// Vendor encoder H.264 hardware hasil probe `MFTEnumEx`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HwEncoderVendor {
    QuickSync,
    Nvenc,
    Amf,
    Lainnya,
}

impl HwEncoderVendor {
    pub const fn label(self) -> &'static str {
        match self {
            Self::QuickSync => "Quick Sync",
            Self::Nvenc => "NVENC",
            Self::Amf => "AMF",
            Self::Lainnya => "hardware",
        }
    }
}

/// Klasifikasi vendor dari nama ramah MFT encoder hardware.
pub fn classify_hw_encoder_name(name: &str) -> HwEncoderVendor {
    let lower = name.to_ascii_lowercase();
    if lower.contains("quick sync") || lower.contains("intel") {
        HwEncoderVendor::QuickSync
    } else if lower.contains("nvidia") || lower.contains("nvenc") {
        HwEncoderVendor::Nvenc
    } else if lower.contains("amd") || lower.contains("amf") || lower.contains("radeon") {
        HwEncoderVendor::Amf
    } else {
        HwEncoderVendor::Lainnya
    }
}

/// Fakta perangkat mentah hasil deteksi lokal. Semua field boleh
/// 0/kosong bila deteksi gagal; rekomendasi tetap aman (paling ringan).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceFacts {
    pub logical_cores: u32,
    /// Total RAM fisik byte; 0 = tidak terbaca.
    pub total_ram_bytes: u64,
    /// Refresh rate monitor utama Hz; 0 = tidak terbaca.
    pub refresh_hz: u32,
    pub screen_width: u32,
    pub screen_height: u32,
    /// Build Windows (mis. 17763 LTSC 2019, 19041 = 2004); 0 = tidak terbaca.
    pub os_build: u32,
    /// Nama MFT encoder H.264 hardware terdaftar (Quick Sync/NVENC/AMF).
    pub hw_encoder_names: Vec<String>,
}

impl DeviceFacts {
    pub fn hw_encoder_vendor(&self) -> Option<HwEncoderVendor> {
        self.hw_encoder_names
            .first()
            .map(|name| classify_hw_encoder_name(name))
    }

    pub fn has_hw_encoder(&self) -> bool {
        !self.hw_encoder_names.is_empty()
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

/// Mapping spek -> kelas. Spek rendah menang lebih dulu: laptop lama
/// dengan Quick Sync jadul tetap direkomendasikan Hemat (encoder
/// hardware hanya dipakai bila lulus uji frame pertama di writer).
pub fn classify_spec(facts: &DeviceFacts) -> SpecClass {
    let ram_known = facts.total_ram_bytes > 0;
    if facts.logical_cores <= 4 || (ram_known && facts.total_ram_bytes <= 8 * GIB) {
        return SpecClass::Rendah;
    }
    if facts.logical_cores >= 8
        && ram_known
        && facts.total_ram_bytes >= 16 * GIB
        && facts.has_hw_encoder()
    {
        return SpecClass::Tinggi;
    }
    SpecClass::Menengah
}

/// Pilihan FPS yang ditawarkan untuk kelas + refresh layar.
/// Rendah: 24|30|60. Menengah–tinggi mengikuti layar: basis
/// 24|30|60, ditambah 90 bila layar >= 90 Hz dan 120 bila >= 120 Hz.
pub fn fps_options(class: SpecClass, refresh_hz: u32) -> Vec<u32> {
    let mut options = vec![24, 30, 60];
    if class != SpecClass::Rendah {
        if refresh_hz >= 90 {
            options.push(90);
        }
        if refresh_hz >= 120 {
            options.push(120);
        }
    }
    options
}

/// Snap FPS ke pilihan terdekat; seri memilih beban lebih rendah.
pub fn clamp_fps_to_options(fps: u32, options: &[u32]) -> u32 {
    let mut best = options.first().copied().unwrap_or(30);
    for candidate in options {
        if fps.abs_diff(*candidate) < fps.abs_diff(best) {
            best = *candidate;
        }
    }
    best
}

/// Catatan halus frame drop: hanya bila pengguna memilih 60+ FPS di
/// perangkat spek rendah. Rekomendasi, bukan larangan.
pub fn frame_drop_note_needed(class: SpecClass, fps: u32) -> bool {
    class == SpecClass::Rendah && fps >= 60
}

/// Rekomendasi rekaman untuk satu perangkat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceProfile {
    pub facts: DeviceFacts,
    pub class: SpecClass,
    /// Preset config yang direkomendasikan: "hemat"/"seimbang"/"tajam".
    pub recommended_preset: &'static str,
    pub recommended_fps: u32,
    pub fps_options: Vec<u32>,
    /// Rantai backend tangkap layar WGC -> DXGI -> GDI sesuai build OS.
    pub capture_chain: Vec<CaptureBackend>,
    /// `WDA_EXCLUDEFROMCAPTURE` didukung build ini (Win10 2004+).
    pub exclude_from_capture_supported: bool,
}

impl DeviceProfile {
    pub fn from_facts(facts: DeviceFacts) -> Self {
        let class = classify_spec(&facts);
        let (recommended_preset, recommended_fps) = match class {
            SpecClass::Rendah => ("hemat", 30),
            SpecClass::Menengah => ("seimbang", 60),
            SpecClass::Tinggi => ("tajam", 60),
        };
        let options = fps_options(class, facts.refresh_hz);
        let capture_chain = backend_chain(facts.os_build);
        let exclude = supports_exclude_from_capture(facts.os_build);
        Self {
            facts,
            class,
            recommended_preset,
            recommended_fps,
            fps_options: options,
            capture_chain,
            exclude_from_capture_supported: exclude,
        }
    }

    /// Deteksi perangkat ini sekali, lalu cache seumur proses.
    /// Tanpa jaringan, tanpa polling latar.
    pub fn detect() -> &'static Self {
        static PROFILE: OnceLock<DeviceProfile> = OnceLock::new();
        PROFILE.get_or_init(|| {
            let profile = Self::from_facts(detect_facts());
            crate::logging::log(&format!(
                "device-profile: {} (cores={} ram={}GiB layar={}x{}@{}Hz build={} hw=[{}] chain={:?} exclude={})",
                profile.summary_line(),
                profile.facts.logical_cores,
                profile.facts.total_ram_bytes / GIB,
                profile.facts.screen_width,
                profile.facts.screen_height,
                profile.facts.refresh_hz,
                profile.facts.os_build,
                profile.facts.hw_encoder_names.join(", "),
                profile
                    .capture_chain
                    .iter()
                    .map(|backend| backend.name())
                    .collect::<Vec<_>>(),
                profile.exclude_from_capture_supported,
            ));
            profile
        })
    }

    /// Satu baris ringkas untuk Pre-Record & Pengaturan (ID).
    pub fn summary_line(&self) -> String {
        self.summary_line_lang("id")
    }

    /// Varian mengikuti `config.language` (RC7 Tahap 4, master 1.3).
    pub fn summary_line_lang(&self, language: &str) -> String {
        let pick = |id: &'static str, en: &'static str| crate::config::pick(language, id, en);
        let preset_label = match self.recommended_preset {
            "hemat" => "720p",
            "seimbang" => "1080p",
            _ => pick("native tajam", "sharp native"),
        };
        let encoder = match self.facts.hw_encoder_vendor() {
            Some(vendor) => format!("HW encoder {}", vendor.label()),
            None => pick("encoder software", "software encoder").to_string(),
        };
        let refresh = if self.facts.refresh_hz > 0 {
            format!(
                ", {} {} Hz",
                pick("layar", "display"),
                self.facts.refresh_hz
            )
        } else {
            String::new()
        };
        format!(
            "{}: {} — {} {} FPS, {}{}",
            pick("Otomatis", "Automatic"),
            self.class.label_lang(language),
            preset_label,
            self.recommended_fps,
            encoder,
            refresh
        )
    }

    /// Terapkan rekomendasi ke config rekaman (tombol Reset ke
    /// Rekomendasi Perangkat). Hanya preset + FPS; audio/volume dan
    /// pilihan lain pengguna tidak disentuh.
    pub fn apply_recommendation(&self, recording: &mut RecordingConfig) {
        recording.preset = self.recommended_preset.to_string();
        recording.fps = self.recommended_fps;
    }

    /// FPS efektif untuk rekaman: pilihan pengguna di-snap ke pilihan
    /// perangkat ini (mis. 120 di layar 60 Hz -> 60), bukan dipaksa
    /// ke rekomendasi.
    pub fn effective_fps(&self, requested: u32) -> u32 {
        clamp_fps_to_options(requested, &self.fps_options)
    }
}

fn detect_facts() -> DeviceFacts {
    // mut hanya dipakai fill() di Windows.
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut facts = DeviceFacts {
        logical_cores: std::thread::available_parallelism()
            .map(|cores| cores.get() as u32)
            .unwrap_or(0),
        ..DeviceFacts::default()
    };
    #[cfg(windows)]
    windows_detect::fill(&mut facts);
    facts
}

#[cfg(windows)]
mod windows_detect {
    //! FFI Win32 langsung untuk tiga API deteksi, agar tidak bergantung
    //! pada feature flag crate `windows`. Semua panggilan read-only,
    //! sekali saat startup.

    use super::DeviceFacts;

    /// `DEVMODEW` (WinUser.h), layout penuh 220 byte.
    #[repr(C)]
    struct DevModeW {
        dm_device_name: [u16; 32],
        dm_spec_version: u16,
        dm_driver_version: u16,
        dm_size: u16,
        dm_driver_extra: u16,
        dm_fields: u32,
        // Union posisi/orientasi/skala/cetak (16 byte).
        anonymous1: [u8; 16],
        dm_color: i16,
        dm_duplex: i16,
        dm_y_resolution: i16,
        dm_tt_option: i16,
        dm_collate: i16,
        dm_form_name: [u16; 32],
        dm_log_pixels: u16,
        dm_bits_per_pel: u32,
        dm_pels_width: u32,
        dm_pels_height: u32,
        // Union dmDisplayFlags / dmNup.
        dm_display_flags: u32,
        dm_display_frequency: u32,
        dm_icm_method: u32,
        dm_icm_intent: u32,
        dm_media_type: u32,
        dm_dither_type: u32,
        dm_reserved1: u32,
        dm_reserved2: u32,
        dm_panning_width: u32,
        dm_panning_height: u32,
    }

    /// `MEMORYSTATUSEX` (Sysinfoapi.h).
    #[repr(C)]
    #[derive(Default)]
    struct MemoryStatusEx {
        dw_length: u32,
        dw_memory_load: u32,
        ull_total_phys: u64,
        ull_avail_phys: u64,
        ull_total_page_file: u64,
        ull_avail_page_file: u64,
        ull_total_virtual: u64,
        ull_avail_virtual: u64,
        ull_avail_extended_virtual: u64,
    }

    /// `RTL_OSVERSIONINFOW` (wdm.h) untuk `RtlGetVersion`, yang tidak
    /// dibohongi manifest kompatibilitas seperti `GetVersionExW`.
    #[repr(C)]
    struct RtlOsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    const ENUM_CURRENT_SETTINGS: u32 = 0xFFFF_FFFF;

    #[link(name = "user32")]
    // SAFETY: deklarasi FFI read-only (EnumDisplaySettingsW/
    // GlobalMemoryStatusEx/RtlGetVersion); layout struct sesuai
    // dokumentasi Win32 dan buffer dimiliki pemanggil.
    unsafe extern "system" {
        fn EnumDisplaySettingsW(
            device_name: *const u16,
            mode_num: u32,
            dev_mode: *mut DevModeW,
        ) -> i32;
    }

    #[link(name = "kernel32")]
    // SAFETY: deklarasi FFI Win32; tanda tangan sesuai dokumentasi OS, pemanggil wajib memenuhi invariant tiap fungsi.
    unsafe extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }

    #[link(name = "ntdll")]
    // SAFETY: FFI declaration matching the documented ntdll ABI;
    // callers pass a sized, zeroed version struct.
    unsafe extern "system" {
        fn RtlGetVersion(version_information: *mut RtlOsVersionInfoW) -> i32;
    }

    pub fn fill(facts: &mut DeviceFacts) {
        // SAFETY: struct lokal di-zero-kan, dm_size diisi ukuran struct,
        // pointer hanya dipakai selama panggilan sinkron ini.
        unsafe {
            let mut dev_mode: DevModeW = std::mem::zeroed();
            dev_mode.dm_size = std::mem::size_of::<DevModeW>() as u16;
            if EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, &mut dev_mode) != 0 {
                facts.screen_width = dev_mode.dm_pels_width;
                facts.screen_height = dev_mode.dm_pels_height;
                // 0/1 berarti "default hardware", bukan refresh nyata.
                if dev_mode.dm_display_frequency > 1 {
                    facts.refresh_hz = dev_mode.dm_display_frequency;
                }
            }
        }
        // SAFETY: dw_length diisi sebelum panggilan; buffer lokal.
        unsafe {
            let mut status = MemoryStatusEx {
                dw_length: std::mem::size_of::<MemoryStatusEx>() as u32,
                ..MemoryStatusEx::default()
            };
            if GlobalMemoryStatusEx(&mut status) != 0 {
                facts.total_ram_bytes = status.ull_total_phys;
            }
        }
        // SAFETY: ukuran struct diisi; buffer lokal 276 byte.
        unsafe {
            let mut version: RtlOsVersionInfoW = std::mem::zeroed();
            version.dw_os_version_info_size = std::mem::size_of::<RtlOsVersionInfoW>() as u32;
            if RtlGetVersion(&mut version) >= 0 {
                facts.os_build = version.dw_build_number;
            }
        }
        if facts.os_build == 0 {
            // Cadangan: build dari registry (jalur lama yang terbukti).
            facts.os_build = crate::capture::windows::windows_build_number();
        }
        // Probe MFTEnumEx encoder H.264 hardware (Quick Sync/NVENC/AMF).
        // Enumerasi saja, tidak mengaktifkan transform; writer tetap
        // fallback ke software bila frame pertama hardware gagal.
        let probe = crate::encode::windows::probe_hardware_h264_encoders();
        facts.hw_encoder_names = probe.encoders;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts(cores: u32, ram_gib: u64, refresh: u32, hw: &[&str]) -> DeviceFacts {
        DeviceFacts {
            logical_cores: cores,
            total_ram_bytes: ram_gib * GIB,
            refresh_hz: refresh,
            screen_width: 1366,
            screen_height: 768,
            os_build: 17763,
            hw_encoder_names: hw.iter().map(|name| name.to_string()).collect(),
        }
    }

    #[test]
    fn laptop_jadul_i3_gen2_direkomendasikan_hemat_720p_30fps() {
        // i3 Gen 2: 4 logical core, 8 GB, layar 60 Hz, LTSC 2019.
        let profile = DeviceProfile::from_facts(facts(4, 8, 60, &[]));
        assert_eq!(profile.class, SpecClass::Rendah);
        assert_eq!(profile.recommended_preset, "hemat");
        assert_eq!(profile.recommended_fps, 30);
        assert_eq!(profile.fps_options, vec![24, 30, 60]);
        assert!(profile.summary_line().contains("Hemat — 720p 30 FPS"));
        assert!(
            profile
                .summary_line_lang("en")
                .contains("Automatic: Saver — 720p 30 FPS")
        );
        // LTSC 2019: tanpa WGC interop & tanpa exclude-from-capture.
        assert_eq!(
            profile.capture_chain,
            vec![
                CaptureBackend::DxgiDesktopDuplication,
                CaptureBackend::GdiBitBlt
            ]
        );
        assert!(!profile.exclude_from_capture_supported);
    }

    #[test]
    fn spek_rendah_tetap_rendah_walau_ada_quick_sync_jadul() {
        let profile =
            DeviceProfile::from_facts(facts(4, 8, 60, &["Intel Quick Sync H.264 Encoder"]));
        assert_eq!(profile.class, SpecClass::Rendah);
        assert_eq!(profile.recommended_fps, 30);
        assert_eq!(
            profile.facts.hw_encoder_vendor(),
            Some(HwEncoderVendor::QuickSync)
        );
    }

    #[test]
    fn pc_modern_144hz_direkomendasikan_60fps_dan_pilihan_sampai_120() {
        let mut modern = facts(16, 32, 144, &["NVIDIA NVENC H.264 Encoder"]);
        modern.os_build = 22631;
        modern.screen_width = 2560;
        modern.screen_height = 1440;
        let profile = DeviceProfile::from_facts(modern);
        assert_eq!(profile.class, SpecClass::Tinggi);
        assert_eq!(profile.recommended_preset, "tajam");
        assert_eq!(profile.recommended_fps, 60);
        assert_eq!(profile.fps_options, vec![24, 30, 60, 90, 120]);
        assert!(profile.summary_line().contains("NVENC"));
        assert!(profile.summary_line().contains("144 Hz"));
        assert_eq!(
            profile.capture_chain.first(),
            Some(&CaptureBackend::WindowsGraphicsCapture)
        );
        assert!(profile.exclude_from_capture_supported);
    }

    #[test]
    fn spek_menengah_seimbang_1080p_60fps() {
        let profile = DeviceProfile::from_facts(facts(8, 16, 60, &[]));
        assert_eq!(profile.class, SpecClass::Menengah);
        assert_eq!(profile.recommended_preset, "seimbang");
        assert_eq!(profile.recommended_fps, 60);
        assert_eq!(profile.fps_options, vec![24, 30, 60]);
    }

    #[test]
    fn fps_mengikuti_refresh_layar() {
        assert_eq!(fps_options(SpecClass::Menengah, 0), vec![24, 30, 60]);
        assert_eq!(fps_options(SpecClass::Menengah, 75), vec![24, 30, 60]);
        assert_eq!(fps_options(SpecClass::Menengah, 90), vec![24, 30, 60, 90]);
        assert_eq!(
            fps_options(SpecClass::Tinggi, 120),
            vec![24, 30, 60, 90, 120]
        );
        // Rendah tidak ditawari 90/120 walau monitor eksternal kencang.
        assert_eq!(fps_options(SpecClass::Rendah, 240), vec![24, 30, 60]);
    }

    #[test]
    fn clamp_fps_ke_pilihan_perangkat() {
        let options = [24, 30, 60];
        assert_eq!(clamp_fps_to_options(120, &options), 60);
        assert_eq!(clamp_fps_to_options(999, &options), 60);
        assert_eq!(clamp_fps_to_options(0, &options), 24);
        assert_eq!(
            clamp_fps_to_options(45, &options),
            30,
            "seri ke beban rendah"
        );
        assert_eq!(clamp_fps_to_options(90, &[24, 30, 60, 90, 120]), 90);
        assert_eq!(clamp_fps_to_options(30, &[]), 30);
    }

    #[test]
    fn catatan_frame_drop_hanya_60fps_di_spek_rendah() {
        assert!(frame_drop_note_needed(SpecClass::Rendah, 60));
        assert!(!frame_drop_note_needed(SpecClass::Rendah, 30));
        assert!(!frame_drop_note_needed(SpecClass::Menengah, 60));
        assert!(!frame_drop_note_needed(SpecClass::Tinggi, 120));
    }

    #[test]
    fn vendor_encoder_dari_nama_mft() {
        assert_eq!(
            classify_hw_encoder_name("Intel(R) Quick Sync Video H.264 Encoder"),
            HwEncoderVendor::QuickSync
        );
        assert_eq!(
            classify_hw_encoder_name("NVIDIA H.264 Encoder"),
            HwEncoderVendor::Nvenc
        );
        assert_eq!(
            classify_hw_encoder_name("AMDh264Encoder"),
            HwEncoderVendor::Amf
        );
        assert_eq!(
            classify_hw_encoder_name("Encoder Misterius"),
            HwEncoderVendor::Lainnya
        );
    }

    #[test]
    fn reset_rekomendasi_hanya_preset_dan_fps() {
        let profile = DeviceProfile::from_facts(facts(4, 8, 60, &[]));
        let mut recording = RecordingConfig {
            preset: "tajam".to_string(),
            fps: 60,
            microphone: true,
            ..RecordingConfig::default()
        };
        profile.apply_recommendation(&mut recording);
        assert_eq!(recording.preset, "hemat");
        assert_eq!(recording.fps, 30);
        assert!(recording.microphone, "pilihan audio tidak disentuh reset");
    }
}
