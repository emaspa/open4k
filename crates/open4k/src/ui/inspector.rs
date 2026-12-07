//! Right-hand settings panel.

use eframe::egui::{self, RichText};
use elgato4k_linux as ek;

use super::theme::*;
use super::widgets::*;
use crate::app::{App, SourceChoice, Tab, ToastKind};
use crate::config::{
    ColorSettings, Container, FrameGen, Matrix, MotionQuality, OutputSize, Override, RecordSource, Transfer, Upscaler, FrameGenEngine};
use crate::control::Setting;
use crate::media::devices::CardKind;

fn combo<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str)]) -> bool {
    let current = options.iter().find(|(v, _)| v == value).map(|(_, l)| *l).unwrap_or("Unknown");
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).width(ui.available_width().min(200.0)).selected_text(current).show_ui(ui, |ui| {
        for (v, l) in options {
            if ui.selectable_value(value, *v, *l).changed() {
                changed = true;
            }
        }
    });
    changed
}

/// A combo box whose unavailable entries are shown greyed out.
fn combo_avail<T: PartialEq + Copy>(ui: &mut egui::Ui, id: &str, value: &mut T, options: &[(T, &str, bool)]) -> bool {
    let current = options.iter().find(|(v, _, _)| v == value).map(|(_, l, _)| *l).unwrap_or("Unknown");
    let mut changed = false;
    egui::ComboBox::from_id_salt(id).width(ui.available_width().min(230.0)).selected_text(current).show_ui(ui, |ui| {
        for (v, l, ok) in options {
            ui.add_enabled_ui(*ok, |ui| {
                if ui.selectable_value(value, *v, *l).changed() {
                    changed = true;
                }
            });
        }
    });
    changed
}

fn row<R>(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| {
        ui.label(label);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add).inner
    })
    .inner
}

