//! Package MD5 verification, required installation integrity checks, disk-space checks,
//! and Windows Authenticode publisher signature verification.

use crate::roblox_install::is_reparse_or_symlink;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;

/// Critical Roblox WindowsPlayer binaries and configuration files required for a healthy install.
pub const REQUIRED_PLAYER_FILES: &[&str] = &[
    "RobloxPlayerBeta.exe",
    "RobloxPlayerBeta.dll",
    "RobloxCrashHandler.exe",
    "WebView2Loader.dll",
    "AppSettings.xml",
];

/// Required subdirectories in a complete WindowsPlayer installation.
pub const REQUIRED_PLAYER_DIRS: &[&str] = &["content", "shaders", "ssl"];

/// Binaries whose Authenticode publisher signature is verified before execution or promotion.
pub const SIGNED_PLAYER_BINARIES: &[(&str, &str)] = &[
    ("RobloxPlayerBeta.exe", "Roblox Corporation"),
    ("RobloxPlayerBeta.dll", "Roblox Corporation"),
    ("RobloxCrashHandler.exe", "Roblox Corporation"),
    ("WebView2Loader.dll", "Microsoft Corporation"),
];

/// Integrity report for a managed or official Roblox Player version directory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IntegrityReport {
    pub healthy: bool,
    pub missing_files: Vec<String>,
    pub missing_dirs: Vec<String>,
    pub damaged_files: Vec<String>,
    pub signature_failures: Vec<String>,
    pub summary: String,
}

/// Authenticode verification mode (native Windows WinVerifyTrust vs test override).
#[derive(Clone, Copy)]
pub enum AuthenticodePolicy {
    NativeWindows,
    #[cfg(test)]
    MockFn(fn(&Path, &str) -> Result<(), String>),
}

impl AuthenticodePolicy {
    pub fn verify(&self, path: &Path, expected_publisher: &str) -> Result<(), String> {
        match self {
            Self::NativeWindows => verify_authenticode_publisher(path, expected_publisher),
            #[cfg(test)]
            Self::MockFn(f) => f(path, expected_publisher),
        }
    }
}

/// Checks required files, directories, symlinks/reparse traps, and `AppSettings.xml` in `version_dir`.
pub fn verify_installation_files(version_dir: &Path, auth: AuthenticodePolicy) -> IntegrityReport {
    let mut report = IntegrityReport::default();

    if !version_dir.is_dir() || is_reparse_or_symlink(version_dir) {
        report.summary = "Version directory is missing or unsafe.".to_string();
        return report;
    }

    for dir_name in REQUIRED_PLAYER_DIRS {
        let dir_path = version_dir.join(dir_name);
        if !dir_path.is_dir() || is_reparse_or_symlink(&dir_path) {
            report.missing_dirs.push((*dir_name).to_string());
        }
    }

    for file_name in REQUIRED_PLAYER_FILES {
        let file_path = version_dir.join(file_name);
        if is_reparse_or_symlink(&file_path) {
            report
                .damaged_files
                .push(format!("{file_name} (unsafe link)"));
            continue;
        }
        let Ok(meta) = std::fs::metadata(&file_path) else {
            report.missing_files.push((*file_name).to_string());
            continue;
        };
        if !meta.is_file() || meta.len() == 0 {
            report.damaged_files.push((*file_name).to_string());
            continue;
        }
        if *file_name == "AppSettings.xml"
            && std::fs::read_to_string(&file_path).map_or(true, |xml| {
                !xml.contains("<ContentFolder>content</ContentFolder>")
            })
        {
            report.damaged_files.push("AppSettings.xml".to_string());
        }
    }

    if report.missing_files.is_empty() && report.damaged_files.is_empty() {
        for (file_name, expected_publisher) in SIGNED_PLAYER_BINARIES {
            let file_path = version_dir.join(file_name);
            if let Err(err) = auth.verify(&file_path, expected_publisher) {
                report
                    .signature_failures
                    .push(format!("{file_name}: {err}"));
            }
        }
    }

    report.healthy = report.missing_files.is_empty()
        && report.missing_dirs.is_empty()
        && report.damaged_files.is_empty()
        && report.signature_failures.is_empty();

    report.summary = if report.healthy {
        "All required Roblox files and signatures verified.".to_string()
    } else if !report.signature_failures.is_empty() {
        format!(
            "Publisher signature verification failed: {}",
            report.signature_failures.join("; ")
        )
    } else {
        let mut parts = Vec::new();
        if !report.missing_files.is_empty() {
            parts.push(format!(
                "missing files: {}",
                report.missing_files.join(", ")
            ));
        }
        if !report.missing_dirs.is_empty() {
            parts.push(format!(
                "missing folders: {}",
                report.missing_dirs.join(", ")
            ));
        }
        if !report.damaged_files.is_empty() {
            parts.push(format!(
                "damaged files: {}",
                report.damaged_files.join(", ")
            ));
        }
        format!(
            "Installation integrity check failed ({}).",
            parts.join("; ")
        )
    };

    report
}

