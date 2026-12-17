//! Helpers for spawning the local `ffmpeg` / `ffprobe` executables.
//!
//! * Every command is created with `CREATE_NO_WINDOW` on Windows so no console
//!   window ever flashes.
//! * Background storyboard/probe commands can run at `BELOW_NORMAL_PRIORITY_CLASS`
//!   so foreground playback never stutters.
//! * Every spawned child is tracked in a global registry (and covered by our
//!   Windows Job Object) and supports a deadlock-free [`ChildKiller`] and shared
//!   [`Watchdog`] timer so no orphaned or wedged processes survive.

use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, ChildStderr, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

/// `CREATE_NO_WINDOW` process creation flag.
#[cfg(windows)]
pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// `BELOW_NORMAL_PRIORITY_CLASS` process creation flag.
#[cfg(windows)]
pub const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// Priority class applied when spawning helper child processes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProcessPriority {
    #[default]
    Normal,
    BelowNormal,
}

static SHUTDOWN: AtomicBool = AtomicBool::new(false);
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

type Registry = Mutex<HashMap<u64, Arc<Mutex<Child>>>>;

fn registry() -> &'static Registry {
    static REG: OnceLock<Registry> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(HashMap::new()))
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) && !name.to_ascii_lowercase().ends_with(".exe") {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(&exe);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn ffmpeg_path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| find_on_path("ffmpeg")).as_ref()
}

pub fn ffprobe_path() -> Option<&'static PathBuf> {
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    PATH.get_or_init(|| find_on_path("ffprobe")).as_ref()
}

/// Creates a silent (no console window) command for `program`.
pub fn silent_command(program: &str) -> Command {
    silent_command_with(program, ProcessPriority::Normal)
}

/// Creates a silent (no console window) command with the requested OS priority.
/// `CommandExt::creation_flags` overwrites any previous flags, so all flags are
/// combined into a single call.
pub fn silent_command_with(program: &str, priority: ProcessPriority) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        let flags = match priority {
            ProcessPriority::Normal => CREATE_NO_WINDOW,
            ProcessPriority::BelowNormal => CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
        };
        cmd.creation_flags(flags);
    }
    #[cfg(not(windows))]
    let _ = priority;
    cmd.stdin(Stdio::null());
    cmd
}

/// `ffmpeg` command with `CREATE_NO_WINDOW` and quiet logging.
pub fn ffmpeg() -> Command {
    ffmpeg_with(ProcessPriority::Normal)
}

/// `ffmpeg` command with explicit OS process priority.
pub fn ffmpeg_with(priority: ProcessPriority) -> Command {
    let mut cmd = match ffmpeg_path() {
        Some(p) => {
            #[allow(unused_mut)]
            let mut c = Command::new(p);
            #[cfg(windows)]
            {
                let flags = match priority {
                    ProcessPriority::Normal => CREATE_NO_WINDOW,
                    ProcessPriority::BelowNormal => CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
                };
                c.creation_flags(flags);
            }
            c.stdin(Stdio::null());
            c
        }
        None => silent_command_with("ffmpeg", priority),
    };
    cmd.args(["-hide_banner", "-nostdin", "-loglevel", "error"]);
    cmd
}

/// `ffprobe` command with `CREATE_NO_WINDOW`.
pub fn ffprobe() -> Command {
    ffprobe_with(ProcessPriority::Normal)
}

/// `ffprobe` command with explicit OS process priority.
pub fn ffprobe_with(priority: ProcessPriority) -> Command {
    match ffprobe_path() {
        Some(p) => {
            #[allow(unused_mut)]
            let mut c = Command::new(p);
            #[cfg(windows)]
            {
                let flags = match priority {
                    ProcessPriority::Normal => CREATE_NO_WINDOW,
                    ProcessPriority::BelowNormal => CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS,
                };
                c.creation_flags(flags);
            }
            c.stdin(Stdio::null());
            c
        }
        None => silent_command_with("ffprobe", priority),
    }
}

/// Whether both `ffmpeg` and `ffprobe` executables are resolvable on `PATH` (< 0.2 ms, zero spawns).
pub fn available() -> bool {
    ffmpeg_path().is_some() && ffprobe_path().is_some()
}

/// Non-blocking handle used by the watchdog or UI thread to terminate a running child.
#[derive(Clone)]
pub struct ChildKiller {
    child: Arc<Mutex<Child>>,
    killed: Arc<AtomicBool>,
}

impl ChildKiller {
    /// Terminates the underlying child process (does not block waiting for exit).
    pub fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
    }

    pub fn was_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }
}

/// A tracked child process. Dropping it kills and reaps the process.
pub struct ManagedChild {
    id: u64,
    child: Arc<Mutex<Child>>,
    killed: Arc<AtomicBool>,
}

