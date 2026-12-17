//! Local offline FLUX.1-dev GGUF (`Q5_K_S`) `Img2Img` engine bridge.
//!
//! Spawns a persistent hidden Python worker (`scripts/flux_worker.py`) inside
//! `%LOCALAPPDATA%\fuwMediaReproducer\flux_engine\.venv` (inheriting the OS
//! Job Object) over a strict JSON-lines stdio protocol with zero runtime network
//! access (`HF_HUB_OFFLINE=1`, `TRANSFORMERS_OFFLINE=1`, `local_files_only=True`).

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{unbounded, Receiver, RecvTimeoutError};
use image::codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder};
use image::{ColorType, ImageEncoder, RgbaImage};
use serde_json::Value;

const EMBEDDED_WORKER_PY: &str = include_str!("../scripts/flux_worker.py");
const EMBEDDED_SETUP_PY: &str = include_str!("../scripts/setup_flux_engine.py");

/// Approximate total footprint of `.venv` + `flux_base` + `flux1-dev-Q5_K_S.gguf` (~21.6 GiB).
pub const EXPECTED_FLUX_BYTES: u64 = 23_180_000_000;

pub type FluxProgressCb<'a> = &'a mut dyn FnMut(usize, usize, &str, Option<RgbaImage>);

/// Base local directory for the isolated Python CUDA environment and FLUX weights.
pub fn flux_engine_dir() -> Option<PathBuf> {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        return Some(
            PathBuf::from(local)
                .join("fuwMediaReproducer")
                .join("flux_engine"),
        );
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
        return Some(
            PathBuf::from(xdg)
                .join("fuwMediaReproducer")
                .join("flux_engine"),
        );
    }
    std::env::var_os("HOME").map(|h| {
        PathBuf::from(h)
            .join(".local")
            .join("share")
            .join("fuwMediaReproducer")
            .join("flux_engine")
    })
}

pub fn flux_python_path_in(engine_dir: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        engine_dir.join(".venv").join("Scripts").join("python.exe")
    }
    #[cfg(not(windows))]
    {
        engine_dir.join(".venv").join("bin").join("python")
    }
}

pub fn flux_python_path() -> Option<PathBuf> {
    flux_engine_dir().map(|d| flux_python_path_in(&d))
}

pub fn flux_worker_script_path() -> Option<PathBuf> {
    flux_engine_dir().map(|d| d.join("flux_worker.py"))
}

pub fn flux_setup_script_path() -> Option<PathBuf> {
    flux_engine_dir().map(|d| d.join("setup_flux_engine.py"))
}

fn dir_non_empty(path: &Path) -> bool {
    fs::read_dir(path)
        .ok()
        .and_then(|mut it| it.next())
        .is_some()
}

/// Checks whether the `.venv`, GGUF transformer, and FLUX base components exist at `engine_dir`.
pub fn is_flux_installed_at(engine_dir: &Path) -> bool {
    let py = flux_python_path_in(engine_dir);
    let gguf = engine_dir
        .join("models")
        .join("flux_gguf")
        .join("flux1-dev-Q5_K_S.gguf");
    let base = engine_dir.join("models").join("flux_base");
    let idx = base.join("model_index.json");

    let py_ok = fs::metadata(&py).map(|m| m.is_file() && m.len() > 0).unwrap_or(false);
    let gguf_ok = fs::metadata(&gguf)
        .map(|m| m.is_file() && m.len() > 1_000_000_000)
        .unwrap_or(false);
    let idx_ok = fs::metadata(&idx).map(|m| m.is_file() && m.len() > 0).unwrap_or(false);

    py_ok
        && gguf_ok
        && idx_ok
        && dir_non_empty(&base.join("vae"))
        && dir_non_empty(&base.join("text_encoder"))
        && dir_non_empty(&base.join("text_encoder_2"))
}

/// Returns `true` when the local offline FLUX engine and Q5_K_S weights are installed.
pub fn is_flux_installed() -> bool {
    flux_engine_dir()
        .map(|d| is_flux_installed_at(&d))
        .unwrap_or(false)
}

