//! Windows process hygiene (Job Object kill-on-close) and native DWM caption theming.

#[cfg(windows)]
use windows_sys::Win32::Foundation::HANDLE;

/// Per-child Windows Job Object configured with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
///
/// Attaching spawned `.venv\Scripts\python.exe` launcher shims and their Python
/// worker child processes ensures `terminate()` / `Drop` reaps the entire tree.
pub struct ChildJob {
    #[cfg(windows)]
    handle: HANDLE,
}

#[cfg(windows)]
unsafe impl Send for ChildJob {}

impl ChildJob {
    /// Creates an anonymous kill-on-close Job Object.
    pub fn new_kill_on_close() -> Option<Self> {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::{
                CreateJobObjectW, JobObjectExtendedLimitInformation, SetInformationJobObject,
                JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            };

            unsafe {
                let job: HANDLE = CreateJobObjectW(core::ptr::null(), core::ptr::null());
                if job.is_null() {
                    return None;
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
                    let _ = CloseHandle(job);
                    return None;
                }
                Some(Self { handle: job })
            }
        }
        #[cfg(not(windows))]
        {
            Some(Self {})
        }
    }

    /// Assigns an already-spawned [`std::process::Child`] to this Job Object.
    pub fn assign_child(&self, child: &std::process::Child) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

            if self.handle.is_null() {
                return false;
            }
            unsafe { AssignProcessToJobObject(self.handle, child.as_raw_handle() as HANDLE) != 0 }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            true
        }
    }

    /// Assigns another process (e.g., child `python.exe` spawned by `.venv` shim) by PID.
    pub fn assign_pid(&self, pid: u32) -> bool {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
            };

            if self.handle.is_null() || pid == 0 {
                return false;
            }
            unsafe {
                let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
                if proc.is_null() {
                    return false;
                }
                let ok = AssignProcessToJobObject(self.handle, proc) != 0;
                let _ = CloseHandle(proc);
                ok
            }
        }
        #[cfg(not(windows))]
        {
            let _ = pid;
            true
        }
    }

    /// Explicitly terminates every process inside the Job Object and closes the handle.
    pub fn terminate(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::JobObjects::TerminateJobObject;

            if !self.handle.is_null() {
                unsafe {
                    let _ = TerminateJobObject(self.handle, 1);
                    let _ = CloseHandle(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

impl Drop for ChildJob {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;

            if !self.handle.is_null() {
                unsafe {
                    let _ = CloseHandle(self.handle);
                }
                self.handle = core::ptr::null_mut();
            }
        }
    }
}

/// Returns `(working_set_mb, private_bytes_mb)` for the current process on Windows.
pub fn process_memory_mb() -> Option<(f32, f32)> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::ProcessStatus::{
            K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
        };
        use windows_sys::Win32::System::Threading::GetCurrentProcess;

        unsafe {
            let mut pmc: PROCESS_MEMORY_COUNTERS_EX = core::mem::zeroed();
            pmc.cb = core::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
            let ok = K32GetProcessMemoryInfo(
                GetCurrentProcess(),
                (&mut pmc as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
                pmc.cb,
            );
            if ok == 0 {
                return None;
            }
            const MIB: f32 = 1024.0 * 1024.0;
            Some((
                pmc.WorkingSetSize as f32 / MIB,
                pmc.PrivateUsage as f32 / MIB,
            ))
        }
    }
    #[cfg(not(windows))]
    {
        None
    }
}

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

#[cfg(windows)]
static MAIN_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Captures the main Win32 `HWND` and applies native Windows 11 DWM dark/light titlebar colors.
pub fn init_titlebar(
    cc: &eframe::CreationContext<'_>,
    dark: bool,
    caption_rgb: [u8; 3],
    text_rgb: [u8; 3],
) {
    #[cfg(windows)]
    {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};

        if let Ok(wh) = cc.window_handle() {
            if let RawWindowHandle::Win32(h) = wh.as_raw() {
                MAIN_HWND.store(h.hwnd.get(), std::sync::atomic::Ordering::Relaxed);
            }
        }
        apply_window_theme(dark, caption_rgb, text_rgb);
    }
    #[cfg(not(windows))]
    {
        let _ = (cc, dark, caption_rgb, text_rgb);
    }
}

/// Live-updates Windows 11 DWM immersive mode, caption fill, and caption text colors.
pub fn apply_window_theme(dark: bool, caption_rgb: [u8; 3], text_rgb: [u8; 3]) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
        };

        let raw = MAIN_HWND.load(std::sync::atomic::Ordering::Relaxed);
        if raw == 0 {
            return;
        }
        let hwnd = raw as *mut core::ffi::c_void;
        let dark_val: i32 = i32::from(dark);
        let caption_color: u32 = (caption_rgb[0] as u32)
            | ((caption_rgb[1] as u32) << 8)
            | ((caption_rgb[2] as u32) << 16);
        let text_color: u32 =
            (text_rgb[0] as u32) | ((text_rgb[1] as u32) << 8) | ((text_rgb[2] as u32) << 16);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                &dark_val as *const _ as *const core::ffi::c_void,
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
        let _ = (dark, caption_rgb, text_rgb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn job_object_initializes() {
        assert!(init_job_object());
    }

    #[test]
    fn child_job_creates_and_drops() {
        let job = ChildJob::new_kill_on_close();
        assert!(job.is_some());
        drop(job);
    }

    #[test]
    fn process_memory_reports_nonzero() {
        #[cfg(windows)]
        {
            let (ws, priv_mb) = process_memory_mb().expect("memory info available on Windows");
            assert!(ws > 0.1 && priv_mb > 0.1, "ws={ws}, priv={priv_mb}");
        }
    }
}
