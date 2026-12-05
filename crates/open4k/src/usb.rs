//! USB helpers: device reset and udev rule installation.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;

/// `USBDEVFS_RESET` = `_IO('U', 20)`.
const USBDEVFS_RESET: libc::c_ulong = (b'U' as libc::c_ulong) << 8 | 20;

/// Port-reset a USB device. The device re-enumerates; for the Elgato 4K X this
/// re-runs uvcvideo's probe (which sends `SET_INTERFACE`), re-arming the
/// encoder after a stream was closed (upstream issue #8).
pub fn reset(busnum: u32, devnum: u32) -> std::io::Result<()> {
    let path = format!("/dev/bus/usb/{busnum:03}/{devnum:03}");
    let f = OpenOptions::new().write(true).open(&path)?;
    let r = unsafe { libc::ioctl(f.as_raw_fd(), USBDEVFS_RESET as _) };
    if r < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

pub const UDEV_RULES: &str = include_str!("../../../packaging/60-open4k-elgato.rules");
pub const UDEV_RULES_PATH: &str = "/etc/udev/rules.d/60-open4k-elgato.rules";

/// Running inside a Flatpak, which can neither see nor install host udev rules.
pub fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// Run on the host to install the rule a Flatpak ships.
pub const FLATPAK_UDEV_COMMAND: &str = "flatpak run --command=cat io.github.emaspa.open4k /app/share/open4k/60-open4k-elgato.rules | sudo tee /etc/udev/rules.d/60-open4k-elgato.rules >/dev/null && sudo udevadm control --reload-rules && sudo udevadm trigger";

/// Install the udev rule via pkexec (graphical sudo prompt).
pub fn install_udev_rules() -> std::io::Result<()> {
    if in_flatpak() {
        return Err(std::io::Error::other(format!(
            "a Flatpak cannot install udev rules; run this on the host:\n{FLATPAK_UDEV_COMMAND}"
        )));
    }
    let tmp = std::env::temp_dir().join("60-open4k-elgato.rules");
    std::fs::write(&tmp, UDEV_RULES)?;
    let script = format!(
        "install -m 0644 '{}' '{UDEV_RULES_PATH}' && udevadm control --reload-rules && udevadm trigger --subsystem-match=usb --attr-match=idVendor=0fd9 && udevadm trigger --subsystem-match=hidraw && udevadm trigger --subsystem-match=video4linux",
        tmp.display()
    );
    let status = std::process::Command::new("pkexec").args(["sh", "-c", &script]).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("pkexec exited with {status}")))
    }
}

/// The rule installed by the app or a distribution package, or access the
/// rule would grant already in place. A Flatpak cannot see host rules, so
/// there only the second check works, and only with a card plugged in.
pub fn udev_rules_installed() -> bool {
    [UDEV_RULES_PATH, "/usr/lib/udev/rules.d/60-open4k-elgato.rules"]
        .iter()
        .any(|p| std::path::Path::new(p).exists())
        || elgato_usb_writable()
}

/// Some Elgato (vendor 0fd9) USB device node is writable by this user.
fn elgato_usb_writable() -> bool {
    let Ok(entries) = std::fs::read_dir("/sys/bus/usb/devices") else { return false };
    let read = |dir: &std::path::Path, f: &str| std::fs::read_to_string(dir.join(f)).ok().map(|s| s.trim().to_string());
    entries.flatten().any(|e| {
        let dir = e.path();
        if read(&dir, "idVendor").as_deref() != Some("0fd9") {
            return false;
        }
        let (Some(bus), Some(dev)) = (
            read(&dir, "busnum").and_then(|s| s.parse::<u32>().ok()),
            read(&dir, "devnum").and_then(|s| s.parse::<u32>().ok()),
        ) else {
            return false;
        };
        let Ok(path) = std::ffi::CString::new(format!("/dev/bus/usb/{bus:03}/{dev:03}")) else { return false };
        unsafe { libc::access(path.as_ptr(), libc::W_OK) == 0 }
    })
}
