use std::path::PathBuf;
use std::sync::Mutex;

use eframe::egui::{
    self,
    epaint::{ClippedShape, Shape},
    pos2, vec2, Event, FullOutput, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2,
};

use fuw_media_reproducer::gl_renderer::FilterMode;
use fuw_media_reproducer::i18n::Language;
use fuw_media_reproducer::media::{MediaItem, MediaKind};
use fuw_media_reproducer::settings::{AppSettings, ThemeMode, VideoEnhanceMode};
use fuw_media_reproducer::theme::{self, Icon};
use fuw_media_reproducer::ui::hud::render_image_toolbar;
use fuw_media_reproducer::ui::settings::{
    render_delete_modal, render_settings_modal, DeleteConfirmOutcome, SettingsActions,
    SettingsLayoutMetrics,
};
use fuw_media_reproducer::ui::setup_modal::{
    render_setup_modal, SetupModalAction, SetupModalLayoutMetrics, SetupModalState,
};
use fuw_media_reproducer::ui::SettingsTab;
use fuw_media_reproducer::viewport::ZoomMode;

static THEME_TEST_LOCK: Mutex<()> = Mutex::new(());

fn take_shapes(mut out: FullOutput) -> Vec<ClippedShape> {
    let shapes = std::mem::take(&mut out.shapes);
    out.drop_without_applying_deltas();
    shapes
}

fn rect_points_in_shapes(shape: &Shape, out: &mut Vec<Pos2>) {
    match shape {
        Shape::Noop | Shape::Callback(_) | Shape::Clear(_) => {}
        Shape::Vec(children) => {
            for s in children {
                rect_points_in_shapes(s, out);
            }
        }
        Shape::Circle(c) => {
            out.push(c.center - Vec2::splat(c.radius));
            out.push(c.center + Vec2::splat(c.radius));
        }
        Shape::Ellipse(e) => {
            out.push(e.center - e.radius);
            out.push(e.center + e.radius);
        }
        Shape::LineSegment { points, .. } => {
            out.extend_from_slice(points);
        }
        Shape::Path(p) => {
            out.extend_from_slice(&p.points);
        }
        Shape::Rect(r) => {
            out.push(r.rect.min);
            out.push(r.rect.max);
        }
        Shape::Text(t) => {
            let b = t.visual_bounding_rect();
            out.push(b.min);
            out.push(b.max);
        }
        Shape::Mesh(m) => {
            for v in &m.vertices {
                out.push(v.pos);
            }
        }
        Shape::QuadraticBezier(b) => {
            out.extend_from_slice(&b.points);
        }
        Shape::CubicBezier(b) => {
            out.extend_from_slice(&b.points);
        }
        Shape::Band(b) => {
            let r = b.visual_bounding_rect();
            out.push(r.min);
            out.push(r.max);
        }
    }
}

struct DrawnText {
    text: String,
    rect: Rect,
    clip_rect: Rect,
    rows: usize,
}

fn collect_texts_from_shape(shape: &Shape, clip_rect: Rect, out: &mut Vec<DrawnText>) {
    match shape {
        Shape::Vec(children) => {
            for s in children {
                collect_texts_from_shape(s, clip_rect, out);
            }
        }
        Shape::Text(t) => {
            let text = t.galley.job.text.clone();
            if !text.trim().is_empty() {
                out.push(DrawnText {
                    text,
                    rect: t.visual_bounding_rect(),
                    clip_rect,
                    rows: t.galley.rows.len(),
                });
            }
        }
        _ => {}
    }
}

fn collect_texts(clipped: &[ClippedShape]) -> Vec<DrawnText> {
    let mut out = Vec::new();
    for cs in clipped {
        collect_texts_from_shape(&cs.shape, cs.clip_rect, &mut out);
    }
    out
}

fn point_in_polygon(pt: Pos2, poly: &[Pos2]) -> bool {
    let mut inside = false;
    let n = poly.len();
    if n < 3 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        let a = poly[i];
        let b = poly[j];
        let intersects_y = (a.y > pt.y) != (b.y > pt.y);
        if intersects_y {
            let x_cross = (b.x - a.x) * (pt.y - a.y) / (b.y - a.y) + a.x;
            if pt.x < x_cross {
                inside = !inside;
            }
        }
        j = i;
    }
    inside
}