fn ensure_embedded_file(dest: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create script dir: {e}"))?;
    }
    if let Ok(existing) = fs::read_to_string(dest) {
        if existing == content {
            return Ok(());
        }
    }
    fs::write(dest, content).map_err(|e| format!("write {}: {e}", dest.display()))
}

pub fn ensure_worker_script() -> Result<PathBuf, String> {
    let path = flux_worker_script_path().ok_or("flux_engine directory unavailable")?;
    ensure_embedded_file(&path, EMBEDDED_WORKER_PY)?;
    Ok(path)
}

pub fn ensure_setup_script() -> Result<PathBuf, String> {
    let path = flux_setup_script_path().ok_or("flux_engine directory unavailable")?;
    ensure_embedded_file(&path, EMBEDDED_SETUP_PY)?;
    Ok(path)
}

#[inline]
fn round_mult16(val: f64, minimum: u32) -> u32 {
    ((val / 16.0).round() as u32 * 16).max(minimum)
}

/// Computes target Pass-1 (`~1.5K`) or Pass-2 (`~3K–4K`) FLUX dimensions preserving aspect ratio.
pub fn plan_flux_dims(src_w: u32, src_h: u32, target_4k: bool) -> [u32; 2] {
    let sw = src_w.max(2) as f64;
    let sh = src_h.max(2) as f64;
    let scale = (1536.0 / sw.max(sh)).min(((1536.0 * 1024.0) / (sw * sh)).sqrt());
    let mut w1 = round_mult16(sw * scale, 512);
    let mut h1 = round_mult16(sh * scale, 512);
    while (w1 as u64) * (h1 as u64) > 1536 * 1024 + 16 * 1536 && w1.max(h1) > 512 {
        if w1 >= h1 {
            w1 -= 16;
        } else {
            h1 -= 16;
        }
    }
    if !target_4k {
        return [w1, h1];
    }
    let s2 = 2.0_f64.min(3840.0 / w1.max(h1) as f64);
    let w2 = round_mult16(w1 as f64 * s2, 512).clamp(w1, 3840);
    let h2 = round_mult16(h1 as f64 * s2, 512).clamp(h1, 3840);
    [w2, h2]
}

/// Parsed JSON-lines event emitted by `scripts/flux_worker.py`.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerLineEvent {
    Ready { pid: Option<u32> },
    Released,
    Progress {
        id: u64,
        done: usize,
        total: usize,
        stage: String,
        partial: Option<PathBuf>,
    },
    Done {
        id: u64,
        output: PathBuf,
        width: u32,
        height: u32,
        elapsed_secs: f32,
        backend: String,
    },
    Error {
        id: u64,
        message: String,
    },
}

pub fn parse_worker_line(line: &str) -> Option<WorkerLineEvent> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    let ev = val.get("event")?.as_str()?;
    match ev {
        "ready" => Some(WorkerLineEvent::Ready {
            pid: val
                .get("pid")
                .and_then(|v| v.as_u64())
                .and_then(|v| u32::try_from(v).ok()),
        }),
        "released" => Some(WorkerLineEvent::Released),
        "progress" => Some(WorkerLineEvent::Progress {
            id: val.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
            done: val.get("done").and_then(|v| v.as_u64()).unwrap_or(0) as usize,
            total: val.get("total").and_then(|v| v.as_u64()).unwrap_or(1).max(1) as usize,
            stage: val
                .get("stage")
                .and_then(|v| v.as_str())
                .unwrap_or("FLUX")
                .to_string(),
            partial: val
                .get("partial")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
        }),
        "done" => Some(WorkerLineEvent::Done {
            id: val.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
            output: PathBuf::from(val.get("output")?.as_str()?),
            width: val.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
            height: val.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
            elapsed_secs: val
                .get("elapsed_secs")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0) as f32,
            backend: val
                .get("backend")
                .and_then(|v| v.as_str())
                .unwrap_or("CUDA FLUX.1-dev")
                .to_string(),
        }),
        "error" => Some(WorkerLineEvent::Error {
            id: val.get("id").and_then(|v| v.as_u64()).unwrap_or(0),
            message: val
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown FLUX worker error")
                .to_string(),
        }),
        _ => None,
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Persistent offscreen Python CUDA worker executing `FluxImg2ImgPipeline` offline.
pub struct FluxSession {
    child: Option<Child>,
    job: Option<crate::win_job::ChildJob>,
    stdin: Option<ChildStdin>,
    event_rx: Option<Receiver<Result<WorkerLineEvent, String>>>,
    reader_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
    next_id: u64,
}

