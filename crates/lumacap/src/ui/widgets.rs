//! Small custom widgets.

use eframe::egui::{self, Color32, Response, RichText, Sense, Stroke, Ui, Vec2};

use super::theme::*;

/// iOS-style toggle switch.
pub fn toggle(ui: &mut Ui, on: &mut bool) -> Response {
    let size = egui::vec2(36.0, 20.0);
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    let t = ui.ctx().animate_bool_responsive(resp.id, *on);
    let bg = if *on { ACCENT } else { BG3 };
    let p = ui.painter();
    p.rect_filled(rect, rect.height() / 2.0, bg);
    let x = egui::lerp(rect.left() + 10.0..=rect.right() - 10.0, t);
    p.circle_filled(egui::pos2(x, rect.center().y), 7.5, Color32::WHITE);
    resp
}

/// Label + toggle row; returns true when changed.
pub fn toggle_row(ui: &mut Ui, label: &str, hint: &str, on: &mut bool) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        let l = ui.label(label);
        if !hint.is_empty() {
            l.on_hover_text(hint);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            changed = toggle(ui, on).changed();
        });
    });
    changed
}

pub fn section(ui: &mut Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title.to_uppercase()).size(11.0).color(TEXT_DIM).strong());
    ui.add_space(2.0);
}

pub fn card<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::new()
        .fill(BG2)
        .corner_radius(8)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn kv(ui: &mut Ui, k: &str, v: impl Into<String>) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(k).color(TEXT_DIM));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(v.into());
        });
    });
}

pub fn hint(ui: &mut Ui, text: &str) {
    ui.label(RichText::new(text).size(11.5).color(TEXT_DIM));
}

/// Horizontal stereo level meter (dBFS).
pub fn vu_meter(ui: &mut Ui, peak_db: [f32; 2], width: f32) {
    let h = 5.0;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, h * 2.0 + 2.0), Sense::hover());
    let p = ui.painter();
    for (ch, &db) in peak_db.iter().enumerate() {
        let r = egui::Rect::from_min_size(rect.min + egui::vec2(0.0, ch as f32 * (h + 2.0)), egui::vec2(width, h));
        p.rect_filled(r, 2.0, BG3);
        let level = ((db.max(-60.0) + 60.0) / 60.0).clamp(0.0, 1.0);
        let col = if db > -3.0 {
            RECORD
        } else if db > -12.0 {
            WARN
        } else {
            OK
        };
        let mut f = r;
        f.set_width(width * level);
        p.rect_filled(f, 2.0, col);
    }
}

/// The big round record button.
pub fn record_button(ui: &mut Ui, recording: bool) -> Response {
    let size = Vec2::splat(40.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let p = ui.painter();
    let hover = resp.hovered();
    p.circle(rect.center(), 19.0, if hover { BG3 } else { BG2 }, Stroke::new(2.0, if recording { RECORD } else { TEXT_DIM }));
    if recording {
        p.rect_filled(egui::Rect::from_center_size(rect.center(), Vec2::splat(14.0)), 3.0, RECORD);
    } else {
        p.circle_filled(rect.center(), 12.0, RECORD);
    }
    resp.on_hover_text(if recording { "Stop recording (Ctrl+R)" } else { "Start recording (Ctrl+R)" })
}

pub fn pill(ui: &mut Ui, text: &str, color: Color32) {
    egui::Frame::new()
        .fill(color.linear_multiply(0.18))
        .stroke(Stroke::new(1.0, color.linear_multiply(0.6)))
        .corner_radius(10)
        .inner_margin(egui::Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                super::icons::icon(ui, super::icons::Icon::Dot, 10.0, color);
                ui.label(RichText::new(text).size(12.0).color(color));
            });
        });
}