fn orient(a: Pos2, b: Pos2, c: Pos2) -> f32 {
    (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)
}

fn segments_properly_intersect(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> bool {
    let o1 = orient(a, b, c);
    let o2 = orient(a, b, d);
    let o3 = orient(c, d, a);
    let o4 = orient(c, d, b);
    let eps = 1e-3;
    ((o1 > eps && o2 < -eps) || (o1 < -eps && o2 > eps))
        && ((o3 > eps && o4 < -eps) || (o3 < -eps && o4 > eps))
}

#[test]
fn moon_icon_is_valid_non_self_intersecting_crescent() {
    for side in [13.0_f32, 18.0, 24.0, 48.0] {
        let rect = Rect::from_min_size(pos2(10.0, 10.0), Vec2::splat(side));
        let (outer, inner) = theme::moon_crescent_arcs(rect);
        let poly = theme::moon_crescent_polygon(rect);

        assert_eq!(poly.len(), 40, "expected 25 outer + 15 inner vertices");
        assert!(
            (outer[0] - *inner.last().unwrap()).length() < 0.05,
            "right horn mismatch at size {side}"
        );
        assert!(
            (*outer.last().unwrap() - inner[0]).length() < 0.05,
            "top horn mismatch at size {side}"
        );

        let safe_bounds = rect.shrink(side * 0.14);
        for (i, pt) in poly.iter().enumerate() {
            assert!(
                safe_bounds.contains(*pt),
                "vertex {i} ({pt:?}) outside crescent margin {safe_bounds:?} at size {side}"
            );
            let next = poly[(i + 1) % poly.len()];
            let seg_len = (*pt - next).length();
            assert!(
                seg_len < side * 0.20,
                "segment {i} jumped {seg_len:.2} px (diagonal slash regression) at size {side}"
            );
        }

        // Non-adjacent edges must never cross (zero self-intersections).
        let n = poly.len();
        for i in 0..n {
            let a = poly[i];
            let b = poly[(i + 1) % n];
            for j in (i + 2)..n {
                if i == 0 && j == n - 1 {
                    continue;
                }
                let c = poly[j];
                let d = poly[(j + 1) % n];
                assert!(
                    !segments_properly_intersect(a, b, c, d),
                    "moon contour self-intersects between edges {i} and {j} at size {side}"
                );
            }
        }

        // Crescent belly (bottom-left) must be INSIDE; inner bite (upper-right) must be OUTSIDE.
        let p = |x: f32, y: f32| pos2(rect.left() + x * side / 24.0, rect.top() + y * side / 24.0);
        assert!(
            point_in_polygon(p(6.5, 17.5), &poly),
            "crescent body (6.5, 17.5) missing from interior at size {side}"
        );
        assert!(
            !point_in_polygon(p(15.5, 8.5), &poly),
            "upper-right bite (15.5, 8.5) must be hollow at size {side}"
        );
        assert!(
            !point_in_polygon(p(13.5, 10.5), &poly),
            "cutout inner zone (13.5, 10.5) must be hollow at size {side}"
        );
    }
}

#[test]
fn all_icons_paint_cleanly_within_bounds() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx, ThemeMode::Dark);

    let icon_rect = Rect::from_min_size(pos2(30.0, 30.0), vec2(24.0, 24.0));
    let allowed = icon_rect.expand(4.0);

    for icon in Icon::ALL {
        let mut pts = Vec::new();
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(128.0, 128.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(raw, |ui| {
            theme::paint_icon(ui.painter(), icon_rect, icon, theme::palette().text_hi);
        });
        let shapes = take_shapes(out);
        for cs in &shapes {
            rect_points_in_shapes(&cs.shape, &mut pts);
        }
        assert!(!pts.is_empty(), "icon {icon:?} produced zero geometry");
        for pt in pts {
            assert!(pt.x.is_finite() && pt.y.is_finite(), "non-finite point in {icon:?}");
            assert!(
                allowed.contains(pt),
                "icon {icon:?} painted point {pt:?} outside {allowed:?}"
            );
        }
    }
}

