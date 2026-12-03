//! Thin wrapper around the `adb` command, so the GUI can offer
//! "set up USB" without the user opening a terminal.

use anyhow::{bail, Context, Result};
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdbDevice {
    pub serial: String,
    /// `device`, `unauthorized`, `offline`, ...
    pub state: String,
    /// Model name if adb reported one.
    pub model: Option<String>,
}

impl AdbDevice {
    pub fn is_ready(&self) -> bool {
        self.state == "device"
    }

    pub fn label(&self) -> String {
        match &self.model {
            Some(m) => format!("{m} ({})", self.serial),
            None => self.serial.clone(),
        }
    }
}

/// Parse the output of `adb devices -l`.
pub fn parse_devices(output: &str) -> Vec<AdbDevice> {
    output
        .lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let serial = parts.next()?;
            let state = parts.next()?;
            // Daemon chatter such as "* daemon started successfully".
            if serial == "*" {
                return None;
            }
            let model = parts
                .find_map(|p| p.strip_prefix("model:"))
                .map(|m| m.replace('_', " "));
            Some(AdbDevice {
                serial: serial.to_string(),
                state: state.to_string(),
                model,
            })
        })
        .collect()
}

/// `adb` isn't on the PATH.
#[derive(Debug)]
pub struct AdbMissing;

impl std::fmt::Display for AdbMissing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("adb isn't installed (install android-tools / adb)")
    }
}

impl std::error::Error for AdbMissing {}

/// Are we running inside a Flatpak sandbox?
pub fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// The command that runs `adb`. Inside Flatpak the sandbox can't see USB or
/// the host's adb server, so go through `flatpak-spawn --host`.
fn adb_command() -> Command {
    if in_flatpak() {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", "adb"]);
        c
    } else {
        Command::new("adb")
    }
}

fn run(args: &[&str]) -> Result<String> {
    let out = adb_command().args(args).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::Error::new(AdbMissing)
        } else {
            anyhow::Error::new(e).context("running adb")
        }
    })?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        bail!("adb {} failed: {}", args.join(" "), text.trim());
    }
    Ok(text)
}

pub fn devices() -> Result<Vec<AdbDevice>> {
    Ok(parse_devices(&run(&["devices", "-l"])?))
}

/// `adb reverse tcp:PORT tcp:PORT`, so the phone's localhost reaches the host.
pub fn reverse(port: u16) -> Result<()> {
    let p = format!("tcp:{port}");
    run(&["reverse", &p, &p]).context("setting up the USB tunnel")?;
    Ok(())
}

/// Package and activity of the Android app, for [`launch_app`].
pub const APP_ACTIVITY: &str = "org.k1.kdesk/.MainActivity";

/// Does this `adb reverse --list` output contain `tcp:PORT`?
pub fn parse_reverse_list(output: &str, port: u16) -> bool {
    let want = format!("tcp:{port}");
    output.lines().any(|l| {
        // Lines look like: "host-19 tcp:7420 tcp:7420" (serial, remote, local).
        let mut parts = l.split_whitespace().skip(1);
        parts.next() == Some(want.as_str())
    })
}

/// Is the tunnel for `port` already set up on this device? Unknown counts as no.
pub fn has_reverse(serial: &str, port: u16) -> bool {
    run(&["-s", serial, "reverse", "--list"])
        .map(|out| parse_reverse_list(&out, port))
        .unwrap_or(false)
}

/// `adb -s SERIAL reverse tcp:PORT tcp:PORT` for one specific device.
pub fn reverse_for(serial: &str, port: u16) -> Result<()> {
    let p = format!("tcp:{port}");
    run(&["-s", serial, "reverse", &p, &p]).context("setting up the USB tunnel")?;
    Ok(())
}

/// Open the kDesk app on the device.
pub fn launch_app(serial: &str) -> Result<()> {
    run(&["-s", serial, "shell", "am", "start", "-n", APP_ACTIVITY])
        .context("opening kDesk on the phone (is the app installed?)")?;
    Ok(())
}