impl ManagedChild {
    fn register(mut child: Child) -> std::io::Result<(Self, ChildStdout, Option<ChildStderr>)> {
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout pipe"))?;
        let stderr = child.stderr.take();
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let child = Arc::new(Mutex::new(child));
        let killed = Arc::new(AtomicBool::new(false));
        registry()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, child.clone());
        let me = Self { id, child, killed };
        if SHUTDOWN.load(Ordering::SeqCst) {
            me.kill();
        }
        Ok((me, stdout, stderr))
    }

    /// Spawns `cmd` with piped stdout (stderr discarded) and registers it.
    pub fn spawn(mut cmd: Command) -> std::io::Result<(Self, ChildStdout)> {
        if SHUTDOWN.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("shutting down"));
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::null());
        let child = cmd.spawn()?;
        let (me, stdout, _) = Self::register(child)?;
        Ok((me, stdout))
    }

    /// Spawns `cmd` with both stdout and stderr piped. Callers MUST drain `stderr`
    /// concurrently (e.g. on a scoped thread) so the 4 KB pipe cannot deadlock.
    pub fn spawn_with_stderr(mut cmd: Command) -> std::io::Result<(Self, ChildStdout, ChildStderr)> {
        if SHUTDOWN.load(Ordering::SeqCst) {
            return Err(std::io::Error::other("shutting down"));
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        let child = cmd.spawn()?;
        let (me, stdout, stderr) = Self::register(child)?;
        let stderr = stderr.ok_or_else(|| std::io::Error::other("no stderr pipe"))?;
        Ok((me, stdout, stderr))
    }

    /// Returns a clonable handle to terminate this process from a watchdog or cancel check.
    pub fn killer(&self) -> ChildKiller {
        ChildKiller {
            child: self.child.clone(),
            killed: self.killed.clone(),
        }
    }

    pub fn was_killed(&self) -> bool {
        self.killed.load(Ordering::SeqCst)
    }

    /// Kills (if still running) and waits for the process.
    pub fn kill(&self) {
        self.killed.store(true, Ordering::SeqCst);
        let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
        let _ = c.kill();
        let _ = c.wait();
    }

    /// Waits for the process to exit without holding the lock so [`ChildKiller`]
    /// never blocks if a watchdog timeout fires.
    pub fn wait(&self) -> Option<std::process::ExitStatus> {
        loop {
            {
                let mut c = self.child.lock().unwrap_or_else(|e| e.into_inner());
                match c.try_wait() {
                    Ok(Some(st)) => return Some(st),
                    Ok(None) => {}
                    Err(_) => return None,
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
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

type WatchdogEntry = (u64, Instant, ChildKiller);
type WatchdogState = Arc<(Mutex<Vec<WatchdogEntry>>, Condvar)>;

/// Shared deadline watchdog that kills slow or wedged child processes on time.
pub struct Watchdog {
    next_token: AtomicU64,
    state: WatchdogState,
}

impl Watchdog {
    pub fn global() -> &'static Self {
        static WD: OnceLock<Watchdog> = OnceLock::new();
        WD.get_or_init(|| {
            let state: WatchdogState = Arc::new((Mutex::new(Vec::new()), Condvar::new()));
            let st = state.clone();
            let _ = thread::Builder::new()
                .name("fuw-proc-watchdog".into())
                .spawn(move || loop {
                    let mut expired: Vec<ChildKiller> = Vec::new();
                    {
                        let (lock, cv) = &*st;
                        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            let now = Instant::now();
                            let mut next_dl: Option<Instant> = None;
                            let mut idx = 0;
                            while idx < g.len() {
                                if g[idx].1 <= now {
                                    expired.push(g.swap_remove(idx).2);
                                } else {
                                    next_dl = Some(match next_dl {
                                        Some(prev) => prev.min(g[idx].1),
                                        None => g[idx].1,
                                    });
                                    idx += 1;
                                }
                            }
                            if !expired.is_empty() {
                                break;
                            }
                            if let Some(dl) = next_dl {
                                let wait_dur = dl.saturating_duration_since(Instant::now());
                                if wait_dur.is_zero() {
                                    continue;
                                }
                                let (ng, _) = cv.wait_timeout(g, wait_dur).unwrap_or_else(|e| e.into_inner());
                                g = ng;
                            } else {
                                g = cv.wait(g).unwrap_or_else(|e| e.into_inner());
                            }
                        }
                    }
                    for k in expired {
                        k.kill();
                    }
                });
            Watchdog {
                next_token: AtomicU64::new(1),
                state,
            }
        })
    }

    pub fn arm(&self, timeout: Duration, killer: ChildKiller) -> WatchdogGuard<'_> {
        let token = self.next_token.fetch_add(1, Ordering::Relaxed);
        let deadline = Instant::now() + timeout;
        {
            let (lock, cv) = &*self.state;
            let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
            g.push((token, deadline, killer));
            cv.notify_one();
        }
        WatchdogGuard { wd: self, token }
    }

    fn disarm(&self, token: u64) {
        let (lock, _) = &*self.state;
        let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = g.iter().position(|(t, _, _)| *t == token) {
            g.swap_remove(pos);
        }
    }
}

/// Automatically disarms the watchdog timer when dropped.
pub struct WatchdogGuard<'a> {
    wd: &'a Watchdog,
    token: u64,
}

impl Drop for WatchdogGuard<'_> {
    fn drop(&mut self) {
        self.wd.disarm(self.token);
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

/// Runs a command bounded by `timeout`, killing it via [`Watchdog`] if exceeded.
pub fn run_capture_with_timeout(cmd: Command, timeout: Duration) -> std::io::Result<Vec<u8>> {
    let (child, mut stdout) = ManagedChild::spawn(cmd)?;
    let _guard = Watchdog::global().arm(timeout, child.killer());
    let mut buf = Vec::new();
    let read_res = stdout.read_to_end(&mut buf);
    if child.was_killed() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "ffmpeg/ffprobe watchdog timeout",
        ));
    }
    read_res?;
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
