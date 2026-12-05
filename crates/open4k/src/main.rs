//! Open4K, a capture-card viewer and recorder for Linux with GPU upscaling
//! and frame generation.

mod app;
mod config;
mod control;
mod gpu;
mod media;
mod ui;
mod usb;

use std::path::PathBuf;

use eframe::egui;

use crate::app::{App, Tab};
use crate::config::FrameGen;

pub struct Cli {
    pub source: Option<String>,
    pub screenshot: Option<PathBuf>,
    pub screenshot_delay: f64,
    pub tab: Option<Tab>,
    pub framegen: Option<FrameGen>,
    /// Record this many seconds once video arrives, then quit.
    pub record_secs: Option<f64>,
    pub record_enhanced: bool,
    pub upscaler: Option<config::Upscaler>,
    pub fg_engine: Option<config::FrameGenEngine>,
    pub output: Option<config::OutputSize>,
}

const HELP: &str = "\
open4k, a capture-card viewer and recorder with GPU upscaling and frame generation

USAGE: open4k [OPTIONS]

OPTIONS:
  --source <SRC>        /dev/videoN, a video file, or `test`
  --framegen <MODE>     off | adaptive | 2x | 3x | 4x | 6x
  --fg-engine <E>       builtin | dlss | fsr3
  --tab <TAB>           device | picture | enhance | audio | record
  --upscaler <U>        off | dlss | fsr3 | fsr | lanczos | bicubic | bilinear | nearest
  --output <SIZE>       window | source | 1080p | 1440p | 2160p
  --record <SECS>       record for SECS once video arrives, then quit
  --record-enhanced     record the enhanced output instead of the original
  --screenshot <PNG>    save a window screenshot after --delay seconds, then quit
  --delay <SECS>        delay for --screenshot (default 3)
  --list                list capture devices and encoders, then exit
  --install-udev        install the udev rule for device controls (uses pkexec)
  -h, --help            show this help
";

fn parse_cli() -> Result<Option<Cli>, String> {
    let mut cli = Cli {
        source: None,
        screenshot: None,
        screenshot_delay: 3.0,
        tab: None,
        framegen: None,
        record_secs: None,
        record_enhanced: false,
        upscaler: None,
        fg_engine: None,
        output: None,
    };
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        let mut val = |name: &str| args.next().ok_or(format!("{name} needs a value"));
        match a.as_str() {
            "-h" | "--help" => {
                print!("{HELP}");
                return Ok(None);
            }
            "--source" => cli.source = Some(val("--source")?),
            "--screenshot" => cli.screenshot = Some(PathBuf::from(val("--screenshot")?)),
            "--delay" => cli.screenshot_delay = val("--delay")?.parse().map_err(|_| "bad --delay")?,
            "--tab" => {
                cli.tab = Some(match val("--tab")?.as_str() {
                    "device" => Tab::Device,
                    "picture" => Tab::Picture,
                    "enhance" => Tab::Enhance,
                    "audio" => Tab::Audio,
                    "record" => Tab::Record,
                    t => return Err(format!("unknown tab {t}")),
                })
            }
            "--framegen" => {
                cli.framegen = Some(match val("--framegen")?.as_str() {
                    "off" => FrameGen::Off,
                    "adaptive" => FrameGen::Adaptive,
                    "2x" => FrameGen::X2,
                    "3x" => FrameGen::X3,
                    "4x" => FrameGen::X4,
                    "6x" => FrameGen::X6,
                    m => return Err(format!("unknown frame generation mode {m}")),
                })
            }
            "--fg-engine" => {
                cli.fg_engine = Some(match val("--fg-engine")?.as_str() {
                    "builtin" | "open4k" => config::FrameGenEngine::Builtin,
                    "dlss" => config::FrameGenEngine::Dlss,
                    "fsr3" => config::FrameGenEngine::Fsr3,
                    e => return Err(format!("unknown frame generation engine {e}")),
                })
            }
            "--record" => cli.record_secs = Some(val("--record")?.parse().map_err(|_| "bad --record")?),
            "--record-enhanced" => cli.record_enhanced = true,
            "--upscaler" => {
                cli.upscaler = Some(match val("--upscaler")?.as_str() {
                    "off" | "none" => config::Upscaler::Off,
                    "fsr" | "fsr1" => config::Upscaler::Fsr1,
                    "dlss" => config::Upscaler::Dlss,
                    "fsr3" => config::Upscaler::Fsr3,
                    "lanczos" => config::Upscaler::Lanczos,
                    "bicubic" => config::Upscaler::Bicubic,
                    "bilinear" => config::Upscaler::Bilinear,
                    "nearest" => config::Upscaler::Nearest,
                    u => return Err(format!("unknown upscaler {u}")),
                })
            }
            "--output" => {
                cli.output = Some(match val("--output")?.as_str() {
                    "window" => config::OutputSize::Window,
                    "source" => config::OutputSize::Source,
                    "1080p" => config::OutputSize::P1080,
                    "1440p" => config::OutputSize::P1440,
                    "2160p" | "4k" => config::OutputSize::P2160,
                    o => return Err(format!("unknown output size {o}")),
                })
            }
            "--list" => {
                gstreamer::init().map_err(|e| e.to_string())?;
                for d in media::devices::list_video() {
                    println!("{}  {}  [{}]", d.path, d.name, d.kind.label());
                    for m in d.modes.iter().take(12) {
                        println!("    {}", m.label());
                    }
                }
                for a in media::devices::list_audio() {
                    println!("audio: {}  ({})", a.name, a.id);
                }
                for e in media::recorder::available_encoders() {
                    println!("encoder: {} ({})", e.label, e.factory);
                }
                return Ok(None);
            }
            "--install-udev" => {
                usb::install_udev_rules().map_err(|e| e.to_string())?;
                println!("installed {}", usb::UDEV_RULES_PATH);
                return Ok(None);
            }
            other => return Err(format!("unknown argument {other}\n\n{HELP}")),
        }
    }
    Ok(Some(cli))
}

