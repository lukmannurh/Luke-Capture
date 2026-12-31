#![allow(clippy::items_after_test_module)]
use std::time::{SystemTime, UNIX_EPOCH};

/// Keputusan simpan hasil capture/rekaman (toggle "Selalu tanya lokasi
/// simpan" / Save As di Settings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveDecision {
    /// Tampilkan dialog Save As; dialog dibuka di folder ini.
    PromptSaveAs {
        initial_directory: std::path::PathBuf,
    },
    /// Simpan langsung tanpa dialog ke folder ini.
    SaveDirectly { directory: std::path::PathBuf },
}

/// `always_ask` = toggle Save As. Folder awal dialog/direktori langsung =
/// folder simpan terakhir bila ada dan tidak kosong, selain itu folder
/// default. Folder default wajib path aktual (tidak kosong) dari pemanggil.
pub fn save_decision(
    always_ask: bool,
    last_save_folder: Option<&std::path::Path>,
    default_folder: &std::path::Path,
) -> SaveDecision {
    let folder = last_save_folder
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(default_folder)
        .to_path_buf();
    if always_ask {
        SaveDecision::PromptSaveAs {
            initial_directory: folder,
        }
    } else {
        SaveDecision::SaveDirectly { directory: folder }
    }
}

/// Format pola nama file dari epoch detik UTC + offset zona waktu detik.
/// Dipakai `timestamp_stem` dan unit test WIB (UTC+7) yang deterministik.
/// Argumen `explorer.exe /select,"<path>"` yang aman untuk path berspasi.
///
/// `B10-N7`: dulu argumen dibentuk tanpa tanda kutip, sehingga
/// `C:\Users\Lukman Nurhakim\...` dibaca explorer sebagai dua argumen dan
/// jendela yang terbuka bukan folder berkasnya.
pub fn explorer_select_argument(path: &std::path::Path) -> String {
    // A double quote cannot occur in a Windows file name; strip it
    // anyway so the quoted argument can never break out.
    let text = path.display().to_string().replace('"', "");
    format!("/select,\"{text}\"")
}

/// Lossless variant for paths that are not valid Unicode: the raw
/// OsStr is embedded instead of a lossy display conversion.
pub fn explorer_select_argument_os(path: &std::path::Path) -> std::ffi::OsString {
    let mut arg = std::ffi::OsString::from("/select,\"");
    arg.push(path.as_os_str());
    arg.push("\"");
    arg
}

pub fn timestamp_stem_at(pattern: &str, epoch_seconds: u64, offset_seconds: i64) -> String {
    let (year, month, day, hour, minute, second) =
        local_parts_with_offset(epoch_seconds, offset_seconds);
    pattern
        .replace("%Y", &format!("{year:04}"))
        .replace("%m", &format!("{month:02}"))
        .replace("%d", &format!("{day:02}"))
        .replace("%H", &format!("{hour:02}"))
        .replace("%M", &format!("{minute:02}"))
        .replace("%S", &format!("{second:02}"))
}

pub fn timestamp_stem(pattern: &str) -> String {
    // M1 intentionally supports the documented default pattern without a
    // date/time dependency. Unknown tokens are left visible rather than
    // silently producing a misleading filename.
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or_default();
    let (year, month, day, hour, minute, second) = local_parts(seconds);
    pattern
        .replace("%Y", &format!("{year:04}"))
        .replace("%m", &format!("{month:02}"))
        .replace("%d", &format!("{day:02}"))
        .replace("%H", &format!("{hour:02}"))
        .replace("%M", &format!("{minute:02}"))
        .replace("%S", &format!("{second:02}"))
}