impl App {
    pub fn inspector(&mut self, ui: &mut egui::Ui) {
        let mut tab = self.tab;
        super::tab_bar(ui, &mut tab);
        self.tab = tab;
        ui.separator();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
            Tab::Device => self.device_tab(ui),
            Tab::Picture => self.picture_tab(ui),
            Tab::Enhance => self.enhance_tab(ui),
            Tab::Audio => self.audio_tab(ui),
            Tab::Record => self.record_tab(ui),
        });
    }

    fn device_tab(&mut self, ui: &mut egui::Ui) {
        let dev = self.current_device().cloned();
        section(ui, "Capture card");
        card(ui, |ui| match (&self.choice, &dev) {
            (SourceChoice::Device { .. }, Some(d)) => {
                ui.label(RichText::new(d.kind.label()).size(15.0).strong());
                kv(ui, "Device", &d.path);
                if let Some(u) = &d.usb {
                    kv(ui, "USB ID", format!("{:04x}:{:04x}", u.vid, u.pid));
                    if let Some(sp) = u.speed_mbps {
                        let label = match sp {
                            480 => "USB 2.0 (480 Mb/s)".to_string(),
                            5000 => "USB 3 · 5 Gb/s".to_string(),
                            10000 => "USB 3 · 10 Gb/s".to_string(),
                            20000 => "USB 3 · 20 Gb/s".to_string(),
                            x => format!("{x} Mb/s"),
                        };
                        kv(ui, "Link", label);
                        if sp == 480 {
                            hint(ui, "Note: running at USB 2.0 speed. Use a USB 3 port and cable for full resolution.");
                        }
                    }
                }
                if let Some(s) = &self.device_status
                    && !s.firmware_version.is_empty()
                {
                    kv(ui, "Firmware", &s.firmware_version);
                }
                match &self.signal {
                    Some(Ok(sig)) => kv(ui, "HDMI input", sig.to_string()),
                    Some(Err(_)) if d.kind == CardKind::Elgato4KX => {
                        hint(ui, "Live HDMI timing needs a uvcvideo with variable-length XU support (see docs/HDMI_SIGNAL.md).")
                    }
                    _ => {}
                }
            }
            (SourceChoice::TestPattern, _) => {
                ui.label("Built-in test pattern");
            }
            (SourceChoice::File(p), _) => {
                ui.label(format!("Video file: {}", p.display()));
            }
            _ => {
                ui.label(RichText::new("No capture card selected").color(TEXT_DIM));
            }
        });

        let Some(d) = dev else { return };
        if !d.kind.has_controls() {
            section(ui, "Controls");
            card(ui, |ui| {
                hint(
                    ui,
                    &format!(
                        "{} works as a standard UVC capture device. Vendor controls (HDR tone mapping, EDID, colour range) are currently supported on the 4K X and 4K S.",
                        d.kind.label()
                    ),
                );
            });
            self.troubleshooting(ui, d.kind);
            return;
        }

        section(ui, "Video input");
        let kind = d.kind;
        let status = self.device_status.clone();
        card(ui, |ui| {
            let mut hdr = status.as_ref().and_then(|s| s.hdr_tone_mapping.as_ref()).and_then(read_value).unwrap_or(ek::HdrToneMapping::On);
            if row(ui, "HDR-to-SDR tone mapping", |ui| {
                combo(ui, "hdr", &mut hdr, &[(ek::HdrToneMapping::On, "On (card)"), (ek::HdrToneMapping::Off, "Off (pass HDR)")])
            }) {
                self.apply_setting(Setting::Hdr(hdr));
                self.patch_status(|s| s.hdr_tone_mapping = Some(ek::ReadValue::Known(hdr)));
            }
            hint(ui, "Off passes the HDR10 signal through; Open4K can then tone-map on the GPU (Picture tab).");

            let mut range = status.as_ref().and_then(|s| s.hdmi_color_range.as_ref()).and_then(read_value).unwrap_or(ek::EdidRangePolicy::Auto);
            if row(ui, "HDMI colour range", |ui| {
                combo(
                    ui,
                    "range",
                    &mut range,
                    &[(ek::EdidRangePolicy::Auto, "Auto"), (ek::EdidRangePolicy::Expand, "Full (0–255)"), (ek::EdidRangePolicy::Shrink, "Limited (16–235)")],
                )
            }) {
                self.apply_setting(Setting::Range(range));
                self.patch_status(|s| s.hdmi_color_range = Some(ek::ReadValue::Known(range)));
            }

            // The 4K X can't report its EDID source: show the one last chosen
            // in Open4K, or "Unknown" rather than a default that looks real.
            let read = status.as_ref().and_then(|s| s.edid_source.as_ref()).and_then(read_value);
            let mut edid = match kind {
                CardKind::Elgato4KX => read.or(self.cfg.edid_source_4kx()),
                _ => Some(read.unwrap_or(ek::EdidSource::Display)),
            };
            if row(ui, "EDID source", |ui| {
                combo(
                    ui,
                    "edid",
                    &mut edid,
                    &[(Some(ek::EdidSource::Display), "Display (passthrough)"), (Some(ek::EdidSource::Merged), "Merged"), (Some(ek::EdidSource::Internal), "Internal")],
                )
            }) && let Some(edid) = edid
            {
                self.apply_setting(Setting::EdidSource(edid));
                self.patch_status(|s| s.edid_source = Some(ek::ReadValue::Known(edid)));
                if kind == CardKind::Elgato4KX {
                    self.remember_edid_source(edid);
                }
            }
            if kind == CardKind::Elgato4KX {
                hint(
                    ui,
                    "With nothing on the card's HDMI OUT, choose Internal: Display and Merged then give the source no EDID, and it sends no picture. The 4K X can't report this setting, so the menu shows the last value chosen in Open4K.",
                );
            }

            if kind == CardKind::Elgato4KS {
                let mut audio = status.as_ref().and_then(|s| s.audio_input.as_ref()).and_then(read_value).unwrap_or(ek::AudioInput::Embedded);
                if row(ui, "Audio input", |ui| {
                    combo(ui, "ainput", &mut audio, &[(ek::AudioInput::Embedded, "HDMI"), (ek::AudioInput::Analog, "Analog (3.5 mm)")])
                }) {
                    self.apply_setting(Setting::AudioInput(audio));
                    self.patch_status(|s| s.audio_input = Some(ek::ReadValue::Known(audio)));
                }
                let mut scaler = status.as_ref().and_then(|s| s.video_scaler.as_ref()).and_then(read_value).unwrap_or(ek::VideoScaler::Off);
                if row(ui, "Hardware scaler", |ui| {
                    combo(ui, "scaler", &mut scaler, &[(ek::VideoScaler::On, "On"), (ek::VideoScaler::Off, "Off")])
                }) {
                    self.apply_setting(Setting::Scaler(scaler));
                    self.patch_status(|s| s.video_scaler = Some(ek::ReadValue::Known(scaler)));
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Read from card").on_hover_text("Reads the current settings (on the 4K X this briefly pauses the stream)").clicked() {
                    self.read_device_status();
                }
                if status.is_none() {
                    ui.label(RichText::new("showing defaults").size(11.0).color(TEXT_DIM));
                }
            });
        });

        if kind == CardKind::Elgato4KX {
            section(ui, "Custom EDID");
            card(ui, |ui| {
                hint(ui, "Upload a 128/256-byte EDID so the source offers the modes you want (e.g. 1440p120, VRR off). The card re-enumerates afterwards.");
                ui.horizontal(|ui| {
                    if ui.button("Upload EDID file…").clicked()
                        && let Some(p) = rfd::FileDialog::new().add_filter("EDID", &["bin", "edid", "raw"]).pick_file() {
                            self.stop_capture();
                            self.busy = Some("Uploading EDID".into());
                            self.controller.send(crate::control::Command::UploadEdid { slot: 0, path: p });
                        }
                    if ui.button("HDMI re-plug").on_hover_text("Toggle hot-plug detect so the source re-reads the EDID").clicked() {
                        self.apply_setting(Setting::Replug);
                    }
                });
            });

            section(ui, "USB bandwidth");
            card(ui, |ui| {
                hint(ui, "10 Gb/s mode is needed for 4K60 uncompressed. The card re-connects with a different product ID after switching.");
                ui.horizontal(|ui| {
                    if ui.button("Switch to 10 Gb/s").clicked() {
                        self.apply_setting(Setting::UsbSpeed(ek::UsbSpeed::TenGbps));
                    }
                    if ui.button("Switch to 5 Gb/s").clicked() {
                        self.apply_setting(Setting::UsbSpeed(ek::UsbSpeed::FiveGbps));
                    }
                });
            });
        }
        self.troubleshooting(ui, kind);
    }

    fn troubleshooting(&mut self, ui: &mut egui::Ui, kind: CardKind) {
        section(ui, "Troubleshooting");
        card(ui, |ui| {
            if kind == CardKind::Elgato4KX {
                toggle_row(
                    ui,
                    "Reset card before restarting a stream",
                    "For 4K X firmware that sends only empty frames after a stream is reopened (Linux uvcvideo does not send SET_INTERFACE after COMMIT). Resetting replays the driver probe. A stream always starts with a few seconds of empty frames; that alone doesn't need this.",
                    &mut self.cfg.reset_4kx_before_stream,
                );
                toggle_row(ui, "Auto-recover stalled stream", "Reset the card if no frames arrive for 4 seconds (at most twice in a row)", &mut self.cfg.stall_watchdog);
            }
            ui.horizontal(|ui| {
                if ui.button("Reset USB device").clicked() {
                    self.reset_and_restart(None);
                }
                if ui.button("Restart stream").clicked() {
                    self.restart_capture();
                }
            });
            if !self.udev_installed {
                ui.separator();
                if crate::usb::in_flatpak() {
                    hint(ui, "Device controls need access to the card's USB/HID nodes. A Flatpak cannot install the udev rule, so run this once in a terminal on the host, then replug the card:");
                    ui.add(egui::Label::new(egui::RichText::new(crate::usb::FLATPAK_UDEV_COMMAND).monospace().small()).wrap());
                    if ui.button("Copy command").clicked() {
                        ui.ctx().copy_text(crate::usb::FLATPAK_UDEV_COMMAND.to_string());
                        self.toast(ToastKind::Success, "Command copied");
                    }
                    if ui.button("Check again").clicked() {
                        self.udev_installed = crate::usb::udev_rules_installed();
                    }
                } else {
                    hint(ui, "Device controls need access to the card's USB/HID nodes. Install the udev rule once (asks for your password):");
                    if ui.button("Install udev rule").clicked() {
                        match crate::usb::install_udev_rules() {
                            Ok(()) => {
                                self.udev_installed = true;
                                self.toast(ToastKind::Success, "udev rule installed. Replug the card if controls still fail");
                            }
                            Err(e) => self.toast(ToastKind::Error, format!("Installing udev rule failed: {e}")),
                        }
                    }
                }
            }
        });
    }

    /// Record a value just written to the card, so the control keeps showing
    /// it. Without a prior read there is no status yet; start an empty one
    /// (unread fields keep showing defaults), or the combo snaps back.
    fn patch_status(&mut self, f: impl FnOnce(&mut ek::DeviceStatus)) {
        f(self.device_status.get_or_insert_with(Default::default));
    }

    fn picture_tab(&mut self, ui: &mut egui::Ui) {
        let c = &mut self.cfg.color;
        section(ui, "Adjustments");
        card(ui, |ui| {
            ui.add(egui::Slider::new(&mut c.brightness, -0.5..=0.5).text("Brightness"));
            ui.add(egui::Slider::new(&mut c.contrast, 0.5..=1.5).text("Contrast"));
            ui.add(egui::Slider::new(&mut c.saturation, 0.0..=2.0).text("Saturation"));
            ui.add(egui::Slider::new(&mut c.gamma, 0.5..=2.0).text("Gamma"));
            if ui.button("Reset adjustments").clicked() {
                let d = ColorSettings::default();
                c.brightness = d.brightness;
                c.contrast = d.contrast;
                c.saturation = d.saturation;
                c.gamma = d.gamma;
            }
        });
        section(ui, "Signal interpretation");
        card(ui, |ui| {
            row(ui, "Colour matrix", |ui| {
                combo(
                    ui,
                    "matrix",
                    &mut c.matrix,
                    &[
                        (Override::Auto, "Auto"),
                        (Override::Force(Matrix::Bt709), "BT.709 (HD)"),
                        (Override::Force(Matrix::Bt601), "BT.601 (SD)"),
                        (Override::Force(Matrix::Bt2020), "BT.2020 (UHD/HDR)"),
                    ],
                )
            });
            row(ui, "Range", |ui| {
                combo(ui, "yrange", &mut c.full_range, &[(Override::Auto, "Auto"), (Override::Force(false), "Limited"), (Override::Force(true), "Full")])
            });
            row(ui, "Transfer", |ui| {
                combo(
                    ui,
                    "transfer",
                    &mut c.transfer,
                    &[
                        (Override::Auto, "Auto"),
                        (Override::Force(Transfer::Sdr), "SDR"),
                        (Override::Force(Transfer::Pq), "HDR10 (PQ)"),
                        (Override::Force(Transfer::Hlg), "HLG"),
                    ],
                )
            });
            hint(ui, "Washed-out or crushed blacks usually mean a range mismatch. If the card passes HDR through, set Transfer to HDR10 (PQ) and matrix to BT.2020.");
        });
        section(ui, "HDR to SDR");
        card(ui, |ui| {
            toggle_row(ui, "Tone-map HDR input", "Map PQ/HLG input to SDR for display and recording", &mut c.tonemap);
            ui.add(egui::Slider::new(&mut c.hdr_peak_nits, 400.0..=4000.0).text("Source peak (nits)").logarithmic(true));
            ui.add(egui::Slider::new(&mut c.sdr_white_nits, 80.0..=400.0).text("SDR white (nits)"));
        });
    }

    fn enhance_tab(&mut self, ui: &mut egui::Ui) {
        let gpu = format!("{} · {}", self.gpu_name, self.gpu_backend);
        let ngx = crate::gpu::ngx::info();
        let fsr3_ok = crate::gpu::fsr3_available();
        let e = &mut self.cfg.enhance;
        let up_ok = |u: Upscaler| match u {
            Upscaler::Dlss => ngx.dlss,
            Upscaler::Fsr3 => fsr3_ok,
            _ => true,
        };
        section(ui, "Upscaling");
        card(ui, |ui| {
            row(ui, "Upscaler", |ui| {
                let opts: Vec<(Upscaler, &str, bool)> = Upscaler::ALL.iter().map(|u| (*u, u.label(), up_ok(*u))).collect();
                combo_avail(ui, "upscaler", &mut e.upscaler, &opts)
            });
            let scaling = e.upscaler != Upscaler::Off;
            row(ui, "Output", |ui| {
                let opts: Vec<(OutputSize, &str)> = OutputSize::ALL.iter().map(|u| (*u, u.label())).collect();
                ui.add_enabled_ui(scaling, |ui| combo(ui, "output", &mut e.output, &opts)).inner
            });
            ui.add_enabled(scaling, egui::Slider::new(&mut e.sharpness, 0.0..=1.0).text("Sharpening (RCAS)"));
            hint(
                ui,
                match e.upscaler {
                    Upscaler::Off => "No scaling or sharpening. Frames are processed at the source resolution and the display stretches them to fit the window. Frame generation still works.",
                    Upscaler::Dlss => "NVIDIA's temporal upscaler, fed with Open4K's motion vectors. Captured video has no camera jitter, so it gains detail only from the picture's own motion; compare it with FSR 1 on your source. Only active when the output is larger than the source.",
                    Upscaler::Fsr3 => "AMD's temporal upscaler, run from the FidelityFX shaders on any GPU. It's built for jittered game frames and comes out softer than FSR 1 on video; FSR 3 frame generation works with any upscaler.",
                    Upscaler::Fsr1 => "Edge-adaptive spatial upscaler. Best for games and sharp content. Falls back to Lanczos when downscaling.",
                    Upscaler::Lanczos => "High-quality windowed-sinc resampler with anti-ringing.",
                    Upscaler::Bicubic => "Smooth Catmull-Rom interpolation.",
                    Upscaler::Bilinear => "Fastest, softest.",
                    Upscaler::Nearest => "Pixel-perfect scaling for retro consoles; no sharpening.",
                },
            );
        });

        section(ui, "Frame generation");
        let engine_ok = |g: FrameGenEngine| match g {
            FrameGenEngine::Dlss => ngx.dlssg,
            FrameGenEngine::Fsr3 => fsr3_ok,
            FrameGenEngine::Builtin => true,
        };
        let max_mult = match e.framegen_engine {
            FrameGenEngine::Builtin => 6,
            FrameGenEngine::Dlss => ngx.mfg_max.max(1) + 1,
            FrameGenEngine::Fsr3 => 2,
        };
        if e.framegen.multiplier().is_some_and(|m| m > max_mult) {
            e.framegen = FrameGen::X2;
        }
        card(ui, |ui| {
            row(ui, "Engine", |ui| {
                let opts: Vec<(FrameGenEngine, &str, bool)> =
                    FrameGenEngine::ALL.iter().map(|g| (*g, g.label(), engine_ok(*g))).collect();
                combo_avail(ui, "fg-engine", &mut e.framegen_engine, &opts)
            });
            row(ui, "Mode", |ui| {
                let opts: Vec<(FrameGen, &str, bool)> = FrameGen::ALL
                    .iter()
                    .map(|f| (*f, f.label(), f.multiplier().is_none_or(|m| m <= max_mult)))
                    .collect();
                combo_avail(ui, "fg", &mut e.framegen, &opts)
            });
            row(ui, "Motion quality", |ui| {
                let opts: Vec<(MotionQuality, &str)> = MotionQuality::ALL.iter().map(|u| (*u, u.label())).collect();
                combo(ui, "mq", &mut e.motion_quality, &opts)
            });
            toggle_row(ui, "Show motion vectors", "Debug view of the estimated motion field", &mut e.show_motion);
            hint(
                ui,
                match e.framegen_engine {
                    FrameGenEngine::Builtin => "Motion-compensated interpolation (hierarchical block matching, bilateral motion at the in-between time, occlusion handling). Works at any phase, so \"Adaptive\" fills every display refresh. Adds one source frame of latency.",
                    FrameGenEngine::Dlss => "NVIDIA DLSS Frame Generation on the upscaled frames, using Open4K's motion vectors and a flat depth plane. Fixed multipliers (multi-frame needs an RTX 50); \"Adaptive\" picks the one nearest your display rate. Adds one source frame of latency.",
                    FrameGenEngine::Fsr3 => "AMD FSR 3 frame interpolation on the upscaled frames, with Open4K's motion vectors plus FSR's own optical flow. 2× only. Adds one source frame of latency.",
                },
            );
        });

        section(ui, "Backend");
        card(ui, |ui| {
            kv(ui, "GPU", gpu);
            kv(ui, "Open4K shaders", "Any Vulkan GPU");
            kv(
                ui,
                "NVIDIA DLSS",
                match (&ngx.error, ngx.dlss, ngx.dlssg) {
                    (Some(_), _, _) => "Unavailable".to_string(),
                    (None, true, true) => format!("Upscaling · frame generation up to {}×", ngx.mfg_max + 1),
                    (None, true, false) => "Upscaling".to_string(),
                    (None, false, true) => "Frame generation".to_string(),
                    (None, false, false) => "Unavailable".to_string(),
                },
            );
            kv(ui, "AMD FSR 3", if fsr3_ok { "Upscaling · frame generation 2×" } else { "Unavailable" });
            if let Some(err) = &ngx.error {
                hint(ui, &format!("DLSS: {err}"));
            }
            let st = &self.processor.stats;
            if !st.upscaler_note.is_empty() {
                hint(ui, &st.upscaler_note);
            }
            if !st.framegen_note.is_empty() {
                hint(ui, &st.framegen_note);
            }
        });
    }

    fn audio_tab(&mut self, ui: &mut egui::Ui) {
        section(ui, "Monitoring");
        let mut pick: Option<Option<String>> = None;
        let current = self
            .audio_choice
            .as_ref()
            .and_then(|id| self.audio_devices.iter().find(|a| &a.id == id))
            .map(|a| a.name.clone())
            .unwrap_or_else(|| if self.choice == SourceChoice::TestPattern { "Test tone".into() } else { "None".into() });
        card(ui, |ui| {
            row(ui, "Source", |ui| {
                egui::ComboBox::from_id_salt("audio-src").width(200.0).selected_text(current).show_ui(ui, |ui| {
                    if ui.selectable_label(self.audio_choice.is_none(), "None").clicked() {
                        pick = Some(None);
                    }
                    for a in &self.audio_devices {
                        if ui.selectable_label(self.audio_choice.as_ref() == Some(&a.id), &a.name).clicked() {
                            pick = Some(Some(a.id.clone()));
                        }
                    }
                });
            });
            let mut vol = self.cfg.monitor_volume;
            if ui.add(egui::Slider::new(&mut vol, 0.0..=1.5).text("Volume")).changed() {
                self.cfg.monitor_volume = vol;
                if let Some(a) = &self.audio {
                    a.set_volume(vol as f64, self.cfg.monitor_muted);
                }
            }
            if toggle_row(ui, "Mute monitoring", "Recording still includes audio", &mut self.cfg.monitor_muted)
                && let Some(a) = &self.audio {
                    a.set_volume(self.cfg.monitor_volume as f64, self.cfg.monitor_muted);
                }
            let levels = self.audio.as_ref().map(|a| *a.levels.lock());
            if let Some(l) = levels {
                vu_meter(ui, l.peak_db, ui.available_width());
                ui.label(RichText::new(format!("Peak L {:.1} dB · R {:.1} dB", l.peak_db[0], l.peak_db[1])).size(11.0).color(TEXT_DIM));
            }
            hint(ui, "The card's own audio interface is picked automatically. On the 4K S, choose HDMI or analog input on the Device tab.");
        });
        if let Some(p) = pick {
            self.select_audio(p);
        }
    }

    fn record_tab(&mut self, ui: &mut egui::Ui) {
        let recording = self.recorder.is_some();
        section(ui, "Output");
        let encoders = self.encoders.clone();
        let r = &mut self.cfg.record;
        card(ui, |ui| {
            ui.add_enabled_ui(!recording, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Folder");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Change…").clicked()
                            && let Some(p) = rfd::FileDialog::new().set_directory(&r.directory).pick_folder() {
                                r.directory = p;
                            }
                    });
                });
                ui.label(RichText::new(r.directory.display().to_string()).size(11.5).color(TEXT_DIM));
                row(ui, "Container", |ui| combo(ui, "container", &mut r.container, &[(Container::Mkv, "MKV (crash-safe)"), (Container::Mp4, "MP4 (fragmented)")]));
                row(ui, "Encoder", |ui| {
                    let current = if r.encoder.is_empty() {
                        format!("Auto ({})", encoders.first().map(|e| e.label).unwrap_or("none"))
                    } else {
                        encoders.iter().find(|e| e.factory == r.encoder).map(|e| e.label.to_string()).unwrap_or_default()
                    };
                    egui::ComboBox::from_id_salt("encoder").width(220.0).selected_text(current).show_ui(ui, |ui| {
                        ui.selectable_value(&mut r.encoder, String::new(), "Auto (best available)");
                        for e in &encoders {
                            ui.selectable_value(&mut r.encoder, e.factory.to_string(), e.label);
                        }
                    });
                });
                ui.add(egui::Slider::new(&mut r.bitrate_kbps, 2_000..=150_000).text("Bitrate (kb/s)").logarithmic(true));
                row(ui, "Record", |ui| {
                    combo(ui, "recsrc", &mut r.source, &[(RecordSource::Original, "Original signal"), (RecordSource::Enhanced, "Enhanced output")])
                });
                toggle_row(ui, "Include audio", "", &mut r.record_audio);
            });
            hint(
                ui,
                match r.source {
                    RecordSource::Original => "Records exactly what the card sends (zero-copy into the encoder).",
                    RecordSource::Enhanced => "Records the upscaled / frame-generated image at the current output size. Fixed frame-generation modes multiply the recorded frame rate.",
                },
            );
        });
        if encoders.is_empty() {
            card(ui, |ui| {
                hint(ui, "No working H.264/HEVC/AV1 encoder found. Install gstreamer1.0-plugins-bad (NVENC/VA-API) or gstreamer1.0-plugins-ugly (x264).");
            });
        }
    }
}

fn read_value<T: Copy>(v: &ek::ReadValue<T>) -> Option<T> {
    match v {
        ek::ReadValue::Known(t) => Some(*t),
        _ => None,
    }
}
