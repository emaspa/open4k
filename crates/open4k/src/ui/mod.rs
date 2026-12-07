//! Window layout: top bar, preview, inspector, transport bar.

pub mod icons;
pub mod inspector;
pub mod theme;
pub mod widgets;

use eframe::egui::{self, Align, Color32, Layout, RichText, Sense};

use crate::app::{App, ProfileConfirm, SourceChoice, Tab, ToastKind};
use crate::config::FrameGen;
use crate::media::devices::CardKind;
use theme::*;
use widgets::*;
use icons::Icon;

/// Shown when a 4K X sends no video; see `App::with_edid_hint`.
pub(crate) const EDID_HINT_4KX: &str = "Nothing on the 4K X's HDMI OUT? Set EDID source to Internal on the Device tab.";

impl App {
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        self.shortcuts(ui.ctx());
        if !self.fullscreen {
            self.top_bar(ui);
            self.bottom_bar(ui);
            if self.cfg.inspector_open {
                egui::Panel::right("inspector")
                    .resizable(true)
                    .default_size(340.0)
                    .frame(egui::Frame::new().fill(BG1).inner_margin(egui::Margin::symmetric(14, 10)))
                    .show(ui, |ui| self.inspector(ui));
            }
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(Color32::BLACK))
            .show(ui, |ui| self.preview(ui));
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        let (f11, esc, rec, shot, stats, insp) = ctx.input(|i| {
            (
                i.key_pressed(egui::Key::F11),
                i.key_pressed(egui::Key::Escape),
                i.modifiers.command && i.key_pressed(egui::Key::R),
                i.modifiers.command && i.key_pressed(egui::Key::S),
                i.modifiers.command && i.key_pressed(egui::Key::I),
                i.modifiers.command && i.key_pressed(egui::Key::B),
            )
        });
        if f11 || (esc && self.fullscreen) {
            self.set_fullscreen(ctx, !self.fullscreen);
        }
        if rec {
            self.toggle_recording();
        }
        if shot {
            self.take_screenshot();
        }
        if stats {
            self.cfg.show_stats = !self.cfg.show_stats;
        }
        if insp {
            self.cfg.inspector_open = !self.cfg.inspector_open;
        }
    }

    pub fn set_fullscreen(&mut self, ctx: &egui::Context, on: bool) {
        self.fullscreen = on;
        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(on));
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::top("topbar")
            .exact_size(48.0)
            .frame(egui::Frame::new().fill(BG0).inner_margin(egui::Margin::symmetric(14, 8)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    icons::icon(ui, Icon::Logo, 18.0, ACCENT);
                    ui.label(RichText::new("Open4K").size(16.0).strong());
                    ui.add_space(12.0);
                    self.source_picker(ui);
                    self.mode_picker(ui);
                    self.profile_picker(ui);
                    ui.add_space(6.0);
                    self.signal_badge(ui);

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let insp = if self.cfg.inspector_open { "Hide panel" } else { "Show panel" };
                        if icons::icon_button(ui, Icon::Menu, &format!("{insp} (Ctrl+B)")).clicked() {
                            self.cfg.inspector_open = !self.cfg.inspector_open;
                        }
                        if icons::icon_button(ui, Icon::Fullscreen, "Fullscreen (F11, double-click preview)").clicked() {
                            let ctx = ui.ctx().clone();
                            self.set_fullscreen(&ctx, true);
                        }
                        if icons::icon_button(ui, Icon::Info, "Statistics overlay (Ctrl+I)").clicked() {
                            self.cfg.show_stats = !self.cfg.show_stats;
                        }
                        if let Some(b) = &self.busy {
                            ui.add(egui::Spinner::new().size(14.0));
                            ui.label(RichText::new(b).color(TEXT_DIM).size(12.0));
                        }
                    });
                });
            });
    }

    fn source_picker(&mut self, ui: &mut egui::Ui) {
        let label = match &self.choice {
            SourceChoice::None => "Select source".to_string(),
            SourceChoice::Device { path } => self
                .devices
                .iter()
                .find(|d| &d.path == path)
                .map(|d| if d.kind == CardKind::Generic { d.name.clone() } else { d.kind.label().to_string() })
                .unwrap_or_else(|| path.clone()),
            SourceChoice::TestPattern => "Test pattern".into(),
            SourceChoice::File(p) => p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(),
        };
        let mut pick = None;
        egui::ComboBox::from_id_salt("source")
            .width(210.0)
            .selected_text(RichText::new(label).strong())
            .show_ui(ui, |ui| {
                if self.devices.is_empty() {
                    ui.label(RichText::new("No capture devices found").color(TEXT_DIM));
                }
                for d in &self.devices {
                    let sel = matches!(&self.choice, SourceChoice::Device { path } if path == &d.path);
                    let text = format!("{}  ·  {}", d.name, d.path);
                    if ui.selectable_label(sel, text).clicked() {
                        pick = Some(SourceChoice::Device { path: d.path.clone() });
                    }
                }
                ui.separator();
                if ui.selectable_label(self.choice == SourceChoice::TestPattern, "Test pattern (moving ball)").clicked() {
                    pick = Some(SourceChoice::TestPattern);
                }
                if ui.selectable_label(false, "Open video file…").clicked()
                    && let Some(p) = rfd::FileDialog::new()
                        .add_filter("Video", &["mp4", "mkv", "mov", "webm", "avi", "ts", "m2ts"])
                        .pick_file()
                    {
                        pick = Some(SourceChoice::File(p));
                    }
                if ui.selectable_label(false, "Rescan devices").clicked() {
                    self.scan_devices();
                }
            });
        if let Some(c) = pick {
            self.select_source(c);
        }
    }

    fn mode_picker(&mut self, ui: &mut egui::Ui) {
        let Some(dev) = self.current_device().cloned() else { return };
        let mut pick = None;
        let current = self.mode.as_ref().map(|m| m.label()).unwrap_or_else(|| "Auto".into());
        egui::ComboBox::from_id_salt("mode").width(260.0).selected_text(current).show_ui(ui, |ui| {
            for m in &dev.modes {
                if ui.selectable_label(self.mode.as_ref() == Some(m), m.label()).clicked() {
                    pick = Some(m.clone());
                }
            }
        });
        if let Some(m) = pick {
            self.select_mode(m);
        }
    }

    /// "Profiles (name)" button with a menu laid out like OpenXLR's: a name
    /// box with Save on top, then one row per profile with load, save over
    /// and delete. Overwrite and delete ask for a confirm click in the row.
    fn profile_picker(&mut self, ui: &mut egui::Ui) {
        let modified = self.cfg.profile_modified();
        let (label, tip) = match &self.cfg.active_profile {
            Some(n) if modified => (format!("Profiles ({n}*)"), format!("Settings changed since “{n}” was loaded or saved")),
            Some(n) => (format!("Profiles ({n})"), format!("Active profile: {n}")),
            None => ("Profiles".into(), "Save and recall the Picture, Enhance and Record settings".into()),
        };
        let btn = ui.add(egui::Button::new(label).min_size(egui::vec2(0.0, 26.0))).on_hover_text(tip);

        let (mut load, mut save, mut delete) = (None, None, None);
        let shown = egui::Popup::menu(&btn)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .width(300.0)
            .show(|ui| {
                ui.horizontal(|ui| {
                    let edit = ui.add(
                        egui::TextEdit::singleline(&mut self.profile_name)
                            .hint_text("Profile name")
                            .vertical_align(Align::Center)
                            .min_size(egui::vec2(0.0, 26.0))
                            .desired_width(ui.available_width() - 60.0),
                    );
                    let name = self.profile_name.trim().to_string();
                    let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    let clicked = ui
                        .add_enabled(!name.is_empty(), egui::Button::new("Save").min_size(egui::vec2(52.0, 26.0)))
                        .on_hover_text("Save the current settings as a new profile")
                        .clicked();
                    if (clicked || enter) && !name.is_empty() {
                        let existing = self.cfg.profiles.keys().find(|k| k.eq_ignore_ascii_case(&name)).cloned();
                        match existing {
                            Some(n) => self.profile_confirm = Some(ProfileConfirm::Overwrite(n)),
                            None => save = Some(name),
                        }
                    }
                });
                ui.add_space(4.0);
                if self.cfg.profiles.is_empty() {
                    ui.label(RichText::new("No profiles saved yet").color(TEXT_DIM).size(12.0));
                }
                let names: Vec<String> = self.cfg.profiles.keys().cloned().collect();
                for name in names {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let confirm = match &self.profile_confirm {
                            Some(ProfileConfirm::Overwrite(n)) if *n == name => Some(("Overwrite", WARN)),
                            Some(ProfileConfirm::Delete(n)) if *n == name => Some(("Delete", RECORD)),
                            _ => None,
                        };
                        if let Some((verb, color)) = confirm {
                            ui.add(egui::Label::new(RichText::new(format!("{verb} “{name}”?")).color(color).size(12.0)).truncate());
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(egui::Button::new("Cancel").fill(BG3)).clicked() {
                                    self.profile_confirm = None;
                                }
                                if ui.add(egui::Button::new(RichText::new(verb).color(Color32::WHITE)).fill(color)).clicked() {
                                    if verb == "Delete" {
                                        delete = Some(name.clone());
                                    } else {
                                        save = Some(name.clone());
                                    }
                                }
                            });
                            return;
                        }
                        let active = self.cfg.active_profile.as_ref() == Some(&name);
                        let text = if active { RichText::new(&name).color(ACCENT).strong() } else { RichText::new(&name) };
                        let w = ui.available_width() - 2.0 * 22.0 - 2.0 * 4.0;
                        let row = egui::Button::new((text, egui::Atom::grow())).truncate().frame_when_inactive(active).min_size(egui::vec2(w, 22.0));
                        if ui
                            .add(if active { row.fill(BG3) } else { row })
                            .on_hover_text(format!("Load “{name}”"))
                            .clicked()
                        {
                            load = Some(name.clone());
                            ui.close();
                        }
                        if icons::row_icon_button(ui, Icon::Save, "Save the current settings over this profile", false).clicked() {
                            self.profile_confirm = Some(ProfileConfirm::Overwrite(name.clone()));
                        }
                        if icons::row_icon_button(ui, Icon::Close, "Delete this profile", true).clicked() {
                            self.profile_confirm = Some(ProfileConfirm::Delete(name.clone()));
                        }
                    });
                }
            });
        if shown.is_none() {
            self.profile_confirm = None;
        }
        if let Some(n) = load {
            self.profile_confirm = None;
            self.load_profile(&n);
        }
        if let Some(n) = save {
            self.profile_confirm = None;
            self.profile_name.clear();
            self.cfg.save_profile(&n);
            self.toast(ToastKind::Success, format!("Saved profile “{n}”"));
        }
        if let Some(n) = delete {
            self.profile_confirm = None;
            self.cfg.delete_profile(&n);
            self.toast(ToastKind::Info, format!("Deleted profile “{n}”"));
        }
    }

    fn signal_badge(&mut self, ui: &mut egui::Ui) {
        match &self.session {
            None => pill(ui, "Idle", TEXT_DIM),
            Some(s) if s.frame_count() == 0 || s.seconds_since_frame() > 1.5 => pill(ui, "No signal", WARN),
            Some(_) => {
                let (w, h) = self.processor.stats.source_size;
                let fps = self.input_rate.rate();
                pill(ui, &format!("{w}×{h} · {fps:.0} fps"), OK);
            }
        }
        if let Some(Ok(sig)) = &self.signal {
            ui.label(RichText::new(format!("HDMI {sig}")).size(12.0).color(TEXT_DIM));
        }
    }

    fn bottom_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("transport")
            .exact_size(60.0)
            .frame(egui::Frame::new().fill(BG0).inner_margin(egui::Margin::symmetric(14, 8)))
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    let recording = self.recorder.is_some();
                    if record_button(ui, recording).clicked() {
                        self.toggle_recording();
                    }
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.add_space(4.0);
                        if let Some(r) = &self.recorder {
                            let s = r.elapsed().as_secs();
                            ui.label(
                                RichText::new(format!("{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60))
                                    .monospace()
                                    .size(16.0)
                                    .color(RECORD),
                            );
                            let dropped = r.status.dropped.load(std::sync::atomic::Ordering::Relaxed);
                            let mut info = format!("{} · {}", crate::media::recorder::human_size(r.file_size()), r.encoder);
                            if dropped > 0 {
                                info.push_str(&format!(" · {dropped} dropped"));
                            }
                            ui.label(RichText::new(info).size(11.0).color(TEXT_DIM));
                        } else {
                            ui.label(RichText::new("00:00:00").monospace().size(16.0).color(TEXT_DIM));
                            let enc = self.encoder().map(|e| e.label).unwrap_or("no encoder");
                            let src = match self.cfg.record.source {
                                crate::config::RecordSource::Original => "original",
                                crate::config::RecordSource::Enhanced => "enhanced",
                            };
                            ui.label(RichText::new(format!("Ready · {enc} · {src}")).size(11.0).color(TEXT_DIM));
                        }
                    });
                    ui.add_space(12.0);
                    if icons::icon_button(ui, Icon::Camera, "Screenshot (Ctrl+S)").clicked() {
                        self.take_screenshot();
                    }
                    if icons::icon_button(ui, Icon::Folder, "Open recordings folder").clicked() {
                        let _ = std::fs::create_dir_all(&self.cfg.record.directory);
                        crate::media::recorder::open_folder(&self.cfg.record.directory);
                    }

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        // Volume
                        let mut vol = self.cfg.monitor_volume;
                        let changed = ui.add(egui::Slider::new(&mut vol, 0.0..=1.5).show_value(false)).changed();
                        let icon = if self.cfg.monitor_muted || vol == 0.0 { Icon::Muted } else { Icon::Speaker };
                        let mute = icons::icon_button(ui, icon, "Mute monitoring").clicked();
                        if changed || mute {
                            self.cfg.monitor_volume = vol;
                            if mute {
                                self.cfg.monitor_muted = !self.cfg.monitor_muted;
                            }
                            if let Some(a) = &self.audio {
                                a.set_volume(self.cfg.monitor_volume as f64, self.cfg.monitor_muted);
                            }
                        }
                        let levels = self.audio.as_ref().map(|a| a.levels.lock().peak_db).unwrap_or([-90.0; 2]);
                        ui.allocate_ui(egui::vec2(110.0, 40.0), |ui| {
                            ui.vertical(|ui| {
                                ui.add_space(14.0);
                                vu_meter(ui, levels, 110.0);
                            });
                        });
                        ui.add_space(10.0);
                        // Enhancement summary chips.
                        let fg = self.cfg.enhance.framegen;
                        if fg != FrameGen::Off {
                            pill(ui, &format!("{} {}", self.cfg.enhance.framegen_engine.short(), match fg {
                                FrameGen::Adaptive => "auto".into(),
                                f => format!("{}×", f.multiplier().unwrap_or(1)),
                            }), ACCENT);
                        }
                        pill(ui, short_upscaler(self.cfg.enhance.upscaler), ACCENT);
                    });
                });
            });
    }

    fn preview(&mut self, ui: &mut egui::Ui) {
        let rect = ui.max_rect();
        let resp = ui.interact(rect, ui.scope_id().with("preview"), Sense::click());
        if resp.double_clicked() {
            let ctx = ui.ctx().clone();
            self.set_fullscreen(&ctx, !self.fullscreen);
        }
        let ppp = ui.ctx().pixels_per_point();
        let px = ((rect.width() * ppp).round() as u32, (rect.height() * ppp).round() as u32);
        self.preview_px = px;

        let rendered = if self.session.is_some() { self.render_preview(px) } else { None };
        let painter = ui.painter_at(rect);
        match rendered {
            Some((tex, (w, h))) => {
                let fit = crate::gpu::Processor::fit_size((w, h), px);
                let size = egui::vec2(fit.0 as f32 / ppp, fit.1 as f32 / ppp);
                let img_rect = egui::Rect::from_center_size(rect.center(), size);
                painter.image(tex, img_rect, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), Color32::WHITE);
                if self.session.as_ref().is_some_and(|s| s.seconds_since_frame() > 1.5) {
                    let sub = self.with_edid_hint("The source stopped sending frames");
                    self.center_message(&painter, rect, "No signal", &sub);
                }
            }
            None => {
                let (title, sub) = match (&self.choice, &self.session) {
                    (SourceChoice::None, _) => ("No source selected", "Pick a capture card, test pattern or video file above".to_string()),
                    (_, None) if self.busy.is_some() => ("Please wait", self.busy.clone().unwrap_or_default()),
                    (_, None) if self.reconnecting_in().is_some() => (
                        "Reconnecting…",
                        format!("The capture stream was interrupted; retrying in {:.0} s", self.reconnecting_in().unwrap_or(0.0).ceil()),
                    ),
                    (_, None) => ("Source not running", "Select it again from the source menu to retry".to_string()),
                    (_, Some(_)) => ("Waiting for video…", self.with_edid_hint("Check that the HDMI source is on and connected")),
                };
                self.center_message(&painter, rect, title, &sub);
            }
        }
        if self.cfg.show_stats && !self.fullscreen {
            self.stats_overlay(ui, rect);
        }
        self.draw_toasts(ui, rect);
    }

    /// A 4K X with nothing on its HDMI OUT offers the source no EDID unless the
    /// EDID source is Internal, and the source then sends nothing. The card
    /// can't report its EDID source, so point at the setting whenever it goes quiet.
    fn with_edid_hint(&self, sub: &str) -> String {
        if self.current_kind() == CardKind::Elgato4KX {
            format!("{sub}\n{EDID_HINT_4KX}")
        } else {
            sub.to_string()
        }
    }

    fn center_message(&self, painter: &egui::Painter, rect: egui::Rect, title: &str, sub: &str) {
        let c = rect.center();
        icons::paint(painter, egui::Rect::from_center_size(c - egui::vec2(0.0, 40.0), egui::vec2(44.0, 44.0)), Icon::Logo, BG3);
        painter.text(c + egui::vec2(0.0, 10.0), egui::Align2::CENTER_CENTER, title, egui::FontId::proportional(20.0), TEXT);
        painter.text(c + egui::vec2(0.0, 36.0), egui::Align2::CENTER_CENTER, sub, egui::FontId::proportional(13.0), TEXT_DIM);
    }

    fn stats_overlay(&self, ui: &mut egui::Ui, rect: egui::Rect) {
        let Some(_) = &self.session else { return };
        let st = &self.processor.stats;
        let mut lines = vec![
            format!("Input   {}×{}  {:.1} fps", st.source_size.0, st.source_size.1, self.input_rate.rate()),
            format!("Output  {}×{}  {:.1} fps", st.output_size.0, st.output_size.1, self.output_rate.rate()),
            format!("Scaler  {}", self.cfg.enhance.upscaler.label()),
            format!("FrameGen {} · {}", self.cfg.enhance.framegen.label(), self.cfg.enhance.framegen_engine.short()),
        ];
        if !st.upscaler_note.is_empty() {
            lines.push(format!("  {}", st.upscaler_note));
        }
        if !st.framegen_note.is_empty() {
            lines.push(format!("  {}", st.framegen_note));
        }
        if self.cfg.enhance.framegen.enabled() {
            lines.push(format!("  generated {}  phase {:.2}", st.interpolated, st.last_phase));
        }
        if let Some(s) = &self.session {
            let dropped = s.stats.dropped.load(std::sync::atomic::Ordering::Relaxed);
            if let Some(fmt) = s.caps.lock().as_ref().and_then(|c| c.structure(0)?.get::<String>("format").ok()) {
                lines.push(format!("Format  {fmt}"));
            }
            lines.push(format!("Frames  {}  dropped {}", s.frame_count(), dropped));
            if let Some(d) = &s.decoder {
                lines.push(format!("Decoder {d}"));
            }
        }
        if let Some(a) = &self.audio {
            lines.push(format!("Audio   {}", a.name));
        }
        lines.push(format!("Upload  {:.2} ms", st.cpu_upload_ms));
        lines.push(format!("GPU     {}", self.gpu_name));
        let text = lines.join("\n");
        let pos = rect.min + egui::vec2(12.0, 12.0);
        let galley = ui.painter().layout_no_wrap(text, egui::FontId::monospace(12.0), TEXT);
        let bg = egui::Rect::from_min_size(pos, galley.size()).expand(8.0);
        ui.painter().rect_filled(bg, 6.0, Color32::from_black_alpha(170));
        ui.painter().galley(pos, galley, TEXT);
    }

    fn draw_toasts(&self, ui: &mut egui::Ui, rect: egui::Rect) {
        let mut y = rect.bottom() - 14.0;
        for t in self.toasts.iter().rev() {
            let color = match t.kind {
                ToastKind::Info => ACCENT,
                ToastKind::Success => OK,
                ToastKind::Warning => WARN,
                ToastKind::Error => RECORD,
            };
            let galley = ui.painter().layout(t.text.clone(), egui::FontId::proportional(13.0), TEXT, 420.0);
            let size = galley.size() + egui::vec2(28.0, 16.0);
            let r = egui::Rect::from_min_size(egui::pos2(rect.right() - size.x - 14.0, y - size.y), size);
            ui.painter().rect_filled(r, 8.0, BG2);
            ui.painter().rect_filled(egui::Rect::from_min_size(r.min, egui::vec2(4.0, r.height())), 2.0, color);
            ui.painter().galley(r.min + egui::vec2(16.0, 8.0), galley, TEXT);
            y = r.top() - 8.0;
        }
    }
}

fn short_upscaler(u: crate::config::Upscaler) -> &'static str {
    use crate::config::Upscaler::*;
    match u {
        Off => "No scaling",
        Nearest => "Nearest",
        Bilinear => "Bilinear",
        Bicubic => "Bicubic",
        Lanczos => "Lanczos",
        Fsr1 => "FSR 1",
        Dlss => "DLSS",
        Fsr3 => "FSR 3",
    }
}

pub fn tab_bar(ui: &mut egui::Ui, tab: &mut Tab) {
    ui.horizontal(|ui| {
        for (t, label) in [
            (Tab::Device, "Device"),
            (Tab::Picture, "Picture"),
            (Tab::Enhance, "Enhance"),
            (Tab::Audio, "Audio"),
            (Tab::Record, "Record"),
        ] {
            let selected = *tab == t;
            let text = RichText::new(label).size(13.0).color(if selected { TEXT } else { TEXT_DIM });
            let b = egui::Button::new(text).fill(if selected { BG3 } else { Color32::TRANSPARENT }).corner_radius(6);
            if ui.add(b).clicked() {
                *tab = t;
            }
        }
    });
}