/// Returns available free bytes on the volume hosting `path` (best-effort; `None` if unavailable).
#[cfg(windows)]
pub fn free_disk_space_bytes(path: &Path) -> Option<u64> {
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut probe = path;
    while !probe.exists() {
        probe = probe.parent()?;
    }
    let wide: Vec<u16> = probe
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let mut free_available: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free_available)
}

#[cfg(not(windows))]
pub fn free_disk_space_bytes(_path: &Path) -> Option<u64> {
    None
}

/// Verifies Authenticode trust chain (`WinVerifyTrust`) and signer organization/CN on Windows.
#[cfg(windows)]
#[allow(clippy::missing_transmute_annotations)]
pub fn verify_authenticode_publisher(path: &Path, expected_publisher: &str) -> Result<(), String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, FreeLibrary, HWND};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    if is_reparse_or_symlink(path) || !path.is_file() {
        return Err("File is missing or an unsafe link.".into());
    }

    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *const Guid,
    }

    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wt_state_data: *mut c_void,
        pwsz_url_reference: *const u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }

    // WINTRUST_ACTION_GENERIC_VERIFY_V2: {00AAC56B-CD44-11d0-8CC2-00C04FC295EE}
    const ACTION_GENERIC_VERIFY_V2: Guid = Guid {
        data1: 0x00AA_C56B,
        data2: 0xCD44,
        data3: 0x11d0,
        data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
    };
    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_NONE: u32 = 0;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const INVALID_HANDLE: HWND = -1isize as HWND;

    type WinVerifyTrustFn = unsafe extern "system" fn(HWND, *mut Guid, *mut c_void) -> i32;

    let dll_name: Vec<u16> = "wintrust.dll\0".encode_utf16().collect();
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return Err("Unable to load wintrust.dll.".into());
    }
    struct LibGuard(*mut c_void);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    let _lib = LibGuard(module);

    let proc_ptr = unsafe { GetProcAddress(module, c"WinVerifyTrust".as_ptr().cast()) };
    let Some(proc_addr) = proc_ptr else {
        return Err("WinVerifyTrust entry point unavailable.".into());
    };
    let win_verify_trust: WinVerifyTrustFn = unsafe { std::mem::transmute(proc_addr) };

    let file_wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();

    let mut file_info = WintrustFileInfo {
        cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
        pcwsz_file_path: file_wide.as_ptr(),
        h_file: std::ptr::null_mut(),
        pg_known_subject: std::ptr::null(),
    };
    let mut action = ACTION_GENERIC_VERIFY_V2;
    let mut data = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_NONE,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut file_info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null(),
        dw_prov_flags: 0,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };

    let status = unsafe {
        win_verify_trust(
            INVALID_HANDLE,
            &mut action,
            (&mut data as *mut WintrustData).cast(),
        )
    };
    data.dw_state_action = WTD_STATEACTION_CLOSE;
    unsafe {
        win_verify_trust(
            INVALID_HANDLE,
            &mut action,
            (&mut data as *mut WintrustData).cast(),
        );
    }

    if status != ERROR_SUCCESS as i32 {
        return Err(format!(
            "Untrusted Authenticode signature (0x{:08x}).",
            status as u32
        ));
    }

    let subject = read_authenticode_signer_subject(path)?;
    if !subject
        .to_ascii_lowercase()
        .contains(&expected_publisher.to_ascii_lowercase())
    {
        return Err(format!(
            "Signer '{subject}' does not match expected publisher '{expected_publisher}'."
        ));
    }

    Ok(())
}

