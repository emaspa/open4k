//! Vector icons painted with egui shapes (no icon font dependency).

use eframe::egui::{self, Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, pos2, vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Logo,
    Menu,
    Fullscreen,
    Info,
    Camera,
    Folder,
    Speaker,
    Muted,
    Dot,
    Close,
    Save,
}

fn line(p: &Painter, a: Pos2, b: Pos2, s: Stroke) {
    p.line_segment([a, b], s);
}

pub fn paint(p: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) / 2.0;
    let s = Stroke::new(1.6, color);
    match icon {
        Icon::Logo => {
            p.circle_stroke(c, r * 0.9, Stroke::new(2.0, color));
            p.circle_filled(c, r * 0.45, color);
        }
        Icon::Save => {
            // Arrow down into a tray.
            line(p, c + vec2(0.0, -r * 0.8), c + vec2(0.0, r * 0.25), s);
            line(p, c + vec2(-r * 0.4, -r * 0.15), c + vec2(0.0, r * 0.25), s);
            line(p, c + vec2(r * 0.4, -r * 0.15), c + vec2(0.0, r * 0.25), s);
            let tray = [
                c + vec2(-r * 0.8, r * 0.2),
                c + vec2(-r * 0.8, r * 0.8),
                c + vec2(r * 0.8, r * 0.8),
                c + vec2(r * 0.8, r * 0.2),
            ];
            p.add(egui::Shape::line(tray.to_vec(), s));
        }
        Icon::Close => {
            let d = r * 0.5;
            line(p, c + vec2(-d, -d), c + vec2(d, d), s);
            line(p, c + vec2(-d, d), c + vec2(d, -d), s);
        }
        Icon::Dot => {
            p.circle_filled(c, r * 0.45, color);
        }
        Icon::Menu => {
            for dy in [-0.5, 0.0, 0.5] {
                line(p, c + vec2(-r * 0.75, dy * r), c + vec2(r * 0.75, dy * r), s);
            }
        }
        Icon::Fullscreen => {
            let k = r * 0.75;
            let l = r * 0.35;
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let corner = c + vec2(sx * k, sy * k);
                line(p, corner, corner - vec2(sx * l, 0.0), s);
                line(p, corner, corner - vec2(0.0, sy * l), s);
            }
        }
        Icon::Info => {
            p.circle_stroke(c, r * 0.8, s);
            line(p, c + vec2(0.0, -r * 0.05), c + vec2(0.0, r * 0.45), Stroke::new(1.8, color));
            p.circle_filled(c + vec2(0.0, -r * 0.38), 1.3, color);
        }
        Icon::Camera => {
            let body = Rect::from_center_size(c + vec2(0.0, r * 0.1), vec2(r * 1.7, r * 1.15));
            p.rect_stroke(body, 2.5, s, egui::StrokeKind::Middle);
            p.circle_stroke(body.center(), r * 0.32, s);
            let bump = Rect::from_min_size(pos2(body.left() + r * 0.35, body.top() - r * 0.28), vec2(r * 0.55, r * 0.28));
            p.rect_filled(bump, 1.0, color);
        }
        Icon::Folder => {
            let body = Rect::from_center_size(c + vec2(0.0, r * 0.1), vec2(r * 1.7, r * 1.2));
            p.rect_stroke(body, 2.0, s, egui::StrokeKind::Middle);
            let tab = Rect::from_min_size(pos2(body.left(), body.top() - r * 0.25), vec2(r * 0.7, r * 0.3));
            p.rect_filled(tab, 1.0, color);
        }
        Icon::Speaker | Icon::Muted => {
            let pts = vec![
                c + vec2(-r * 0.8, -r * 0.3),
                c + vec2(-r * 0.35, -r * 0.3),
                c + vec2(r * 0.15, -r * 0.75),
                c + vec2(r * 0.15, r * 0.75),
                c + vec2(-r * 0.35, r * 0.3),
                c + vec2(-r * 0.8, r * 0.3),
            ];
            p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
            if icon == Icon::Speaker {
                for k in [0.45f32, 0.75] {
                    let n = 10;
                    let arc: Vec<Pos2> = (0..=n)
                        .map(|i| {
                            let a = -0.8 + 1.6 * i as f32 / n as f32;
                            c + vec2(r * 0.2 + r * k * a.cos(), r * k * a.sin())
                        })
                        .collect();
                    p.add(egui::Shape::line(arc, s));
                }
            } else {
                let o = c + vec2(r * 0.62, 0.0);
                let d = r * 0.28;
                line(p, o + vec2(-d, -d), o + vec2(d, d), s);
                line(p, o + vec2(-d, d), o + vec2(d, -d), s);
            }
        }
    }
}

pub fn icon_button(ui: &mut Ui, icon: Icon, tip: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
    let col = if resp.hovered() { super::theme::TEXT } else { super::theme::TEXT_DIM };
    if resp.hovered() {
        ui.painter().rect_filled(rect, 6.0, super::theme::BG2);
    }
    paint(ui.painter(), rect.shrink(7.0), icon, col);
    resp.on_hover_text(tip)
}

/// A compact icon button for list rows; `danger` turns it red on hover.
pub fn row_icon_button(ui: &mut Ui, icon: Icon, tip: &str, danger: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
    let col = match (resp.hovered(), danger) {
        (true, true) => super::theme::RECORD,
        (true, false) => super::theme::TEXT,
        _ => super::theme::TEXT_DIM,
    };
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, super::theme::BG3);
    }
    paint(ui.painter(), rect.shrink(5.0), icon, col);
    resp.on_hover_text(tip)
}

pub fn icon(ui: &mut Ui, icon: Icon, size: f32, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint(ui.painter(), rect, icon, color);
}