/// What the GUI shows about the cable side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdbStatus {
    /// `adb` isn't installed.
    Missing,
    /// No device attached.
    NoDevice,
    /// A device is attached but hasn't accepted this PC's USB debugging prompt.
    Unauthorized(String),
    /// A usable device. `tunnel` is whether `adb reverse` is in place.
    Ready {
        label: String,
        serial: String,
        tunnel: bool,
    },
    /// adb itself misbehaved.
    Error(String),
}

/// Pick the status to show from the attached devices. `tunnel_ok` says whether
/// a ready device has its tunnel. Ready devices win over unauthorized ones.
pub fn summarize(devices: &[AdbDevice], tunnel_ok: impl Fn(&AdbDevice) -> bool) -> AdbStatus {
    if let Some(d) = devices.iter().find(|d| d.is_ready()) {
        return AdbStatus::Ready {
            label: d.label(),
            serial: d.serial.clone(),
            tunnel: tunnel_ok(d),
        };
    }
    if let Some(d) = devices.iter().find(|d| d.state == "unauthorized") {
        return AdbStatus::Unauthorized(d.label());
    }
    if let Some(d) = devices.first() {
        return AdbStatus::Error(format!("{} is {}", d.label(), d.state));
    }
    AdbStatus::NoDevice
}

/// One pass of "make USB work": look for devices and set up the tunnel on
/// every ready one that doesn't have it. Cheap enough to call every couple
/// of seconds, which also fixes the tunnel after the cable is replugged.
pub fn check_and_setup(port: u16) -> AdbStatus {
    let devices = match devices() {
        Ok(d) => d,
        Err(e) if e.downcast_ref::<AdbMissing>().is_some() => return AdbStatus::Missing,
        Err(e) => return AdbStatus::Error(format!("{e:#}")),
    };
    summarize(&devices, |d| {
        has_reverse(&d.serial, port) || reverse_for(&d.serial, port).is_ok()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_devices_output() {
        let out = "* daemon not running; starting now at tcp:5037\n\
                   * daemon started successfully\n\
                   List of devices attached\n\
                   R5CY1234ABC            device usb:1-2 product:a55xxx model:SM_A556E device:a55x transport_id:3\n\
                   emulator-5554          unauthorized transport_id:4\n\
                   \n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].serial, "R5CY1234ABC");
        assert!(d[0].is_ready());
        assert_eq!(d[0].model.as_deref(), Some("SM A556E"));
        assert_eq!(d[1].state, "unauthorized");
        assert!(!d[1].is_ready());
        assert_eq!(d[1].model, None);
    }

    #[test]
    fn empty_list() {
        assert!(parse_devices("List of devices attached\n\n").is_empty());
        assert!(parse_devices("").is_empty());
    }

    #[test]
    fn reverse_list_parsing() {
        let out = "host-19 tcp:7420 tcp:7420\nhost-19 tcp:9000 tcp:9000\n";
        assert!(parse_reverse_list(out, 7420));
        assert!(parse_reverse_list(out, 9000));
        assert!(!parse_reverse_list(out, 7421));
        assert!(!parse_reverse_list("", 7420));
        // The port must match the whole token, not a prefix.
        assert!(!parse_reverse_list("host-19 tcp:74200 tcp:74200\n", 7420));
    }

    fn dev(serial: &str, state: &str) -> AdbDevice {
        AdbDevice {
            serial: serial.into(),
            state: state.into(),
            model: None,
        }
    }

    #[test]
    fn summary_picks_the_useful_device() {
        assert_eq!(summarize(&[], |_| true), AdbStatus::NoDevice);
        assert_eq!(
            summarize(&[dev("a", "unauthorized")], |_| true),
            AdbStatus::Unauthorized("a".into())
        );
        // A ready device beats an unauthorized one, wherever it is in the list.
        let got = summarize(&[dev("a", "unauthorized"), dev("b", "device")], |_| false);
        assert_eq!(
            got,
            AdbStatus::Ready {
                label: "b".into(),
                serial: "b".into(),
                tunnel: false
            }
        );
        assert!(matches!(
            summarize(&[dev("a", "offline")], |_| true),
            AdbStatus::Error(_)
        ));
    }

    #[test]
    fn missing_adb_is_detectable() {
        let e = anyhow::Error::new(AdbMissing).context("while checking");
        assert!(e.downcast_ref::<AdbMissing>().is_some());
    }
}