#[cfg(windows)]
#[allow(clippy::missing_transmute_annotations)]
fn read_authenticode_signer_subject(path: &Path) -> Result<String, String> {
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::FreeLibrary;
    use windows_sys::Win32::Security::Cryptography::*;
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

    // Load CertFindCertificateInStore / CertGetNameStringW / CryptMsgClose / CertCloseStore / CryptQueryObject
    // directly from crypt32.dll so no extra windows-sys features are needed.
    type CryptQueryObjectFn = unsafe extern "system" fn(
        u32,
        *const c_void,
        u32,
        u32,
        u32,
        *mut u32,
        *mut u32,
        *mut u32,
        *mut HCERTSTORE,
        *mut *mut c_void,
        *mut *const c_void,
    ) -> i32;
    type CryptMsgGetParamFn =
        unsafe extern "system" fn(*const c_void, u32, u32, *mut c_void, *mut u32) -> i32;
    type CryptMsgCloseFn = unsafe extern "system" fn(*mut c_void) -> i32;
    type CertFindCertFn = unsafe extern "system" fn(
        HCERTSTORE,
        u32,
        u32,
        u32,
        *const c_void,
        *const CERT_CONTEXT,
    ) -> *const CERT_CONTEXT;
    type CertGetNameStringWFn = unsafe extern "system" fn(
        *const CERT_CONTEXT,
        u32,
        u32,
        *const c_void,
        *mut u16,
        u32,
    ) -> u32;
    type CertFreeCertCtxFn = unsafe extern "system" fn(*const CERT_CONTEXT) -> i32;
    type CertCloseStoreFn = unsafe extern "system" fn(HCERTSTORE, u32) -> i32;

    let dll_name: Vec<u16> = "crypt32.dll\0".encode_utf16().collect();
    let module = unsafe { LoadLibraryW(dll_name.as_ptr()) };
    if module.is_null() {
        return Err("Unable to load crypt32.dll.".into());
    }
    struct LibGuard(*mut c_void);
    impl Drop for LibGuard {
        fn drop(&mut self) {
            unsafe {
                FreeLibrary(self.0);
            }
        }
    }
    let _lib = LibGuard(module);

    macro_rules! load_sym {
        ($name:expr, $ty:ty) => {{
            let ptr = unsafe { GetProcAddress(module, $name.as_ptr().cast()) }
                .ok_or_else(|| "Required crypt32 entry point unavailable.".to_string())?;
            unsafe { std::mem::transmute::<_, $ty>(ptr) }
        }};
    }

    let crypt_query = load_sym!(c"CryptQueryObject", CryptQueryObjectFn);
    let msg_param = load_sym!(c"CryptMsgGetParam", CryptMsgGetParamFn);
    let msg_close = load_sym!(c"CryptMsgClose", CryptMsgCloseFn);
    let find_cert = load_sym!(c"CertFindCertificateInStore", CertFindCertFn);
    let get_name = load_sym!(c"CertGetNameStringW", CertGetNameStringWFn);
    let free_cert = load_sym!(c"CertFreeCertificateContext", CertFreeCertCtxFn);
    let close_store = load_sym!(c"CertCloseStore", CertCloseStoreFn);

    let file_wide: Vec<u16> = path
        .as_os_str()
        .to_string_lossy()
        .encode_utf16()
        .chain(Some(0))
        .collect();

    let mut encoding = 0u32;
    let mut content_type = 0u32;
    let mut format_type = 0u32;
    let mut store: HCERTSTORE = std::ptr::null_mut();
    let mut msg: *mut c_void = std::ptr::null_mut();
    let ok = unsafe {
        crypt_query(
            CERT_QUERY_OBJECT_FILE,
            file_wide.as_ptr().cast(),
            CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
            CERT_QUERY_FORMAT_FLAG_BINARY,
            0,
            &mut encoding,
            &mut content_type,
            &mut format_type,
            &mut store,
            &mut msg,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || store.is_null() || msg.is_null() {
        if !store.is_null() {
            unsafe { close_store(store, 0) };
        }
        if !msg.is_null() {
            unsafe { msg_close(msg) };
        }
        return Err("Embedded Authenticode PKCS7 signature not found.".into());
    }

    let mut info_len = 0u32;
    let ok_len = unsafe {
        msg_param(
            msg,
            CMSG_SIGNER_INFO_PARAM,
            0,
            std::ptr::null_mut(),
            &mut info_len,
        )
    };
    if ok_len == 0 || info_len == 0 || info_len > 65536 {
        unsafe {
            msg_close(msg);
            close_store(store, 0);
        }
        return Err("Signer info unavailable.".into());
    }
    let mut signer_buf = vec![0u8; info_len as usize];
    let ok_info = unsafe {
        msg_param(
            msg,
            CMSG_SIGNER_INFO_PARAM,
            0,
            signer_buf.as_mut_ptr().cast(),
            &mut info_len,
        )
    };
    if ok_info == 0 {
        unsafe {
            msg_close(msg);
            close_store(store, 0);
        }
        return Err("Unable to read signer info.".into());
    }

    let signer = unsafe { &*(signer_buf.as_ptr() as *const CMSG_SIGNER_INFO) };
    let mut cert_info: CERT_INFO = unsafe { std::mem::zeroed() };
    cert_info.Issuer = signer.Issuer;
    cert_info.SerialNumber = signer.SerialNumber;

    let cert_ctx = unsafe {
        find_cert(
            store,
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            CERT_FIND_SUBJECT_CERT,
            (&cert_info as *const CERT_INFO).cast(),
            std::ptr::null(),
        )
    };

    let result = if cert_ctx.is_null() {
        Err("Signer certificate not present in embedded store.".into())
    } else {
        let mut name_buf = vec![0u16; 512];
        let chars = unsafe {
            get_name(
                cert_ctx,
                CERT_NAME_SIMPLE_DISPLAY_TYPE,
                0,
                std::ptr::null(),
                name_buf.as_mut_ptr(),
                name_buf.len() as u32,
            )
        };
        unsafe { free_cert(cert_ctx) };
        if chars <= 1 {
            Err("Empty signer subject name.".into())
        } else {
            let text = String::from_utf16_lossy(&name_buf[..(chars as usize - 1)]);
            Ok(text)
        }
    };

    unsafe {
        msg_close(msg);
        close_store(store, 0);
    }
    result
}

#[cfg(not(windows))]
pub fn verify_authenticode_publisher(
    _path: &Path,
    _expected_publisher: &str,
) -> Result<(), String> {
    Ok(())
}

/// Computes lowercase hex RFC 1321 MD5 digest of `bytes` (for Roblox package manifest verification only).
pub fn md5_bytes(bytes: &[u8]) -> String {
    let mut hasher = Md5Hasher::new();
    hasher.update(bytes);
    hasher.finalize_hex()
}

/// Computes lowercase hex RFC 1321 MD5 digest of a file via buffered streaming reads.
pub fn md5_file(path: &Path) -> Result<String, String> {
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("Unable to open file for MD5 check: {e}"))?;
    let mut hasher = Md5Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Failed reading file for MD5 check: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize_hex())
}