struct Shell {
    app: App,
}

impl eframe::App for Shell {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let dt = ui.ctx().input(|i| i.stable_dt) as f64;
        if dt > 0.001 && dt < 0.1 {
            self.app.display_interval = self.app.display_interval * 0.9 + dt * 0.1;
        }
        self.app.update_media();
        self.app.draw(ui);
        self.app.autosave(false);
        if self.app.wants_continuous_repaint() {
            ui.ctx().request_repaint();
        } else {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(250));
        }
        if self.app.quit_requested {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if let Some((path, at)) = self.app.cli_screenshot.clone()
            && std::time::Instant::now() >= at {
                self.app.cli_screenshot = None;
                let ctx = ui.ctx().clone();
                ui.ctx().request_screenshot(move |img| {
                    let px: Vec<u8> = img.pixels().iter().flat_map(|c| c.to_array()).collect();
                    let r = image::save_buffer(&path, &px, img.resolution()[0] as u32, img.resolution()[1] as u32, image::ExtendedColorType::Rgba8);
                    eprintln!("screenshot {}: {:?}", path.display(), r);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
    }

    fn on_exit(&mut self) {
        self.app.on_exit();
    }
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "open4k=info,warn".into()))
        .init();
    let cli = match parse_cli() {
        Ok(Some(c)) => c,
        Ok(None) => return Ok(()),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    gstreamer::init().expect("GStreamer failed to initialise");

    let gpu = match gpu::device::create(true) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("Open4K needs a Vulkan GPU: {e:#}");
            std::process::exit(1);
        }
    };
    let _ = gpu::CAPS.set(gpu.caps.clone());
    gpu::ngx::init(&gpu.device, gpu.caps.ngx_extensions);
    let _ = gpu::FSR3_OK.set(gpu::fsr3::supported(&gpu.device));
    let wgpu_options = egui_wgpu::WgpuConfiguration {
        wgpu_setup: egui_wgpu::WgpuSetup::Existing(egui_wgpu::WgpuSetupExisting {
            instance: gpu.instance,
            adapter: gpu.adapter,
            device: gpu.device,
            queue: gpu.queue,
        }),
        ..Default::default()
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Open4K")
            .with_app_id("io.github.emaspa.open4k")
            .with_inner_size([1440.0, 860.0])
            .with_min_inner_size([900.0, 560.0])
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../../../packaging/icons/open4k-256.png"))
                    .expect("embedded icon is a valid PNG"),
            ),
        renderer: eframe::Renderer::Wgpu,
        wgpu_options,
        ..Default::default()
    };
    eframe::run_native("Open4K", options, Box::new(|cc| Ok(Box::new(Shell { app: App::new(cc, cli) }))))
}
