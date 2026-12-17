#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;
use std::thread;

use crossbeam_channel::bounded;
use eframe::egui;
use fuw_media_reproducer::app::{EarlyLaunch, FuwApp};
use fuw_media_reproducer::ffmpeg;
use fuw_media_reproducer::image_loader;
use fuw_media_reproducer::media::{self, MediaKind};
use fuw_media_reproducer::theme;
use fuw_media_reproducer::video_player;
use fuw_media_reproducer::win_install;
use fuw_media_reproducer::win_job;

fn main() -> eframe::Result<()> {
    let mut initial_path: Option<PathBuf> = None;
    let mut force_setup = false;
    let mut do_uninstall = false;

    for arg in std::env::args_os().skip(1) {
        let s = arg.to_string_lossy();
        if s.eq_ignore_ascii_case("--uninstall") {
            do_uninstall = true;
        } else if s.eq_ignore_ascii_case("--setup") {
            force_setup = true;
        } else if s.eq_ignore_ascii_case("--silent") {
            // Accepted for automated uninstall invocations.
        } else if initial_path.is_none() {
            initial_path = Some(PathBuf::from(arg));
        }
    }

    if do_uninstall {
        let _ = win_install::uninstall_from_windows();
        return Ok(());
    }

    win_job::init_job_object();

    // Kick off file decode / probe + audio sink init BEFORE OpenGL window creation.
    let early = match &initial_path {
        Some(p) if p.is_file() => match media::classify(p) {
            Some(MediaKind::Image) => {
                let p_cl = p.clone();
                let (tx, rx) = bounded(1);
                let _ = thread::Builder::new()
                    .name("fuw-early-img".into())
                    .spawn(move || {
                        let _ = tx.send(image_loader::decode_file(&p_cl, 8192));
                    });
                EarlyLaunch::Image {
                    path: p.clone(),
                    rx,
                }
            }
            Some(MediaKind::Video) => {
                let p_cl = p.clone();
                let (ptx, prx) = bounded(1);
                let _ = thread::Builder::new()
                    .name("fuw-early-probe".into())
                    .spawn(move || {
                        let _ = ptx.send(video_player::probe(&p_cl));
                    });
                let (atx, arx) = bounded(1);
                let _ = thread::Builder::new()
                    .name("fuw-early-audio".into())
                    .spawn(move || {
                        let mut sink = rodio::DeviceSinkBuilder::open_default_sink().ok();
                        if let Some(s) = &mut sink {
                            s.log_on_drop(false);
                        }
                        let _ = atx.send(sink);
                    });
                EarlyLaunch::Video {
                    path: p.clone(),
                    probe_rx: prx,
                    audio_rx: arx,
                }
            }
            None => EarlyLaunch::None,
        },
        _ => EarlyLaunch::None,
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("fuwMediaReproducer")
        .with_inner_size([1280.0, 800.0])
        .with_min_inner_size([760.0, 480.0])
        .with_drag_and_drop(true);
    if let Some(icon) = theme::window_icon_data() {
        viewport = viewport.with_icon(Arc::new(icon));
    }
    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    let res = eframe::run_native(
        "fuwMediaReproducer",
        options,
        Box::new(move |cc| Ok(Box::new(FuwApp::new(cc, initial_path, early, force_setup)))),
    );

    ffmpeg::kill_all();
    res
}