fn utc_parts(seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let hour = (day_seconds / 3_600) as u32;
    let minute = ((day_seconds % 3_600) / 60) as u32;
    let second = (day_seconds % 60) as u32;

    // Civil-from-days algorithm, Howard Hinnant.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day, hour, minute, second)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wib_timestamp_is_utc_plus_seven() {
        assert_eq!(local_parts_with_offset(0, 7 * 3600), (1970, 1, 1, 7, 0, 0));
    }

    #[test]
    fn save_as_toggle_on_prompts_at_last_folder() {
        let last = std::path::Path::new("C:/Users/Lukman/Pictures/Terakhir");
        let default = std::path::Path::new("C:/Users/Lukman/Pictures/Luke Capture");
        assert_eq!(
            save_decision(true, Some(last), default),
            SaveDecision::PromptSaveAs {
                initial_directory: last.to_path_buf()
            }
        );
        // Belum pernah simpan: dialog dibuka di folder default aktual.
        assert_eq!(
            save_decision(true, None, default),
            SaveDecision::PromptSaveAs {
                initial_directory: default.to_path_buf()
            }
        );
        // Folder terakhir kosong dianggap belum ada.
        assert_eq!(
            save_decision(true, Some(std::path::Path::new("")), default),
            SaveDecision::PromptSaveAs {
                initial_directory: default.to_path_buf()
            }
        );
    }

    #[test]
    fn save_as_toggle_off_saves_directly() {
        let last = std::path::Path::new("D:/Hasil");
        let default = std::path::Path::new("C:/Users/Lukman/Pictures/Luke Capture");
        assert_eq!(
            save_decision(false, Some(last), default),
            SaveDecision::SaveDirectly {
                directory: last.to_path_buf()
            }
        );
        assert_eq!(
            save_decision(false, None, default),
            SaveDecision::SaveDirectly {
                directory: default.to_path_buf()
            }
        );
    }

    #[test]
    fn wib_timestamp_stem_known_epoch_and_date_rollover() {
        // 2023-11-14 22:13:20 UTC = 2023-11-15 05:13:20 WIB (UTC+7).
        assert_eq!(
            timestamp_stem_at("capture-%Y-%m-%d_%H-%M-%S", 1_700_000_000, 7 * 3600),
            "capture-2023-11-15_05-13-20"
        );
        // Epoch 0 UTC = 1970-01-01 07:00:00 WIB.
        assert_eq!(
            timestamp_stem_at("%Y-%m-%d_%H-%M-%S", 0, 7 * 3600),
            "1970-01-01_07-00-00"
        );
        // 2023-12-31 17:30:00 UTC = 2024-01-01 00:30:00 WIB (ganti tahun).
        assert_eq!(
            timestamp_stem_at("%Y-%m-%d_%H-%M-%S", 1_704_043_800, 7 * 3600),
            "2024-01-01_00-30-00"
        );
    }

    #[test]
    fn utc_conversion_known_epoch() {
        assert_eq!(utc_parts(0), (1970, 1, 1, 0, 0, 0));
        assert_eq!(utc_parts(1_700_000_000), (2023, 11, 14, 22, 13, 20));
    }
}

#[allow(clippy::needless_return)]
pub fn local_parts(_seconds: u64) -> (i64, u32, u32, u32, u32, u32) {
    #[cfg(windows)]
    {
        #[repr(C)]
        #[derive(Default)]
        struct SystemTime {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        // SAFETY: deklarasi FFI Win32; pemanggil menjaga buffer
        // tetap hidup selama panggilan sinkron.
        unsafe extern "system" {
            fn GetLocalTime(time: *mut SystemTime);
        }
        let mut time = SystemTime::default();
        unsafe { GetLocalTime(&mut time) };
        return (
            time.year as i64,
            time.month as u32,
            time.day as u32,
            time.hour as u32,
            time.minute as u32,
            time.second as u32,
        );
    }
    #[cfg(not(windows))]
    {
        // Tests inject offset through local_parts_with_offset; runtime Linux is test-only.
        utc_parts(_seconds)
    }
}

#[allow(clippy::needless_return)]
pub fn local_parts_with_offset(
    seconds: u64,
    offset_seconds: i64,
) -> (i64, u32, u32, u32, u32, u32) {
    utc_parts((seconds as i64 + offset_seconds).max(0) as u64)
}

#[cfg(test)]
mod rc12_explorer_select_tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn path_berspasi_dikutip() {
        let arg = explorer_select_argument(Path::new(r"C:\Users\Lukman Nurhakim\Videos\klip.mp4"));
        assert_eq!(
            arg,
            "/select,\"C:\\Users\\Lukman Nurhakim\\Videos\\klip.mp4\""
        );
        assert!(arg.starts_with("/select,\""));
        assert!(arg.ends_with('"'));
    }

    #[test]
    fn path_dengan_kutip_tidak_keluar_dari_argumen() {
        let arg = explorer_select_argument(Path::new(r#"C:\temp\a"b.mp4"#));
        assert_eq!(arg, "/select,\"C:\\temp\\ab.mp4\"");
        let arg_os = explorer_select_argument_os(Path::new(r"C:\temp\a b.mp4"));
        assert_eq!(
            arg_os,
            std::ffi::OsString::from("/select,\"C:\\temp\\a b.mp4\"")
        );
    }

    #[test]
    fn path_tanpa_spasi_tetap_dikutip() {
        let arg = explorer_select_argument(Path::new(r"C:\temp\a.mp4"));
        assert_eq!(arg, "/select,\"C:\\temp\\a.mp4\"");
    }
}
