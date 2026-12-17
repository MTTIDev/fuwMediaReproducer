use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(path_var) = env::var("PATH") {
        for dir in env::split_paths(&path_var) {
            let cand = dir.join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    let mut roots = Vec::new();
    for env_key in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(base) = env::var(env_key) {
            roots.push(PathBuf::from(base).join("Windows Kits").join("10").join("bin"));
        }
    }

    let mut candidates: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Ok(entries) = std::fs::read_dir(&root) {
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("10.") {
                    let rc = entry.path().join("x64").join("rc.exe");
                    if rc.is_file() {
                        candidates.push(rc);
                    }
                }
            }
        }
        let direct = root.join("x64").join("rc.exe");
        if direct.is_file() {
            candidates.push(direct);
        }
    }

    candidates.sort();
    candidates.pop()
}

fn main() {
    println!("cargo:rerun-if-changed=assets/icon/app.rc");
    println!("cargo:rerun-if-changed=assets/icon/fuwMediaReproducer.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = manifest_dir.join("assets").join("icon").join("app.rc");
    let icon_dir = manifest_dir.join("assets").join("icon");
    let res_path = out_dir.join("app.res");

    let rc_exe = find_rc_exe().unwrap_or_else(|| {
        panic!("Could not locate Windows SDK rc.exe to embed assets/icon/app.rc");
    });

    let status = Command::new(&rc_exe)
        .arg("/nologo")
        .arg("/I")
        .arg(&icon_dir)
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .unwrap_or_else(|e| panic!("Failed to launch {}: {e}", rc_exe.display()));

    if !status.success() {
        panic!("rc.exe exited with status {status} while compiling {}", rc_path.display());
    }

    let res_str = Path::new(&res_path)
        .to_str()
        .expect("UTF-8 OUT_DIR path for app.res");
    println!("cargo:rustc-link-arg-bin=fuwMediaReproducer={res_str}");
}
