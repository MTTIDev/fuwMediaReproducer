#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::thread;

use crossbeam_channel::bounded;
use eframe::egui;
use fuw_media_reproducer::app::{EarlyLaunch, FuwApp};
use fuw_media_reproducer::ffmpeg;
use fuw_media_reproducer::image_loader;
use fuw_media_reproducer::media::{self, MediaKind};
use fuw_media_reproducer::video_player;
use fuw_media_reproducer::win_job;

fn main() -> eframe::Result<()> {
    win_job::init_job_object();
    let initial_path: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from);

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

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("fuwMediaReproducer")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([760.0, 480.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    let res = eframe::run_native(
        "fuwMediaReproducer",
        options,
        Box::new(move |cc| Ok(Box::new(FuwApp::new(cc, initial_path, early)))),
    );

    ffmpeg::kill_all();
    res
}