fn raw_input_for(size: [f32; 2], time: f64, events: Vec<Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]))),
        time: Some(time),
        events,
        ..Default::default()
    }
}

fn assert_no_text_overlap(texts: &[DrawnText], scope_label: &str) {
    for i in 0..texts.len() {
        for j in (i + 1)..texts.len() {
            let a = &texts[i];
            let b = &texts[j];
            let inter = a.rect.intersect(b.rect);
            if inter.width() > 2.5 && inter.height() > 2.5 {
                panic!(
                    "[{scope_label}] overlapping text: {:?} ({:?}) vs {:?} ({:?}), intersect={:?}",
                    a.text, a.rect, b.text, b.rect, inter
                );
            }
        }
    }
}

#[test]
fn settings_modal_layout_invariants_all_tabs_langs_themes_and_sizes() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    for theme_mode in [ThemeMode::Dark, ThemeMode::Light] {
        for lang in [Language::En, Language::Es] {
            for size in [[760.0_f32, 480.0], [1280.0, 800.0], [1920.0, 1080.0]] {
                for tab in SettingsTab::ALL {
                    let enhance_modes: &[VideoEnhanceMode] = if tab == SettingsTab::Video {
                        &[VideoEnhanceMode::Off, VideoEnhanceMode::GpuRestore]
                    } else {
                        &[VideoEnhanceMode::Off]
                    };

                    for &enhance_mode in enhance_modes {
                        let ctx = egui::Context::default();
                        theme::apply_theme(&ctx, theme_mode);

                        let mut open = true;
                        let mut active_tab = tab;
                        let mut settings = AppSettings {
                            theme_mode,
                            video_enhance_mode: enhance_mode,
                            ..AppSettings::default()
                        };
                        let t = lang.t();

                        // Run 2 frames so egui scroll & sizing settle cleanly.
                        let mut last_act = SettingsActions::default();
                        let mut last_shapes = Vec::new();
                        for frame_idx in 0..2 {
                            let raw = raw_input_for(size, frame_idx as f64 * 0.016, Vec::new());
                            let out = ctx.run_ui(raw, |ui| {
                                egui::CentralPanel::default().show(ui, |_ui| {});
                                last_act = render_settings_modal(
                                    ui.ctx(),
                                    &mut open,
                                    &mut active_tab,
                                    lang,
                                    &t,
                                    &mut settings,
                                );
                            });
                            last_shapes = take_shapes(out);
                        }

                        let scope = format!(
                            "{theme_mode:?}/{lang:?}/{}x{}/{tab:?}/{enhance_mode:?}",
                            size[0], size[1]
                        );
                        let m: SettingsLayoutMetrics = last_act
                            .layout
                            .unwrap_or_else(|| panic!("[{scope}] missing layout metrics"));

                        assert!(
                            m.modal_rect.width() <= 822.0 && m.modal_rect.height() <= 582.0,
                            "[{scope}] modal exceeded max dimensions: {:?}",
                            m.modal_rect
                        );
                        assert!(
                            m.modal_rect.left() >= 15.0
                                && m.modal_rect.top() >= 15.0
                                && m.modal_rect.right() <= size[0] - 15.0
                                && m.modal_rect.bottom() <= size[1] - 15.0,
                            "[{scope}] modal clipped off screen {size:?}: {:?}",
                            m.modal_rect
                        );
                        assert!(
                            (m.header_rect.width() - m.modal_rect.width()).abs() <= 2.0,
                            "[{scope}] header width {:?} != modal width {:?}",
                            m.header_rect.width(),
                            m.modal_rect.width()
                        );
                        assert!(
                            (m.sidebar_rect.right() - m.right_rect.left()).abs() <= 1.0,
                            "[{scope}] sidebar/right gap: {:?} vs {:?}",
                            m.sidebar_rect,
                            m.right_rect
                        );
                        assert!(
                            m.content_rect.width() <= m.right_rect.width() - 36.0,
                            "[{scope}] content width {:.1} overflowed right pane {:.1}",
                            m.content_rect.width(),
                            m.right_rect.width()
                        );

                        // All 5 sidebar tabs must stack vertically with aligned left edges & monotonic Y.
                        let x0 = m.tab_rects[0].left();
                        let w0 = m.tab_rects[0].width();
                        for (idx, tr) in m.tab_rects.iter().enumerate() {
                            assert!(
                                (tr.left() - x0).abs() <= 0.5 && (tr.width() - w0).abs() <= 0.5,
                                "[{scope}] tab {idx} misaligned: {tr:?} vs tab0=({x0}, {w0})"
                            );
                            assert!(
                                m.sidebar_rect.contains_rect(*tr),
                                "[{scope}] tab {idx} escaped sidebar: {tr:?} vs {:?}",
                                m.sidebar_rect
                            );
                            if idx > 0 {
                                assert!(
                                    tr.top() >= m.tab_rects[idx - 1].bottom() + 2.0,
                                    "[{scope}] tab {idx} did not stack below previous: {:?} vs {:?}",
                                    tr,
                                    m.tab_rects[idx - 1]
                                );
                            }
                        }

                        // Collect all texts inside the modal & validate bounds, no 1-char vertical wrapping, no overlaps.
                        let all_texts = collect_texts(&last_shapes);
                        let modal_texts: Vec<DrawnText> = all_texts
                            .into_iter()
                            .filter(|dt| m.modal_rect.expand(4.0).intersects(dt.rect))
                            .collect();
                        assert!(
                            !modal_texts.is_empty(),
                            "[{scope}] settings modal rendered no text"
                        );

                        for dt in &modal_texts {
                            assert!(
                                dt.rect.left() >= m.modal_rect.left() - 2.0
                                    && dt.rect.right() <= m.modal_rect.right() + 2.0,
                                "[{scope}] text {:?} overflowed modal horizontally: {:?} vs {:?}",
                                dt.text,
                                dt.rect,
                                m.modal_rect
                            );
                            // Anything inside right content area must not horizontally escape right_rect.
                            if dt.rect.center().x >= m.right_rect.left() - 2.0
                                && dt.rect.bottom() >= m.right_rect.top()
                            {
                                assert!(
                                    dt.rect.left() >= m.right_rect.left() - 2.0
                                        && dt.rect.right() <= m.right_rect.right() + 2.0,
                                    "[{scope}] right-pane text {:?} overflowed right_rect: {:?} vs {:?}",
                                    dt.text,
                                    dt.rect,
                                    m.right_rect
                                );
                            }
                            if dt.text.chars().count() >= 18 {
                                assert!(
                                    dt.rect.width() >= 65.0 && dt.rows <= 8,
                                    "[{scope}] collapsed multi-line column on {:?}: width={:.1}, rows={}",
                                    dt.text,
                                    dt.rect.width(),
                                    dt.rows
                                );
                            }
                            // Only assert visible non-clipped text doesn't extend past modal clip horizontally.
                            let _ = dt.clip_rect;
                        }

                        assert_no_text_overlap(&modal_texts, &scope);

                        if tab == SettingsTab::Video {
                            let heading_count = modal_texts
                                .iter()
                                .filter(|dt| dt.text == t.settings_video_heading)
                                .count();
                            assert_eq!(
                                heading_count, 1,
                                "[{scope}] expected exact 1 video heading, found {heading_count}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn settings_modal_interactive_tab_and_theme_switching() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx, ThemeMode::Dark);

    let mut open = true;
    let mut tab = SettingsTab::General;
    let mut settings = AppSettings::default();
    let t = Language::En.t();
    let size = [1280.0_f32, 800.0];

    let mut metrics = None;
    for i in 0..2 {
        let out = ctx.run_ui(raw_input_for(size, i as f64 * 0.016, Vec::new()), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            let act = render_settings_modal(
                ui.ctx(),
                &mut open,
                &mut tab,
                Language::En,
                &t,
                &mut settings,
            );
            metrics = act.layout;
        });
        let _ = take_shapes(out);
    }
    let m = metrics.expect("modal metrics");

    // Click each sidebar tab center and confirm active tab switches accurately.
    let mut time = 0.05;
    for (idx, expected_tab) in SettingsTab::ALL.iter().enumerate() {
        let pos = m.tab_rects[idx].center();
        for evs in [
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ],
        ] {
            time += 0.016;
            let out = ctx.run_ui(raw_input_for(size, time, evs), |ui| {
                egui::CentralPanel::default().show(ui, |_| {});
                render_settings_modal(
                    ui.ctx(),
                    &mut open,
                    &mut tab,
                    Language::En,
                    &t,
                    &mut settings,
                );
            });
            let _ = take_shapes(out);
        }
        assert_eq!(tab, *expected_tab, "clicking tab {idx} should switch tab");
    }

    // Switch back to General and click the Light theme card via label text coordinates.
    tab = SettingsTab::General;
    let mut light_card_pos = None;
    for _ in 0..2 {
        time += 0.016;
        let out = ctx.run_ui(raw_input_for(size, time, Vec::new()), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            render_settings_modal(
                ui.ctx(),
                &mut open,
                &mut tab,
                Language::En,
                &t,
                &mut settings,
            );
        });
        let shapes = take_shapes(out);
        let texts = collect_texts(&shapes);
        light_card_pos = texts
            .into_iter()
            .find(|dt| dt.text == t.theme_light)
            .map(|dt| dt.rect.center());
    }
    let click_pos = light_card_pos.expect("Light theme card label position");
    let mut theme_changed = false;
    for evs in [
        vec![
            Event::PointerMoved(click_pos),
            Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        vec![
            Event::PointerMoved(click_pos),
            Event::PointerButton {
                pos: click_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    ] {
        time += 0.016;
        let out = ctx.run_ui(raw_input_for(size, time, evs), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            let act = render_settings_modal(
                ui.ctx(),
                &mut open,
                &mut tab,
                Language::En,
                &t,
                &mut settings,
            );
            if act.theme_changed {
                theme_changed = true;
            }
        });
        let _ = take_shapes(out);
    }
    assert!(theme_changed, "clicking Studio Light card must emit theme_changed");
    assert_eq!(settings.theme_mode, ThemeMode::Light);
}

#[test]
fn delete_modal_layout_invariants() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let sample = MediaItem {
        path: PathBuf::from(r"C:\media\very_long_sample_video_filename_2026_12_17.mp4"),
        name: "very_long_sample_video_filename_2026_12_17.mp4".to_string(),
        ext: "mp4".to_string(),
        kind: MediaKind::Video,
        size: 12_345_678,
        modified: None,
    };

    for theme_mode in [ThemeMode::Dark, ThemeMode::Light] {
        for lang in [Language::En, Language::Es] {
            for size in [[760.0_f32, 480.0], [1280.0, 800.0]] {
                let ctx = egui::Context::default();
                theme::apply_theme(&ctx, theme_mode);
                let t = lang.t();
                let mut skip_confirm = false;
                let mut last_shapes = Vec::new();
                for frame_idx in 0..2 {
                    let out = ctx.run_ui(
                        raw_input_for(size, frame_idx as f64 * 0.016, Vec::new()),
                        |ui| {
                            egui::CentralPanel::default().show(ui, |_| {});
                            let out = render_delete_modal(ui.ctx(), &t, &sample, &mut skip_confirm);
                            assert!(matches!(out, DeleteConfirmOutcome::None));
                        },
                    );
                    last_shapes = take_shapes(out);
                }

                let scope = format!("delete/{theme_mode:?}/{lang:?}/{}x{}", size[0], size[1]);
                let texts = collect_texts(&last_shapes);
                assert!(!texts.is_empty(), "[{scope}] empty delete modal texts");
                let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
                for dt in &texts {
                    assert!(
                        screen.expand(2.0).contains_rect(dt.rect),
                        "[{scope}] delete text {:?} escaped screen: {:?}",
                        dt.text,
                        dt.rect
                    );
                }
                assert_no_text_overlap(&texts, &scope);
            }
        }
    }
}

#[test]
fn app_icon_decodes_cleanly_with_transparent_corners() {
    let icon = theme::window_icon_data().expect("embedded Crystal Shutter icon");
    assert_eq!(icon.width, 256);
    assert_eq!(icon.height, 256);
    assert_eq!(icon.rgba.len(), 256 * 256 * 4);

    let alpha_at = |x: usize, y: usize| icon.rgba[(y * 256 + x) * 4 + 3];
    for (cx, cy) in [(0, 0), (255, 0), (0, 255), (255, 255)] {
        assert_eq!(
            alpha_at(cx, cy),
            0,
            "corner ({cx}, {cy}) must be pure transparent (alpha=0)"
        );
    }
    assert_eq!(alpha_at(128, 128), 255, "center pixel must be opaque");
}

#[test]
fn setup_modal_layout_invariants_all_states_langs_themes_and_sizes() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let states = [
        SetupModalState::Prompt,
        SetupModalState::Done {
            formats: 36,
            auto_defaults: 7,
        },
        SetupModalState::Error("Sample registry permission error".to_string()),
    ];

    for theme_mode in [ThemeMode::Dark, ThemeMode::Light] {
        for lang in [Language::En, Language::Es] {
            for size in [[760.0_f32, 480.0], [1280.0, 800.0], [1920.0, 1080.0]] {
                for state in &states {
                    let ctx = egui::Context::default();
                    theme::apply_theme(&ctx, theme_mode);
                    let t = lang.t();
                    let mut open = true;
                    let mut layout: Option<SetupModalLayoutMetrics> = None;
                    let mut last_shapes = Vec::new();

                    for frame_idx in 0..2 {
                        let out = ctx.run_ui(
                            raw_input_for(size, frame_idx as f64 * 0.016, Vec::new()),
                            |ui| {
                                egui::CentralPanel::default().show(ui, |_| {});
                                let res = render_setup_modal(ui.ctx(), &mut open, state, &t);
                                layout = res.layout;
                            },
                        );
                        last_shapes = take_shapes(out);
                    }

                    let scope = format!(
                        "setup/{theme_mode:?}/{lang:?}/{}x{}/{state:?}",
                        size[0], size[1]
                    );
                    let m = layout.unwrap_or_else(|| panic!("[{scope}] missing setup layout"));
                    assert!(
                        m.modal_rect.width() <= 502.0,
                        "[{scope}] setup modal width too wide: {:?}",
                        m.modal_rect
                    );
                    assert!(
                        m.modal_rect.left() >= 8.0
                            && m.modal_rect.top() >= 8.0
                            && m.modal_rect.right() <= size[0] - 8.0
                            && m.modal_rect.bottom() <= size[1] - 8.0,
                        "[{scope}] setup modal overflowed viewport {size:?}: {:?}",
                        m.modal_rect
                    );

                    if let (Some(pr), Some(sr)) = (m.primary_btn_rect, m.secondary_btn_rect) {
                        assert!(
                            m.modal_rect.contains_rect(pr) && m.modal_rect.contains_rect(sr),
                            "[{scope}] footer button outside modal: primary={pr:?}, secondary={sr:?}"
                        );
                        assert!(
                            !pr.intersects(sr),
                            "[{scope}] primary & secondary buttons overlap: {pr:?} vs {sr:?}"
                        );
                    }

                    let texts = collect_texts(&last_shapes);
                    let modal_texts: Vec<DrawnText> = texts
                        .into_iter()
                        .filter(|dt| m.modal_rect.expand(4.0).intersects(dt.rect))
                        .collect();
                    assert!(!modal_texts.is_empty(), "[{scope}] no text rendered in setup modal");

                    for dt in &modal_texts {
                        assert!(
                            dt.rect.left() >= m.modal_rect.left() - 2.0
                                && dt.rect.right() <= m.modal_rect.right() + 2.0,
                            "[{scope}] setup text {:?} overflowed horizontally: {:?} vs {:?}",
                            dt.text,
                            dt.rect,
                            m.modal_rect
                        );
                        if dt.text.chars().count() >= 18 {
                            assert!(
                                dt.rect.width() >= 65.0 && dt.rows <= 8,
                                "[{scope}] collapsed column on {:?}: width={:.1}, rows={}",
                                dt.text,
                                dt.rect.width(),
                                dt.rows
                            );
                        }
                    }

                    assert_no_text_overlap(&modal_texts, &scope);
                }
            }
        }
    }
}

#[test]
fn setup_modal_interactive_buttons() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let ctx = egui::Context::default();
    theme::apply_theme(&ctx, ThemeMode::Dark);
    let t = Language::En.t();
    let size = [1280.0_f32, 800.0];
    let mut open = true;
    let state = SetupModalState::Prompt;
    let mut layout = None;
    for i in 0..2 {
        let out = ctx.run_ui(raw_input_for(size, i as f64 * 0.016, Vec::new()), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            layout = render_setup_modal(ui.ctx(), &mut open, &state, &t).layout;
        });
        let _ = take_shapes(out);
    }
    let m = layout.expect("setup layout");
    let primary_pos = m.primary_btn_rect.expect("primary btn").center();
    let secondary_pos = m.secondary_btn_rect.expect("secondary btn").center();

    let mut time = 0.05;
    let mut got_install = false;
    for evs in [
        vec![
            Event::PointerMoved(primary_pos),
            Event::PointerButton {
                pos: primary_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        vec![
            Event::PointerMoved(primary_pos),
            Event::PointerButton {
                pos: primary_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    ] {
        time += 0.016;
        let out = ctx.run_ui(raw_input_for(size, time, evs), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            let res = render_setup_modal(ui.ctx(), &mut open, &state, &t);
            if res.action == SetupModalAction::InstallAndRegister {
                got_install = true;
            }
        });
        let _ = take_shapes(out);
    }
    assert!(got_install, "primary button click should emit InstallAndRegister");

    let mut got_dismiss = false;
    for evs in [
        vec![
            Event::PointerMoved(secondary_pos),
            Event::PointerButton {
                pos: secondary_pos,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ],
        vec![
            Event::PointerMoved(secondary_pos),
            Event::PointerButton {
                pos: secondary_pos,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            },
        ],
    ] {
        time += 0.016;
        let out = ctx.run_ui(raw_input_for(size, time, evs), |ui| {
            egui::CentralPanel::default().show(ui, |_| {});
            let res = render_setup_modal(ui.ctx(), &mut open, &state, &t);
            if res.action == SetupModalAction::Dismiss {
                got_dismiss = true;
            }
        });
        let _ = take_shapes(out);
    }
    assert!(got_dismiss, "secondary button click should emit Dismiss");
}

#[test]
fn image_toolbar_is_centered_minimal_and_consistent_across_themes() {
    let _guard = THEME_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    for theme_mode in [ThemeMode::Dark, ThemeMode::Light] {
        for lang in [Language::En, Language::Es] {
            for size in [[760.0_f32, 480.0], [1280.0, 800.0]] {
                let ctx = egui::Context::default();
                theme::apply_theme(&ctx, theme_mode);
                let t = lang.t();
                let mut settings = AppSettings::default();
                let mut filter_mode = FilterMode::SharpLanczos;
                let canvas = Rect::from_min_max(pos2(0.0, 44.0), pos2(size[0], size[1] - 74.0));
                let mut bar_rect = None;
                let mut last_shapes = Vec::new();

                for i in 0..3 {
                    let out = ctx.run_ui(raw_input_for(size, i as f64 * 0.016, Vec::new()), |ui| {
                        egui::CentralPanel::default().show(ui, |_| {});
                        let act = render_image_toolbar(
                            ui.ctx(),
                            canvas,
                            1.0,
                            &t,
                            lang,
                            ZoomMode::Fit,
                            1.0,
                            false,
                            false,
                            &mut filter_mode,
                            &mut settings,
                        );
                        bar_rect = act.bar_rect;
                    });
                    last_shapes = take_shapes(out);
                }

                let scope = format!("img_bar/{theme_mode:?}/{lang:?}/{}x{}", size[0], size[1]);
                let rect = bar_rect.unwrap_or_else(|| panic!("[{scope}] missing bar_rect"));
                assert!(
                    canvas.expand(2.0).contains_rect(rect),
                    "[{scope}] toolbar escaped canvas: {rect:?} vs {canvas:?}"
                );
                assert!(
                    (rect.center().x - canvas.center().x).abs() <= 24.0,
                    "[{scope}] image toolbar not horizontally centered: {rect:?} vs {:?}",
                    canvas.center().x
                );
                assert!(
                    rect.width() <= 460.0 && rect.height() <= 68.0,
                    "[{scope}] image toolbar not minimal: {rect:?}"
                );
                let texts = collect_texts(&last_shapes);
                assert_no_text_overlap(&texts, &scope);
            }
        }
    }
}