impl FluxSession {
    /// Spawns `flux_worker.py` inside the isolated `flux_engine/.venv` and waits for `ready`.
    pub fn spawn(cancel_check: &dyn Fn() -> bool) -> Result<Option<Self>, String> {
        let engine_dir = flux_engine_dir().ok_or("flux_engine directory unavailable")?;
        if !is_flux_installed_at(&engine_dir) {
            return Err("FLUX.1-dev engine is not installed".into());
        }
        let python_exe = flux_python_path_in(&engine_dir);
        let worker_py = ensure_worker_script()?;

        let mut cmd = Command::new(&python_exe);
        cmd.arg("-u")
            .arg(&worker_py)
            .arg(&engine_dir)
            .env("PYTHONUNBUFFERED", "1")
            .env("HF_HUB_OFFLINE", "1")
            .env("TRANSFORMERS_OFFLINE", "1")
            .env("HF_HUB_DISABLE_TELEMETRY", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to start FLUX Python worker: {e}"))?;
        let job = crate::win_job::ChildJob::new_kill_on_close();
        if let Some(j) = job.as_ref() {
            j.assign_child(&child);
        }
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let (tx, rx) = unbounded::<Result<WorkerLineEvent, String>>();
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(32)));

        let stderr_buf = stderr_tail.clone();
        let stderr_thread = stderr.and_then(|err_pipe| {
            thread::Builder::new()
                .name("fuw-flux-stderr".into())
                .spawn(move || {
                    let reader = BufReader::new(err_pipe);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim().to_string();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let mut q = stderr_buf.lock().unwrap_or_else(|e| e.into_inner());
                        if q.len() >= 32 {
                            q.pop_front();
                        }
                        q.push_back(trimmed);
                    }
                })
                .ok()
        });

        let reader_thread = stdout.and_then(|out_pipe| {
            thread::Builder::new()
                .name("fuw-flux-stdout".into())
                .spawn(move || {
                    let reader = BufReader::new(out_pipe);
                    for line in reader.lines() {
                        match line {
                            Ok(l) => {
                                if let Some(ev) = parse_worker_line(&l) {
                                    if tx.send(Ok(ev)).is_err() {
                                        break;
                                    }
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Err(format!("FLUX stdout read error: {e}")));
                                break;
                            }
                        }
                    }
                })
                .ok()
        });

        let mut sess = Self {
            child: Some(child),
            job,
            stdin,
            event_rx: Some(rx),
            reader_thread,
            stderr_thread,
            stderr_tail,
            next_id: 1,
        };

        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if cancel_check() {
                sess.kill_and_wait();
                return Ok(None);
            }
            if Instant::now() > deadline {
                let tail = sess.recent_stderr();
                sess.kill_and_wait();
                return Err(format!("Timed out waiting for FLUX worker startup. {tail}"));
            }
            let Some(rx_ref) = sess.event_rx.as_ref() else {
                return Err("FLUX event channel unavailable".into());
            };
            match rx_ref.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(WorkerLineEvent::Ready { pid })) => {
                    if let (Some(j), Some(wpid)) = (sess.job.as_ref(), pid) {
                        j.assign_pid(wpid);
                    }
                    return Ok(Some(sess));
                }
                Ok(Ok(WorkerLineEvent::Error { message, .. })) => {
                    let tail = sess.recent_stderr();
                    sess.kill_and_wait();
                    return Err(format!("{message} {tail}").trim().to_string());
                }
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => {
                    let tail = sess.recent_stderr();
                    sess.kill_and_wait();
                    return Err(format!("{e} {tail}").trim().to_string());
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    let tail = sess.recent_stderr();
                    sess.kill_and_wait();
                    return Err(format!("FLUX worker exited during startup. {tail}"));
                }
            }
        }
    }

    fn recent_stderr(&self) -> String {
        let q = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        let lines: Vec<&str> = q.iter().rev().take(6).map(String::as_str).collect();
        if lines.is_empty() {
            String::new()
        } else {
            let mut rev = lines;
            rev.reverse();
            format!("Worker log: {}", rev.join(" | "))
        }
    }

    pub fn is_alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }

    fn send_json(&mut self, msg: &Value) -> Result<(), String> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err("FLUX worker stdin closed".into());
        };
        let line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("Failed writing to FLUX worker: {e}"))
    }

    /// Runs `FluxImg2ImgPipeline` on `src_rgba` (`strength` in `0.30..=0.75`, optional Pass-2 4K tiles).
    pub fn run(
        &mut self,
        src_rgba: &RgbaImage,
        strength: f32,
        target_4k: bool,
        cancel_check: &dyn Fn() -> bool,
        mut on_progress: Option<FluxProgressCb<'_>>,
    ) -> Result<Option<(RgbaImage, f32)>, String> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);

        let work_dir = TempDirGuard(
            std::env::temp_dir().join(format!("fuw_flux_{}_{}", std::process::id(), id)),
        );
        fs::create_dir_all(&work_dir.0).map_err(|e| format!("create temp dir: {e}"))?;
        let in_path = work_dir.0.join("in.png");
        let out_path = work_dir.0.join("out.png");
        let partial_dir = work_dir.0.join("partial");
        fs::create_dir_all(&partial_dir).map_err(|e| format!("create partial dir: {e}"))?;

        {
            let f = File::create(&in_path).map_err(|e| format!("create input PNG: {e}"))?;
            let writer = BufWriter::new(f);
            let encoder = PngEncoder::new_with_quality(
                writer,
                CompressionType::Fast,
                PngFilter::Sub,
            );
            encoder
                .write_image(
                    src_rgba.as_raw(),
                    src_rgba.width(),
                    src_rgba.height(),
                    ColorType::Rgba8.into(),
                )
                .map_err(|e| format!("encode input PNG: {e}"))?;
        }

        let req = serde_json::json!({
            "cmd": "run",
            "id": id,
            "input": in_path.to_string_lossy(),
            "output": out_path.to_string_lossy(),
            "partial_dir": partial_dir.to_string_lossy(),
            "strength": strength.clamp(0.30, 0.75),
            "target_4k": target_4k,
            "seed": 42u64,
        });
        if let Err(e) = self.send_json(&req) {
            let tail = self.recent_stderr();
            self.kill_and_wait();
            return Err(format!("{e} {tail}").trim().to_string());
        }

        loop {
            if cancel_check() {
                self.kill_and_wait();
                return Ok(None);
            }
            let Some(rx_ref) = self.event_rx.as_ref() else {
                return Err("FLUX event channel unavailable".into());
            };
            match rx_ref.recv_timeout(Duration::from_millis(100)) {
                Ok(Ok(WorkerLineEvent::Progress {
                    id: eid,
                    done,
                    total,
                    stage,
                    partial,
                })) if eid == id => {
                    let partial_img = partial
                        .and_then(|p| image::open(&p).ok())
                        .map(|im| im.to_rgba8());
                    if let Some(cb) = on_progress.as_deref_mut() {
                        cb(done, total, &stage, partial_img);
                    }
                }
                Ok(Ok(WorkerLineEvent::Done {
                    id: eid,
                    output,
                    elapsed_secs,
                    ..
                })) if eid == id => {
                    let img = image::open(&output)
                        .map_err(|e| format!("load FLUX output {}: {e}", output.display()))?
                        .to_rgba8();
                    return Ok(Some((img, elapsed_secs)));
                }
                Ok(Ok(WorkerLineEvent::Error { id: eid, message })) if eid == id => {
                    let tail = self.recent_stderr();
                    return Err(format!("{message} {tail}").trim().to_string());
                }
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => {
                    let tail = self.recent_stderr();
                    self.kill_and_wait();
                    return Err(format!("{e} {tail}").trim().to_string());
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !self.is_alive() {
                        let tail = self.recent_stderr();
                        self.kill_and_wait();
                        return Err(format!("FLUX worker stopped unexpectedly. {tail}"));
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    let tail = self.recent_stderr();
                    self.kill_and_wait();
                    return Err(format!("FLUX worker disconnected. {tail}"));
                }
            }
        }
    }

    fn kill_and_wait(&mut self) {
        self.stdin.take();
        if let Some(mut j) = self.job.take() {
            j.terminate();
        }
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        if let Some(h) = self.reader_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        self.event_rx.take();
    }

    pub fn shutdown(&mut self) {
        if self.stdin.is_some() {
            let _ = self.send_json(&serde_json::json!({ "cmd": "shutdown" }));
        }
        self.stdin.take();
        if let Some(mut c) = self.child.take() {
            let deadline = Instant::now() + Duration::from_millis(1500);
            loop {
                match c.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        thread::sleep(Duration::from_millis(50));
                    }
                    _ => {
                        if let Some(mut j) = self.job.take() {
                            j.terminate();
                        }
                        let _ = c.kill();
                        let _ = c.wait();
                        break;
                    }
                }
            }
        }
        if let Some(h) = self.reader_thread.take() {
            let _ = h.join();
        }
        if let Some(h) = self.stderr_thread.take() {
            let _ = h.join();
        }
        self.event_rx.take();
        // Dropping `ChildJob` closes the kill-on-close handle so any grandchild shim also exits.
        let _ = self.job.take();
    }
}

