//! Visual theme: dark, high-contrast, capture-utility style.

use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

pub const ACCENT: Color32 = Color32::from_rgb(0x3d, 0x8b, 0xff);
pub const RECORD: Color32 = Color32::from_rgb(0xe5, 0x48, 0x4d);
pub const OK: Color32 = Color32::from_rgb(0x46, 0xc8, 0x7a);
pub const WARN: Color32 = Color32::from_rgb(0xf5, 0xa5, 0x24);
pub const BG0: Color32 = Color32::from_rgb(0x0b, 0x0c, 0x0f);
pub const BG1: Color32 = Color32::from_rgb(0x15, 0x17, 0x1c);
pub const BG2: Color32 = Color32::from_rgb(0x1e, 0x21, 0x28);
pub const BG3: Color32 = Color32::from_rgb(0x2a, 0x2e, 0x37);
pub const TEXT_DIM: Color32 = Color32::from_rgb(0x8b, 0x93, 0xa1);
pub const TEXT: Color32 = Color32::from_rgb(0xe6, 0xe9, 0xef);

pub fn apply(ctx: &egui::Context) {
    let mut v = Visuals::dark();
    v.panel_fill = BG1;
    v.window_fill = BG1;
    v.extreme_bg_color = BG0;
    v.faint_bg_color = BG2;
    v.override_text_color = Some(TEXT);
    v.selection.bg_fill = ACCENT.linear_multiply(0.55);
    v.selection.stroke = Stroke::new(1.0, ACCENT);
    v.hyperlink_color = ACCENT;
    v.window_corner_radius = CornerRadius::same(10);
    v.menu_corner_radius = CornerRadius::same(8);
    let r = CornerRadius::same(6);
    for w in [&mut v.widgets.noninteractive, &mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
        w.corner_radius = r;
    }
    v.widgets.noninteractive.bg_fill = BG1;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BG3);
    v.widgets.inactive.bg_fill = BG3;
    v.widgets.inactive.weak_bg_fill = BG3;
    v.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT);
    v.widgets.hovered.bg_fill = Color32::from_rgb(0x36, 0x3b, 0x46);
    v.widgets.hovered.weak_bg_fill = Color32::from_rgb(0x36, 0x3b, 0x46);
    v.widgets.active.bg_fill = ACCENT.linear_multiply(0.7);
    v.widgets.active.weak_bg_fill = ACCENT.linear_multiply(0.7);
    ctx.set_visuals(v);
    ctx.global_style_mut(|s| {
        s.spacing.item_spacing = egui::vec2(8.0, 8.0);
        s.spacing.button_padding = egui::vec2(10.0, 5.0);
        s.spacing.slider_width = 170.0;
        s.spacing.interact_size.y = 26.0;
    });
}
