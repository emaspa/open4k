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

/// Install the udev rule via pkexec (graphical sudo prompt).
pub fn install_udev_rules() -> std::io::Result<()> {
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

/// The rule installed by the app, or by a distribution package.
pub fn udev_rules_installed() -> bool {
    [UDEV_RULES_PATH, "/usr/lib/udev/rules.d/60-open4k-elgato.rules"]
        .iter()
        .any(|p| std::path::Path::new(p).exists())
}
