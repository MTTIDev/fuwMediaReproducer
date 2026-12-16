//! Bottom-center stacked pill toast notifications with slide & fade transitions.

use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align2, CornerRadius, Id, Order, RichText, Stroke};

use crate::theme::{self, Icon};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Info,
    Success,
    Warning,
    Error,
}

struct ToastEntry {
    id: u64,
    msg: String,
    kind: ToastKind,
    created: Instant,
    ttl: Duration,
}

pub struct ToastManager {
    items: Vec<ToastEntry>,
    next_id: u64,
}

impl Default for ToastManager {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }
}

impl ToastManager {
    pub fn push(&mut self, msg: impl Into<String>, kind: ToastKind) {
        let id = self.next_id;
        self.next_id += 1;
        self.items.push(ToastEntry {
            id,
            msg: msg.into(),
            kind,
            created: Instant::now(),
            ttl: Duration::from_secs(3),
        });
        while self.items.len() > 3 {
            self.items.remove(0);
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, bottom_offset: f32) {
        self.items.retain(|t| t.created.elapsed() < t.ttl);
        if self.items.is_empty() {
            return;
        }
        let fade = 0.16_f32;
        for (idx, entry) in self.items.iter().enumerate() {
            let age = entry.created.elapsed().as_secs_f32();
            let rem = (entry.ttl.as_secs_f32() - age).max(0.0);
            let alpha = (age / fade).min(rem / fade).clamp(0.0, 1.0);
            let slide_y = (1.0 - (age / fade).clamp(0.0, 1.0)) * 8.0;
            let stack_y = bottom_offset + idx as f32 * 42.0 - slide_y;

            let (icon, color) = match entry.kind {
                ToastKind::Info => (Icon::Info, theme::ACCENT),
                ToastKind::Success => (Icon::Check, theme::SUCCESS),
                ToastKind::Warning => (Icon::Enhance, theme::WARNING),
                ToastKind::Error => (Icon::Close, theme::DANGER),
            };

            egui::Area::new(Id::unique(("toast", entry.id)))
                .order(Order::Tooltip)
                .interactable(false)
                .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -stack_y))
                .show(ctx, |ui| {
                    ui.multiply_opacity(alpha);
                    egui::Frame::new()
                        .fill(theme::SURFACE_2)
                        .stroke(Stroke::new(1.0, theme::HAIRLINE_STRONG))
                        .corner_radius(CornerRadius::same(18))
                        .shadow(theme::shadow_e2())
                        .inner_margin(egui::Margin::symmetric(14, 7))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (irec, _) = ui.allocate_exact_size(
                                    vec2(16.0, 16.0),
                                    egui::Sense::hover(),
                                );
                                theme::paint_icon(ui.painter(), irec, icon, color);
                                ui.label(
                                    RichText::new(&entry.msg)
                                        .font(theme::font_medium(12.5))
                                        .color(theme::TEXT_HI),
                                );
                            });
                        });
                });
        }
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}
