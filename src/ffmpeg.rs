//! Helpers for spawning the local `ffmpeg` / `ffprobe` executables.
//!
//! * Every command is created with `CREATE_NO_WINDOW` on Windows so no console
//!   window ever flashes.
//! * Every spawned child is tracked in a global registry so that
//!   [`kill_all`] can guarantee that no orphaned processes survive the app.

use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// `CREATE_NO_WINDOW` process creation flag.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

type Registry = Mutex<HashMap<u64, Arc<Mutex<Child>>>>;

fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Creates a silent (no console window) command for `program`.
pub fn silent_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.stdin(Stdio::null());
    cmd
}

/// `ffmpeg` command with `CREATE_NO_WINDOW` and quiet logging.
pub fn ffmpeg() -> Command {
    let mut cmd = silent_command("ffmpeg");
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    cmd
}

/// `ffprobe` command with `CREATE_NO_WINDOW`.
pub fn ffprobe() -> Command {
    silent_command("ffprobe")
}

fn check_tool(name: &str) -> bool {
    silent_command(name)
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Whether both `ffmpeg` and `ffprobe` are available on `PATH` (cached).
pub fn available() -> bool {
    static AVAILABLE: OnceLock<bool> = OnceLock::new();
    *AVAILABLE.get_or_init(|| check_tool("ffmpeg") && check_tool("ffprobe"))
}

/// A tracked child process. Dropping it kills and reaps the process.
pub struct ManagedChild {
    id: u64,
    child: Arc<Mutex<Child>>,
}

impl ManagedChild {
    /// Spawns `cmd` with piped stdout (stderr discarded) and registers it.
    /// Returns the managed child plus its stdout pipe.
    pub fn spawn(mut cmd: Command) -> std::io::Result<(Self, ChildStdout)> {
        if SHUTDOWN.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("shutting down"));
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = cmd.spawn()?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout pipe"))?;
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let child = Arc::new(Mutex::new(child));
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, child.clone());
        // Close the race with kill_all(): if shutdown began meanwhile, kill now.
        let me = Self { id, child };
        if SHUTDOWN.load(Ordering::SeqCst) {
            me.kill();
        }
        Ok((me, stdout))
    }

    /// Kills (if still running) and waits for the process.
    pub fn kill(&self) {
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }

    /// Waits for the process to exit normally (after stdout reached EOF).
    pub fn wait(&self) -> Option<std::process::ExitStatus> {
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        c.wait().ok()
    }
}

impl Drop for ManagedChild {
    fn drop(&mut self) {
        self.kill();
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// Runs a command to completion and returns its stdout. The child is tracked
/// (and therefore killable by [`kill_all`]) while it runs.
pub fn run_capture(cmd: Command) -> std::io::Result<Vec<u8>> {
    let (child, mut stdout) = ManagedChild::spawn(cmd)?;
    let mut buf = Vec::new();
    stdout.read_to_end(&mut buf)?;
    let status = child.wait();
    drop(child);
    match status {
        Some(s) if s.success() => Ok(buf),
        Some(s) => Err(std::io::Error::other(format!("process exited with {s}"))),
        None => Err(std::io::Error::other("process wait failed")),
    }
}

/// Number of currently tracked child processes.
pub fn live_children() -> usize {
    registry().lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// Kills and reaps every tracked child and prevents new spawns.
/// Called on application exit.
pub fn kill_all() {
    SHUTDOWN.store(true, Ordering::SeqCst);
    let children: Vec<Arc<Mutex<Child>>> = registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .cloned()
        .collect();
    for c in children {
        let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Whether [`kill_all`] has been called.
pub fn is_shutting_down() -> bool {
    SHUTDOWN.load(Ordering::SeqCst)
}
