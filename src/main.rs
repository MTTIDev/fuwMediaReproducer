#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use eframe::egui;
use lumenview::app::LumenApp;
use lumenview::ffmpeg;

fn main() -> eframe::Result<()> {
    let initial_path: Option<PathBuf> = std::env::args_os().nth(1).map(PathBuf::from);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LumenView")
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([640.0, 420.0])
            .with_drag_and_drop(true),
        ..Default::default()
    };

    let res = eframe::run_native(
        "LumenView",
        options,
        Box::new(move |cc| Ok(Box::new(LumenApp::new(cc, initial_path)))),
    );

    ffmpeg::kill_all();
    res
}