/// Incremental RFC 1321 MD5 hasher used strictly to verify Roblox `rbxPkgManifest.txt` package signatures.
pub struct Md5Hasher {
    state: [u32; 4],
    count_bytes: u64,
    buffer: [u8; 64],
    buffer_len: usize,
}

impl Default for Md5Hasher {
    fn default() -> Self {
        Self::new()
    }
}

impl Md5Hasher {
    pub fn new() -> Self {
        Self {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476],
            count_bytes: 0,
            buffer: [0u8; 64],
            buffer_len: 0,
        }
    }

    pub fn update(&mut self, mut input: &[u8]) {
        self.count_bytes = self.count_bytes.wrapping_add(input.len() as u64);
        if self.buffer_len > 0 {
            let space = 64 - self.buffer_len;
            let take = space.min(input.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&input[..take]);
            self.buffer_len += take;
            input = &input[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                Self::compress(&mut self.state, &block);
                self.buffer_len = 0;
            }
        }
        while input.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&input[..64]);
            Self::compress(&mut self.state, &block);
            input = &input[64..];
        }
        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buffer_len = input.len();
        }
    }

    pub fn finalize(mut self) -> [u8; 16] {
        let total_bits = self.count_bytes.wrapping_mul(8);
        self.update(&[0x80]);
        let zero_pad = if self.buffer_len <= 56 {
            56 - self.buffer_len
        } else {
            64 - self.buffer_len + 56
        };
        let zeros = [0u8; 64];
        if zero_pad > 0 {
            self.update(&zeros[..zero_pad]);
        }
        self.update(&total_bits.to_le_bytes());
        let mut out = [0u8; 16];
        for (i, word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        out
    }

    pub fn finalize_hex(self) -> String {
        let digest = self.finalize();
        let mut hex = String::with_capacity(32);
        for b in digest {
            hex.push_str(&format!("{b:02x}"));
        }
        hex
    }

    fn compress(state: &mut [u32; 4], block: &[u8; 64]) {
        const S: [u32; 64] = [
            7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20,
            5, 9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
            6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
        ];
        const K: [u32; 64] = [
            0xd76a_a478,
            0xe8c7_b756,
            0x2420_70db,
            0xc1bd_ceee,
            0xf57c_0faf,
            0x4787_c62a,
            0xa830_4613,
            0xfd46_9501,
            0x6980_98d8,
            0x8b44_f7af,
            0xffff_5bb1,
            0x895c_d7be,
            0x6b90_1122,
            0xfd98_7193,
            0xa679_438e,
            0x49b4_0821,
            0xf61e_2562,
            0xc040_b340,
            0x265e_5a51,
            0xe9b6_c7aa,
            0xd62f_105d,
            0x0244_1453,
            0xd8a1_e681,
            0xe7d3_fbc8,
            0x21e1_cde6,
            0xc337_07d6,
            0xf4d5_0d87,
            0x455a_14ed,
            0xa9e3_e905,
            0xfcef_a3f8,
            0x676f_02d9,
            0x8d2a_4c8a,
            0xfffa_3942,
            0x8771_f681,
            0x6d9d_6122,
            0xfde5_380c,
            0xa4be_ea44,
            0x4bde_cfa9,
            0xf6bb_4b60,
            0xbebf_bc70,
            0x289b_7ec6,
            0xeaa1_27fa,
            0xd4ef_3085,
            0x0488_1d05,
            0xd9d4_d039,
            0xe6db_99e5,
            0x1fa2_7cf8,
            0xc4ac_5665,
            0xf429_2244,
            0x432a_ff97,
            0xab94_23a7,
            0xfc93_a039,
            0x655b_59c3,
            0x8f0c_cc92,
            0xffef_f47d,
            0x8584_5dd1,
            0x6fa8_7e4f,
            0xfe2c_e6e0,
            0xa301_4314,
            0x4e08_11a1,
            0xf753_7e82,
            0xbd3a_f235,
            0x2ad7_d2bb,
            0xeb86_d391,
        ];

        let mut m = [0u32; 16];
        for (i, word) in m.iter_mut().enumerate() {
            let off = i * 4;
            *word =
                u32::from_le_bytes([block[off], block[off + 1], block[off + 2], block[off + 3]]);
        }

        let [mut a, mut b, mut c, mut d] = *state;
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let temp = d;
            d = c;
            c = b;
            let sum = a.wrapping_add(f).wrapping_add(K[i]).wrapping_add(m[g]);
            b = b.wrapping_add(sum.rotate_left(S[i]));
            a = temp;
        }
        state[0] = state[0].wrapping_add(a);
        state[1] = state[1].wrapping_add(b);
        state[2] = state[2].wrapping_add(c);
        state[3] = state[3].wrapping_add(d);
    }
}
