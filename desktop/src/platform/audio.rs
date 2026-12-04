//! Native Windows MP3 audio preview player using winmm.dll MCI (no external crates).

use std::path::Path;

#[cfg(windows)]
#[link(name = "winmm")]
unsafe extern "system" {
    fn mciSendStringW(
        lpsz_command: *const u16,
        lpsz_return_string: *mut u16,
        cch_return: u32,
        hwnd_callback: *mut core::ffi::c_void,
    ) -> u32;
}

const PREVIEW_ALIAS: &str = "rolauncher_preview";

#[cfg(windows)]
fn send_mci(command: &str) -> Result<(), String> {
    let wide: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
    let rc =
        unsafe { mciSendStringW(wide.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("Windows audio preview failed (MCI error {rc})."))
    }
}

/// Stops any active in-app audio preview.
pub fn stop() {
    #[cfg(windows)]
    {
        let _ = send_mci(&format!("stop {PREVIEW_ALIAS}"));
        let _ = send_mci(&format!("close {PREVIEW_ALIAS}"));
    }
}

/// Plays a validated MP3 file located strictly inside `<data_dir>/customization/assets`.
pub fn play_mp3(data_dir: &Path, storage_file: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        if storage_file.is_empty()
            || storage_file.contains('/')
            || storage_file.contains('\\')
            || storage_file.contains("..")
            || !storage_file.to_ascii_lowercase().ends_with(".mp3")
        {
            return Err("In-app audio preview is only available for validated MP3 files.".into());
        }

        let assets_dir = data_dir
            .join("customization")
            .join("assets")
            .canonicalize()
            .map_err(|_| "Customization asset cache is unavailable.".to_string())?;
        let file_path = assets_dir
            .join(storage_file)
            .canonicalize()
            .map_err(|_| "Audio preview file is missing.".to_string())?;
        if file_path.parent() != Some(assets_dir.as_path()) || !file_path.is_file() {
            return Err("Audio preview file is outside managed storage.".into());
        }

        let path_str = file_path.to_string_lossy();
        // Strip Windows extended-length prefix (\\?\) for MCI compatibility.
        let clean_path = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
        if clean_path.contains('"') || clean_path.chars().any(char::is_control) {
            return Err("Audio preview path contains unsupported characters.".into());
        }

        stop();
        send_mci(&format!(
            "open \"{clean_path}\" type mpegvideo alias {PREVIEW_ALIAS}"
        ))?;
        if let Err(err) = send_mci(&format!("play {PREVIEW_ALIAS} from 0")) {
            stop();
            return Err(err);
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (data_dir, storage_file);
        Err("In-app audio preview requires Windows.".into())
    }
}