impl Drop for FluxSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn find_system_python() -> Result<String, String> {
    for candidate in ["python", "python3"] {
        let mut cmd = Command::new(candidate);
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if cmd.status().is_ok_and(|s| s.success()) {
            return Ok(candidate.to_string());
        }
    }
    Err("Python 3.10+ was not found on PATH (required to bootstrap FLUX.1-dev)".into())
}

/// Runs `scripts/setup_flux_engine.py` on demand with live progress & cancel support.
pub fn install_flux_engine_with_progress(
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u64),
    mut on_verifying: impl FnMut(),
) -> Result<(), String> {
    if is_flux_installed() {
        on_progress(EXPECTED_FLUX_BYTES);
        return Ok(());
    }
    let py = find_system_python()?;
    let setup_py = ensure_setup_script()?;
    let engine_dir = flux_engine_dir().ok_or("flux_engine directory unavailable")?;
    fs::create_dir_all(&engine_dir).map_err(|e| format!("create flux_engine dir: {e}"))?;

    let mut cmd = Command::new(py);
    cmd.arg("-u")
        .arg(&setup_py)
        .arg("--engine-dir")
        .arg(&engine_dir)
        .env("PYTHONUNBUFFERED", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start FLUX installer: {e}"))?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let pct_state = Arc::new(Mutex::new((0u64, false)));
    let pct_writer = pct_state.clone();
    let out_thread = stdout.and_then(|out_pipe| {
        thread::Builder::new()
            .name("fuw-flux-setup-out".into())
            .spawn(move || {
                for line in BufReader::new(out_pipe).lines().map_while(Result::ok) {
                    if let Some(rest) = line.trim().strip_prefix("FLUX_SETUP_PROGRESS ") {
                        if let Ok(pct) = rest.trim().parse::<u64>() {
                            let mut st = pct_writer.lock().unwrap_or_else(|e| e.into_inner());
                            st.0 = pct.min(100);
                            if st.0 >= 98 {
                                st.1 = true;
                            }
                        }
                    }
                }
            })
            .ok()
    });

    let err_tail = Arc::new(Mutex::new(VecDeque::<String>::with_capacity(16)));
    let err_writer = err_tail.clone();
    let err_thread = stderr.and_then(|err_pipe| {
        thread::Builder::new()
            .name("fuw-flux-setup-err".into())
            .spawn(move || {
                for line in BufReader::new(err_pipe).lines().map_while(Result::ok) {
                    let t = line.trim().to_string();
                    if !t.is_empty() {
                        let mut q = err_writer.lock().unwrap_or_else(|e| e.into_inner());
                        if q.len() >= 16 {
                            q.pop_front();
                        }
                        q.push_back(t);
                    }
                }
            })
            .ok()
    });

    let mut notified_verify = false;
    let status = loop {
        if cancel.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = out_thread {
                let _ = h.join();
            }
            if let Some(h) = err_thread {
                let _ = h.join();
            }
            return Err("Download canceled".into());
        }
        let (pct, verifying) = *pct_state.lock().unwrap_or_else(|e| e.into_inner());
        if verifying && !notified_verify {
            notified_verify = true;
            on_verifying();
        }
        on_progress((EXPECTED_FLUX_BYTES * pct) / 100);

        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => thread::sleep(Duration::from_millis(150)),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("FLUX installer wait failed: {e}"));
            }
        }
    };

    if let Some(h) = out_thread {
        let _ = h.join();
    }
    if let Some(h) = err_thread {
        let _ = h.join();
    }

    if !status.success() {
        let q = err_tail.lock().unwrap_or_else(|e| e.into_inner());
        let detail: Vec<&str> = q.iter().map(String::as_str).collect();
        return Err(if detail.is_empty() {
            format!("FLUX setup failed ({status})")
        } else {
            detail.join(" | ")
        });
    }
    if !is_flux_installed_at(&engine_dir) {
        return Err("FLUX setup completed but expected weight files were not found".into());
    }
    on_progress(EXPECTED_FLUX_BYTES);
    Ok(())
}

