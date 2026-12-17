//! Self-contained Windows per-user installation, Start Menu shortcut,
//! and 36-format HKCU media file association registrar (zero UAC elevation).

use std::path::{Path, PathBuf};

use crate::media::{IMAGE_EXTENSIONS, VIDEO_EXTENSIONS};
use crate::settings::AppSettings;

#[derive(Debug, Clone)]
pub struct InstallReport {
    pub installed_exe: PathBuf,
    pub formats_registered: usize,
    pub auto_default_count: usize,
    pub shortcut_created: bool,
    pub opened_windows_settings: bool,
}

/// Canonical per-user installation directory: `%LOCALAPPDATA%\fuwMediaReproducer`.
pub fn install_dir() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA").map(|base| PathBuf::from(base).join("fuwMediaReproducer"))
}

/// Canonical installed binary path: `%LOCALAPPDATA%\fuwMediaReproducer\fuwMediaReproducer.exe`.
pub fn installed_exe_path() -> Option<PathBuf> {
    install_dir().map(|d| d.join("fuwMediaReproducer.exe"))
}

/// Compares two filesystem paths case-insensitively on Windows.
pub fn paths_same(a: &Path, b: &Path) -> bool {
    let sa = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let sb = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    #[cfg(windows)]
    {
        sa.to_string_lossy().eq_ignore_ascii_case(&sb.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        sa == sb
    }
}

/// Returns `true` when the currently running process is already executing from `%LOCALAPPDATA%\fuwMediaReproducer`.
pub fn is_running_from_install_dir() -> bool {
    let Ok(cur) = std::env::current_exe() else {
        return false;
    };
    let Some(dst) = installed_exe_path() else {
        return false;
    };
    paths_same(&cur, &dst)
}

/// Pure helper determining whether the First-Run Default Media Setup popup should appear automatically.
pub fn should_show_first_run_prompt_with_env(
    settings: &AppSettings,
    has_initial_path: bool,
    force_setup: bool,
    is_registered: bool,
    running_from_install_dir: bool,
) -> bool {
    if force_setup {
        return true;
    }
    if has_initial_path || settings.default_app_prompt_dismissed {
        return false;
    }
    !is_registered || !running_from_install_dir
}

/// Determines whether the First-Run Default Media Setup popup should open automatically.
pub fn should_show_first_run_setup(
    settings: &AppSettings,
    has_initial_path: bool,
    force_setup: bool,
) -> bool {
    should_show_first_run_prompt_with_env(
        settings,
        has_initial_path,
        force_setup,
        is_registered_in_windows(),
        is_running_from_install_dir(),
    )
}

/// Copies `src` to `dst`, skipping identical files and safely rotating locked binaries if needed.
pub fn copy_exe_safely(src: &Path, dst: &Path) -> Result<(), String> {
    if paths_same(src, dst) {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create install dir: {e}"))?;
    }

    // Clean stale .old backups when possible.
    if let Some(parent) = dst.parent() {
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.contains(".exe.old") {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    if dst.exists() {
        if let (Ok(src_bytes), Ok(dst_bytes)) = (std::fs::read(src), std::fs::read(dst)) {
            if src_bytes == dst_bytes {
                return Ok(());
            }
        }
    }

    if std::fs::copy(src, dst).is_ok() {
        return Ok(());
    }

    if dst.exists() {
        let backup = dst.with_extension(format!("exe.old.{}", std::process::id()));
        std::fs::rename(dst, &backup)
            .map_err(|e| format!("replace existing exe {}: {e}", dst.display()))?;
        std::fs::copy(src, dst)
            .map_err(|e| format!("copy to {}: {e}", dst.display()))?;
        let _ = std::fs::remove_file(&backup);
        return Ok(());
    }

    Err(format!("Failed to copy {} to {}", src.display(), dst.display()))
}

#[cfg(windows)]
mod win_reg {
    use super::*;
    use windows::core::{Interface, PCWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows_sys::Win32::Foundation::{ERROR_SUCCESS, RPC_E_CHANGED_MODE};
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE,
        REG_DWORD, REG_NONE, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows_sys::Win32::UI::Shell::{
        SHChangeNotify, ShellExecuteW, SHCNE_ASSOCCHANGED, SHCNE_UPDATEITEM, SHCNF_IDLIST,
        SHCNF_PATHW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn set_reg_str(subkey: &str, name: &str, val: &str) -> Result<(), String> {
        let sub_w = wide_z(subkey);
        let name_w = wide_z(name);
        let val_w = wide_z(val);
        let mut hkey: HKEY = core::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                core::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                core::ptr::null(),
                &mut hkey,
                core::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({subkey}) error {rc}"));
        }
        let byte_len = (val_w.len() * 2) as u32;
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_SZ,
                val_w.as_ptr().cast::<u8>(),
                byte_len,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW({subkey}\\{name}) error {rc2}"));
        }
        Ok(())
    }

    fn set_reg_dword(subkey: &str, name: &str, val: u32) -> Result<(), String> {
        let sub_w = wide_z(subkey);
        let name_w = wide_z(name);
        let mut hkey: HKEY = core::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                core::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                core::ptr::null(),
                &mut hkey,
                core::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({subkey}) error {rc}"));
        }
        let rc2 = unsafe {
            RegSetValueExW(
                hkey,
                name_w.as_ptr(),
                0,
                REG_DWORD,
                (&val as *const u32).cast::<u8>(),
                4,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW({subkey}\\{name}) error {rc2}"));
        }
        Ok(())
    }

    fn set_reg_empty_none(subkey: &str, name: &str) -> Result<(), String> {
        let sub_w = wide_z(subkey);
        let name_w = wide_z(name);
        let mut hkey: HKEY = core::ptr::null_mut();
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub_w.as_ptr(),
                0,
                core::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                core::ptr::null(),
                &mut hkey,
                core::ptr::null_mut(),
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({subkey}) error {rc}"));
        }
        let rc2 = unsafe { RegSetValueExW(hkey, name_w.as_ptr(), 0, REG_NONE, core::ptr::null(), 0) };
        unsafe { RegCloseKey(hkey) };
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW({subkey}\\{name}) error {rc2}"));
        }
        Ok(())
    }

    fn read_reg_str(subkey: &str, name: &str) -> Option<String> {
        let sub_w = wide_z(subkey);
        let name_w = wide_z(name);
        let mut hkey: HKEY = core::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_READ, &mut hkey) };
        if rc != ERROR_SUCCESS {
            return None;
        }
        let mut kind = 0u32;
        let mut bytes = 0u32;
        let rc_q = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                core::ptr::null(),
                &mut kind,
                core::ptr::null_mut(),
                &mut bytes,
            )
        };
        if rc_q != ERROR_SUCCESS || kind != REG_SZ || bytes < 2 {
            unsafe { RegCloseKey(hkey) };
            return None;
        }
        let mut buf = vec![0u16; (bytes as usize).div_ceil(2)];
        let mut actual = bytes;
        let rc_r = unsafe {
            RegQueryValueExW(
                hkey,
                name_w.as_ptr(),
                core::ptr::null(),
                &mut kind,
                buf.as_mut_ptr().cast::<u8>(),
                &mut actual,
            )
        };
        unsafe { RegCloseKey(hkey) };
        if rc_r != ERROR_SUCCESS {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..end]))
    }

    fn delete_reg_tree(subkey: &str) {
        let sub_w = wide_z(subkey);
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, sub_w.as_ptr());
        }
    }

    fn delete_reg_value(subkey: &str, name: &str) {
        let sub_w = wide_z(subkey);
        let name_w = wide_z(name);
        let mut hkey: HKEY = core::ptr::null_mut();
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub_w.as_ptr(), 0, KEY_WRITE, &mut hkey) };
        if rc == ERROR_SUCCESS {
            unsafe {
                let _ = RegDeleteValueW(hkey, name_w.as_ptr());
                RegCloseKey(hkey);
            }
        }
    }

    fn has_user_choice(dot_ext: &str) -> bool {
        let subs = [
            format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{dot_ext}\UserChoice"),
            format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{dot_ext}\UserChoiceLatest"),
            format!(r"Software\Microsoft\Windows\CurrentVersion\Explorer\FileExts\{dot_ext}\UserChoiceLatest\ProgId"),
        ];
        subs.iter()
            .any(|s| read_reg_str(s, "ProgId").is_some_and(|v| !v.trim().is_empty()))
    }

    fn create_start_menu_shortcut(install_exe: &Path, install_dir: &Path) -> bool {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return false;
        };
        let sm_dir = PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs");
        if std::fs::create_dir_all(&sm_dir).is_err() {
            return false;
        }
        let lnk_path = sm_dir.join("fuwMediaReproducer.lnk");
        let _ = std::fs::remove_file(&lnk_path);
        let lnk_w = wide_z(&lnk_path.to_string_lossy());

        unsafe {
            let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let did_init = hr.is_ok();
            if hr.is_err() && hr.0 != RPC_E_CHANGED_MODE {
                return false;
            }
            let res = (|| -> windows::core::Result<()> {
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let exe_w = wide_z(&install_exe.to_string_lossy());
                let dir_w = wide_z(&install_dir.to_string_lossy());
                let desc_w = wide_z("fuwMediaReproducer — Private image & video viewer");

                link.SetPath(PCWSTR(exe_w.as_ptr()))?;
                link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()))?;
                link.SetIconLocation(PCWSTR(exe_w.as_ptr()), 0)?;
                link.SetDescription(PCWSTR(desc_w.as_ptr()))?;

                let pf: IPersistFile = link.cast()?;
                pf.Save(PCWSTR(lnk_w.as_ptr()), true)?;
                Ok(())
            })();
            if did_init {
                CoUninitialize();
            }
            if res.is_ok() {
                SHChangeNotify(
                    SHCNE_UPDATEITEM as i32,
                    SHCNF_PATHW,
                    lnk_w.as_ptr().cast(),
                    core::ptr::null(),
                );
                true
            } else {
                false
            }
        }
    }

    fn notify_shell() {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED as i32, SHCNF_IDLIST, core::ptr::null(), core::ptr::null());
        }
    }

    fn open_windows_default_apps_page() -> bool {
        let verb = wide_z("open");
        let uri = wide_z("ms-settings:defaultapps?registeredAppUser=fuwMediaReproducer");
        let res = unsafe {
            ShellExecuteW(
                core::ptr::null_mut(),
                verb.as_ptr(),
                uri.as_ptr(),
                core::ptr::null(),
                core::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        (res as isize) > 32
    }

    pub fn is_registered() -> bool {
        let Some(cap) = read_reg_str(r"Software\RegisteredApplications", "fuwMediaReproducer") else {
            return false;
        };
        if cap.is_empty() {
            return false;
        }
        let Some(cmd) = read_reg_str(r"Software\Classes\fuwMediaReproducer.Image\shell\open\command", "") else {
            return false;
        };
        let exe_part = cmd.trim().trim_start_matches('"').split('"').next().unwrap_or("");
        !exe_part.is_empty() && Path::new(exe_part).is_file()
    }

    pub fn install_and_register(open_windows_settings: bool) -> Result<InstallReport, String> {
        let current_exe = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
        let dir = install_dir().ok_or_else(|| "LOCALAPPDATA not set".to_string())?;
        let install_exe = dir.join("fuwMediaReproducer.exe");
        copy_exe_safely(&current_exe, &install_exe)?;

        let install_exe_str = install_exe.to_string_lossy().to_string();
        let install_dir_str = dir.to_string_lossy().to_string();
        let open_cmd = format!("\"{install_exe_str}\" \"%1\"");
        let icon_val = format!("{install_exe_str},0");

        // 1. Image & Video ProgIDs
        set_reg_str(r"Software\Classes\fuwMediaReproducer.Image", "", "Image (fuwMediaReproducer)")?;
        set_reg_str(
            r"Software\Classes\fuwMediaReproducer.Image",
            "FriendlyTypeName",
            "Image (fuwMediaReproducer)",
        )?;
        set_reg_str(r"Software\Classes\fuwMediaReproducer.Image\DefaultIcon", "", &icon_val)?;
        set_reg_str(r"Software\Classes\fuwMediaReproducer.Image\shell\open\command", "", &open_cmd)?;

        set_reg_str(r"Software\Classes\fuwMediaReproducer.Video", "", "Video (fuwMediaReproducer)")?;
        set_reg_str(
            r"Software\Classes\fuwMediaReproducer.Video",
            "FriendlyTypeName",
            "Video (fuwMediaReproducer)",
        )?;
        set_reg_str(r"Software\Classes\fuwMediaReproducer.Video\DefaultIcon", "", &icon_val)?;
        set_reg_str(r"Software\Classes\fuwMediaReproducer.Video\shell\open\command", "", &open_cmd)?;

        // 2. Applications\fuwMediaReproducer.exe + SupportedTypes
        set_reg_str(
            r"Software\Classes\Applications\fuwMediaReproducer.exe",
            "FriendlyAppName",
            "fuwMediaReproducer",
        )?;
        set_reg_str(
            r"Software\Classes\Applications\fuwMediaReproducer.exe\DefaultIcon",
            "",
            &icon_val,
        )?;
        set_reg_str(
            r"Software\Classes\Applications\fuwMediaReproducer.exe\shell\open\command",
            "",
            &open_cmd,
        )?;

        // 3. Capabilities & all 36 format registrations
        set_reg_str(
            r"Software\fuwMediaReproducer\Capabilities",
            "ApplicationName",
            "fuwMediaReproducer",
        )?;
        set_reg_str(
            r"Software\fuwMediaReproducer\Capabilities",
            "ApplicationDescription",
            "Fast, 100% private, pure-Rust native image & video viewer",
        )?;

        let mut formats_registered = 0usize;
        let mut auto_default_count = 0usize;
        for (exts, prog_id) in [
            (IMAGE_EXTENSIONS, "fuwMediaReproducer.Image"),
            (VIDEO_EXTENSIONS, "fuwMediaReproducer.Video"),
        ] {
            for ext in exts {
                let dot_ext = format!(".{ext}");
                set_reg_str(
                    r"Software\Classes\Applications\fuwMediaReproducer.exe\SupportedTypes",
                    &dot_ext,
                    "",
                )?;
                set_reg_str(
                    r"Software\fuwMediaReproducer\Capabilities\FileAssociations",
                    &dot_ext,
                    prog_id,
                )?;
                set_reg_empty_none(
                    &format!(r"Software\Classes\{dot_ext}\OpenWithProgids"),
                    prog_id,
                )?;
                if !has_user_choice(&dot_ext) {
                    set_reg_str(&format!(r"Software\Classes\{dot_ext}"), "", prog_id)?;
                    auto_default_count += 1;
                }
                formats_registered += 1;
            }
        }

        set_reg_str(
            r"Software\RegisteredApplications",
            "fuwMediaReproducer",
            r"Software\fuwMediaReproducer\Capabilities",
        )?;

        // Clean up / redirect legacy pre-rename LumenView associations so Windows UserChoiceLatest
        // cannot launch any stale lumenview.exe prototype on double-click.
        for legacy_prog in [
            r"Software\Classes\LumenView.Image",
            r"Software\Classes\LumenView.Video",
        ] {
            if read_reg_str(&format!(r"{legacy_prog}\shell\open\command"), "").is_some() {
                set_reg_str(&format!(r"{legacy_prog}\DefaultIcon"), "", &icon_val)?;
                set_reg_str(&format!(r"{legacy_prog}\shell\open\command"), "", &open_cmd)?;
            }
        }
        if read_reg_str(r"Software\Classes\Applications\lumenview.exe\shell\open\command", "").is_some() {
            set_reg_str(
                r"Software\Classes\Applications\lumenview.exe",
                "FriendlyAppName",
                "fuwMediaReproducer",
            )?;
            set_reg_str(
                r"Software\Classes\Applications\lumenview.exe\DefaultIcon",
                "",
                &icon_val,
            )?;
            set_reg_str(
                r"Software\Classes\Applications\lumenview.exe\shell\open\command",
                "",
                &open_cmd,
            )?;
        }
        delete_reg_value(r"Software\RegisteredApplications", "LumenView");
        delete_reg_tree(r"Software\LumenView");
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let stale_dir = PathBuf::from(local).join("LumenView");
            if stale_dir.is_dir() {
                let _ = std::fs::remove_dir_all(&stale_dir);
            }
        }

        // 4. Uninstall entry + Start Menu shortcut
        let uninstall_key = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\fuwMediaReproducer";
        set_reg_str(uninstall_key, "DisplayName", "fuwMediaReproducer")?;
        set_reg_str(uninstall_key, "DisplayVersion", env!("CARGO_PKG_VERSION"))?;
        set_reg_str(uninstall_key, "Publisher", "Mario Onetti")?;
        set_reg_str(uninstall_key, "DisplayIcon", &install_exe_str)?;
        set_reg_str(uninstall_key, "InstallLocation", &install_dir_str)?;
        set_reg_str(
            uninstall_key,
            "UninstallString",
            &format!("\"{install_exe_str}\" --uninstall"),
        )?;
        set_reg_dword(uninstall_key, "NoModify", 1)?;
        set_reg_dword(uninstall_key, "NoRepair", 1)?;

        let shortcut_created = create_start_menu_shortcut(&install_exe, &dir);
        notify_shell();

        let opened_windows_settings = if open_windows_settings {
            open_windows_default_apps_page()
        } else {
            false
        };

        Ok(InstallReport {
            installed_exe: install_exe,
            formats_registered,
            auto_default_count,
            shortcut_created,
            opened_windows_settings,
        })
    }

    pub fn uninstall() -> Result<(), String> {
        delete_reg_value(r"Software\RegisteredApplications", "fuwMediaReproducer");
        delete_reg_tree(r"Software\fuwMediaReproducer");
        delete_reg_tree(r"Software\Classes\fuwMediaReproducer.Image");
        delete_reg_tree(r"Software\Classes\fuwMediaReproducer.Video");
        delete_reg_tree(r"Software\Classes\Applications\fuwMediaReproducer.exe");
        delete_reg_tree(r"Software\Classes\LumenView.Image");
        delete_reg_tree(r"Software\Classes\LumenView.Video");
        delete_reg_tree(r"Software\Classes\Applications\lumenview.exe");
        delete_reg_tree(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\fuwMediaReproducer");

        for (exts, prog_id) in [
            (IMAGE_EXTENSIONS, "fuwMediaReproducer.Image"),
            (VIDEO_EXTENSIONS, "fuwMediaReproducer.Video"),
        ] {
            for ext in exts {
                let dot_ext = format!(".{ext}");
                delete_reg_value(&format!(r"Software\Classes\{dot_ext}\OpenWithProgids"), prog_id);
                if read_reg_str(&format!(r"Software\Classes\{dot_ext}"), "").as_deref() == Some(prog_id) {
                    delete_reg_value(&format!(r"Software\Classes\{dot_ext}"), "");
                }
            }
        }

        if let Some(appdata) = std::env::var_os("APPDATA") {
            let lnk = PathBuf::from(appdata)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
                .join("fuwMediaReproducer.lnk");
            let _ = std::fs::remove_file(lnk);
        }

        notify_shell();
        Ok(())
    }
}

/// Returns `true` when `fuwMediaReproducer` already has HKCU default-app registrations pointing to an existing binary.
pub fn is_registered_in_windows() -> bool {
    #[cfg(windows)]
    {
        win_reg::is_registered()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Installs to `%LOCALAPPDATA%\fuwMediaReproducer`, registers all 36 image & video extensions,
/// creates the Start Menu shortcut, notifies Windows Explorer, and optionally opens Windows Default Apps.
pub fn install_and_register_windows(open_windows_default_apps: bool) -> Result<InstallReport, String> {
    #[cfg(windows)]
    {
        win_reg::install_and_register(open_windows_default_apps)
    }
    #[cfg(not(windows))]
    {
        let _ = open_windows_default_apps;
        Err("Windows installation is only supported on Windows".to_string())
    }
}

/// Removes HKCU default-app registrations and Start Menu shortcut cleanly.
pub fn uninstall_from_windows() -> Result<(), String> {
    #[cfg(windows)]
    {
        win_reg::uninstall()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn first_run_prompt_rules() {
        let mut s = AppSettings::default();
        assert!(should_show_first_run_prompt_with_env(&s, false, false, false, false));
        assert!(should_show_first_run_prompt_with_env(&s, false, false, true, false));
        assert!(!should_show_first_run_prompt_with_env(&s, false, false, true, true));
        assert!(!should_show_first_run_prompt_with_env(&s, true, false, false, false));
        assert!(should_show_first_run_prompt_with_env(&s, true, true, true, true));

        s.default_app_prompt_dismissed = true;
        assert!(!should_show_first_run_prompt_with_env(&s, false, false, false, false));
        assert!(should_show_first_run_prompt_with_env(&s, false, true, false, false));
    }

    #[test]
    fn copy_exe_safely_copies_and_skips_identical() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("fuw_win_install_{}_{}", std::process::id(), nanos));
        std::fs::create_dir_all(&root).unwrap();
        let src = root.join("src.exe");
        let dst = root.join("sub").join("fuwMediaReproducer.exe");
        std::fs::write(&src, b"PE_DUMMY_BINARY_DATA_123").unwrap();

        copy_exe_safely(&src, &dst).expect("initial copy");
        assert_eq!(std::fs::read(&dst).unwrap(), b"PE_DUMMY_BINARY_DATA_123");

        // Second copy with identical contents is a no-op success.
        copy_exe_safely(&src, &dst).expect("identical copy");
        // Self-copy is a no-op success.
        copy_exe_safely(&dst, &dst).expect("same path");

        let _ = std::fs::remove_dir_all(&root);
    }
}
