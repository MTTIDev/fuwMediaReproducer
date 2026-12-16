//! Windows process hygiene (Job Object kill-on-close) and native DWM caption theming.

/// Assigns the current process to an anonymous Windows Job Object configured with
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Every descendant child (`ffmpeg`, `ffprobe`,
/// `curl.exe`) inherits this job so even a crash or Task Manager kill reaps all children.
/// Returns `true` if a Job Object is active (or not needed on non-Windows platforms).
pub fn init_job_object() -> bool {
    #[cfg(windows)]
    {
        use std::sync::OnceLock;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        static JOB_HANDLE: OnceLock<isize> = OnceLock::new();
        let h = *JOB_HANDLE.get_or_init(|| unsafe {
            let job: HANDLE = CreateJobObjectW(core::ptr::null(), core::ptr::null());
            if job.is_null() {
                return 0;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = core::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                return 0;
            }
            // Note: AssignProcessToJobObject succeeds even when already nested in a
            // parent Job Object on Windows 8+. Keep the handle open for process lifetime.
            let assigned = AssignProcessToJobObject(job, GetCurrentProcess());
            if assigned == 0 {
                // Still keep handle open; some sandboxed environments disallow re-assign.
                return 0;
            }
            job as isize
        });
        h != 0
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Styles the Windows 11 native title bar caption & text to match our dark top bar.
pub fn apply_dark_titlebar(
    cc: &eframe::CreationContext<'_>,
    caption_rgb: [u8; 3],
    text_rgb: [u8; 3],
) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
        };

        let Ok(wh) = cc.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(h) = wh.as_raw() else {
            return;
        };
        let hwnd = h.hwnd.get() as *mut core::ffi::c_void;
        let dark: i32 = 1;
        let caption_color: u32 = (caption_rgb[0] as u32)
            | ((caption_rgb[1] as u32) << 8)
            | ((caption_rgb[2] as u32) << 16);
        let text_color: u32 =
            (text_rgb[0] as u32) | ((text_rgb[1] as u32) << 8) | ((text_rgb[2] as u32) << 16);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &dark as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<i32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR as u32,
                &caption_color as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<u32>() as u32,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR as u32,
                &text_color as *const _ as *const core::ffi::c_void,
                core::mem::size_of::<u32>() as u32,
            );
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (cc, caption_rgb, text_rgb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_object_initializes() {
        assert!(init_job_object());
    }
}
