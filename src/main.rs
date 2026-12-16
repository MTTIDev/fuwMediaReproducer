#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui;
use fuw_media_reproducer::app::FuwApp;
use fuw_media_reproducer::ffmpeg;
use fuw_media_reproducer::win_job;

fn main() -> eframe::Result<()> {
    win_job::init_job_object();
    let initial_path: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from);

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
        Box::new(move |cc| Ok(Box::new(FuwApp::new(cc, initial_path)))),
    );

    ffmpeg::kill_all();
    res
}