/// Removes the local `flux_engine` directory completely.
pub fn delete_flux_engine() -> Result<(), String> {
    let Some(dir) = flux_engine_dir() else {
        return Ok(());
    };
    if dir.exists() {
        fs::remove_dir_all(&dir).map_err(|e| format!("remove {}: {e}", dir.display()))?;
    }
    Ok(())
}

/// Edge-preserving low-res bilateral filter used as fast deblock fallback before FLUX Img2Img.
pub fn bilateral_deblock_lowres(
    src: &RgbaImage,
    radius: i32,
    sigma_s: f32,
    sigma_r_px: f32,
) -> RgbaImage {
    let w = src.width() as i32;
    let h = src.height() as i32;
    if w <= 1 || h <= 1 || radius <= 0 {
        return src.clone();
    }
    let mut out = src.clone();
    let inv_2s2 = -0.5 / (sigma_s * sigma_s);
    let inv_2r2 = -0.5 / (sigma_r_px * sigma_r_px);
    let raw = src.as_raw();
    let row_bytes = src.width() as usize * 4;
    let threads = thread::available_parallelism()
        .map(|n| n.get().clamp(1, 16))
        .unwrap_or(4);
    let rows_per_chunk = (src.height() as usize).div_ceil(threads).max(1);

    thread::scope(|scope| {
        for (chunk_idx, dst_chunk) in out
            .as_mut()
            .chunks_mut(rows_per_chunk * row_bytes)
            .enumerate()
        {
            let y_start = chunk_idx * rows_per_chunk;
            scope.spawn(move || {
                let n_rows = dst_chunk.len() / row_bytes;
                for local_y in 0..n_rows {
                    let y = (y_start + local_y) as i32;
                    let dst_row = &mut dst_chunk[local_y * row_bytes..(local_y + 1) * row_bytes];
                    for x in 0..w {
                        let ci = ((y * w + x) as usize) * 4;
                        let cr = raw[ci] as f32;
                        let cg = raw[ci + 1] as f32;
                        let cb = raw[ci + 2] as f32;
                        let (mut sr, mut sg, mut sb, mut sw) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
                        for dy in -radius..=radius {
                            let yy = (y + dy).clamp(0, h - 1);
                            for dx in -radius..=radius {
                                let xx = (x + dx).clamp(0, w - 1);
                                let ni = ((yy * w + xx) as usize) * 4;
                                let nr = raw[ni] as f32;
                                let ng = raw[ni + 1] as f32;
                                let nb = raw[ni + 2] as f32;
                                let ds2 = (dx * dx + dy * dy) as f32;
                                let dr = nr - cr;
                                let dg = ng - cg;
                                let db = nb - cb;
                                let dc2 = (dr * dr + dg * dg + db * db) * (1.0 / 3.0);
                                let w_val = (ds2 * inv_2s2 + dc2 * inv_2r2).exp();
                                sr += nr * w_val;
                                sg += ng * w_val;
                                sb += nb * w_val;
                                sw += w_val;
                            }
                        }
                        let inv = 1.0 / sw.max(1e-6);
                        let di = x as usize * 4;
                        dst_row[di] = (sr * inv).round().clamp(0.0, 255.0) as u8;
                        dst_row[di + 1] = (sg * inv).round().clamp(0.0, 255.0) as u8;
                        dst_row[di + 2] = (sb * inv).round().clamp(0.0, 255.0) as u8;
                    }
                }
            });
        }
    });
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn dims_planning_handles_diverse_aspects() {
        assert_eq!(plan_flux_dims(128, 192, false), [1024, 1536]);
        assert_eq!(plan_flux_dims(128, 192, true), [2048, 3072]);
        assert_eq!(plan_flux_dims(192, 128, false), [1536, 1024]);
        assert_eq!(plan_flux_dims(192, 128, true), [3072, 2048]);
        let [w16, h16] = plan_flux_dims(1920, 1080, true);
        assert_eq!(w16 % 16, 0);
        assert_eq!(h16 % 16, 0);
        assert!(w16 <= 3840 && h16 <= 3840);
        let [ws, hs] = plan_flux_dims(400, 400, true);
        assert_eq!(ws, hs);
        assert_eq!(ws % 16, 0);
    }

    #[test]
    fn parses_worker_json_events() {
        assert_eq!(
            parse_worker_line(r#"{"event":"ready"}"#),
            Some(WorkerLineEvent::Ready { pid: None })
        );
        assert_eq!(
            parse_worker_line(r#"{"event":"ready","pid":4242}"#),
            Some(WorkerLineEvent::Ready { pid: Some(4242) })
        );
        assert_eq!(
            parse_worker_line(r#"{"event":"progress","id":3,"done":7,"total":20,"stage":"FLUX Pass 1","partial":null}"#),
            Some(WorkerLineEvent::Progress {
                id: 3,
                done: 7,
                total: 20,
                stage: "FLUX Pass 1".into(),
                partial: None,
            })
        );
        assert_eq!(
            parse_worker_line(r#"{"event":"done","id":3,"output":"C:/tmp/out.png","width":3072,"height":2048,"elapsed_secs":142.5,"backend":"CUDA FLUX.1-dev"}"#),
            Some(WorkerLineEvent::Done {
                id: 3,
                output: PathBuf::from("C:/tmp/out.png"),
                width: 3072,
                height: 2048,
                elapsed_secs: 142.5,
                backend: "CUDA FLUX.1-dev".into(),
            })
        );
        assert_eq!(parse_worker_line("non-json CUDA info"), None);
    }

    #[test]
    fn install_check_rejects_empty_dir() {
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let tmp = std::env::temp_dir().join(format!("fuw_flux_test_{}_{}", std::process::id(), nanos));
        fs::create_dir_all(&tmp).unwrap();
        assert!(!is_flux_installed_at(&tmp));
        let _ = fs::remove_dir_all(&tmp);
    }
}
