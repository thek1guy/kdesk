//! Turn the virtual monitor to match the phone (portrait / landscape).
//!
//! The desktop portal can't pick a virtual monitor's shape, so on KDE we ask
//! KScreen to rotate the output (`kscreen-doctor`). Elsewhere, or without
//! `kscreen-doctor`, this does nothing and the phone just letterboxes.

use std::process::Command;

use anyhow::{bail, Context, Result};

/// KScreen's rotation numbers (`kscreen-doctor -j`).
const ROTATION_NORMAL: i64 = 1;
const ROTATION_LEFT: i64 = 2;
#[cfg(test)]
const ROTATION_INVERTED: i64 = 4;
const ROTATION_RIGHT: i64 = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub name: String,
    /// KScreen's numeric id. Names can contain dots, which `kscreen-doctor`
    /// can't take in `output.NAME.rotation.X`, so we address outputs by id.
    pub id: Option<i64>,
    pub rotation: i64,
}

impl Output {
    pub fn is_portrait(&self) -> bool {
        self.rotation == ROTATION_LEFT || self.rotation == ROTATION_RIGHT
    }
}

/// Is a screen of this size portrait? Square counts as "don't know".
pub fn wants_portrait(width: u32, height: u32) -> Option<bool> {
    match height.cmp(&width) {
        std::cmp::Ordering::Greater => Some(true),
        std::cmp::Ordering::Less => Some(false),
        std::cmp::Ordering::Equal => None,
    }
}

/// The virtual output in `kscreen-doctor -j` output. KWin names the monitors
/// it makes for screen sharing `Virtual-<something>`. If there are several the
/// last one is the newest.
pub fn find_virtual_output(json: &str) -> Result<Option<Output>> {
    let v: serde_json::Value = serde_json::from_str(json).context("reading kscreen-doctor output")?;
    let outputs = v
        .get("outputs")
        .and_then(|o| o.as_array())
        .context("no outputs in kscreen-doctor output")?;
    Ok(outputs
        .iter()
        .filter_map(|o| {
            let name = o.get("name")?.as_str()?;
            // `enabled` isn't always present; only skip outputs that say "false".
            if !name.starts_with("Virtual-") || o.get("enabled").and_then(|e| e.as_bool()) == Some(false) {
                return None;
            }
            Some(Output {
                name: name.to_string(),
                id: o.get("id").and_then(|i| i.as_i64()),
                rotation: o.get("rotation").and_then(|r| r.as_i64()).unwrap_or(ROTATION_NORMAL),
            })
        })
        .last())
}

/// The `kscreen-doctor` argument that sets the rotation. Uses the numeric id
/// when there is one (names with dots break the argument syntax).
pub fn rotation_arg(output: &Output, portrait: bool) -> String {
    let how = if portrait { "left" } else { "normal" };
    let which = match output.id {
        Some(id) => id.to_string(),
        None => output.name.clone(),
    };
    format!("output.{which}.rotation.{how}")
}

fn kscreen_doctor() -> Command {
    if crate::adb::in_flatpak() {
        let mut c = Command::new("flatpak-spawn");
        c.args(["--host", "kscreen-doctor"]);
        c
    } else {
        Command::new("kscreen-doctor")
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Rotated {
    /// Turned the monitor.
    Changed,
    /// Already the right way round.
    AlreadyRight,
    /// No virtual monitor found (yet).
    NoOutput,
}

/// Make the virtual monitor portrait or landscape. Blocking; run it off the
/// async threads.
pub fn set_portrait(portrait: bool) -> Result<Rotated> {
    let out = kscreen_doctor().arg("-j").output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            anyhow::anyhow!("kscreen-doctor isn't installed, so the screen can't follow the phone's rotation")
        } else {
            anyhow::Error::new(e).context("running kscreen-doctor")
        }
    })?;
    if !out.status.success() {
        bail!(
            "kscreen-doctor -j failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let Some(output) = find_virtual_output(&String::from_utf8_lossy(&out.stdout))? else {
        return Ok(Rotated::NoOutput);
    };
    if output.is_portrait() == portrait {
        return Ok(Rotated::AlreadyRight);
    }
    let res = kscreen_doctor()
        .arg(rotation_arg(&output, portrait))
        .output()
        .context("running kscreen-doctor")?;
    if !res.status.success() {
        bail!(
            "kscreen-doctor couldn't rotate {}: {}",
            output.name,
            String::from_utf8_lossy(&res.stderr).trim()
        );
    }
    Ok(Rotated::Changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JSON: &str = r#"{"outputs":[
        {"name":"DP-1","enabled":true,"rotation":1},
        {"name":"Virtual-kdesk","enabled":true,"rotation":2},
        {"name":"Virtual-old","enabled":false,"rotation":1}
    ]}"#;

    #[test]
    fn finds_the_virtual_output() {
        let o = find_virtual_output(JSON).unwrap().unwrap();
        assert_eq!(o.name, "Virtual-kdesk");
        assert!(o.is_portrait());
    }

    #[test]
    fn no_virtual_output() {
        let j = r#"{"outputs":[{"name":"DP-1","enabled":true,"rotation":1}]}"#;
        assert_eq!(find_virtual_output(j).unwrap(), None);
    }

    #[test]
    fn missing_enabled_key_is_fine() {
        let j = r#"{"outputs":[{"name":"DP-2","rotation":1},{"name":"Virtual-virtual-xdp-kde-org.kde.konsole","rotation":1}]}"#;
        let o = find_virtual_output(j).unwrap().unwrap();
        assert_eq!(o.name, "Virtual-virtual-xdp-kde-org.kde.konsole");
    }

    #[test]
    fn missing_rotation_means_normal() {
        let j = r#"{"outputs":[{"name":"Virtual-a","enabled":true}]}"#;
        assert!(!find_virtual_output(j).unwrap().unwrap().is_portrait());
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(find_virtual_output("nope").is_err());
        assert!(find_virtual_output("{}").is_err());
    }

    #[test]
    fn orientation_from_size() {
        assert_eq!(wants_portrait(1080, 2400), Some(true));
        assert_eq!(wants_portrait(2400, 1080), Some(false));
        assert_eq!(wants_portrait(1000, 1000), None);
    }

    #[test]
    fn rotation_args() {
        let named = Output { name: "Virtual-kdesk".into(), id: None, rotation: 1 };
        assert_eq!(rotation_arg(&named, true), "output.Virtual-kdesk.rotation.left");
        assert_eq!(rotation_arg(&named, false), "output.Virtual-kdesk.rotation.normal");
        let with_id = Output { name: "Virtual-virtual-xdp-kde-org.kde.konsole".into(), id: Some(7), rotation: 1 };
        assert_eq!(rotation_arg(&with_id, true), "output.7.rotation.left");
    }

    #[test]
    fn id_is_read_from_json() {
        let j = r#"{"outputs":[{"id":7,"name":"Virtual-virtual-xdp-kde-org.kde.konsole","rotation":1}]}"#;
        assert_eq!(find_virtual_output(j).unwrap().unwrap().id, Some(7));
    }

    #[test]
    fn inverted_and_right() {
        let o = Output { name: "x".into(), id: None, rotation: ROTATION_RIGHT };
        assert!(o.is_portrait());
        let o = Output { name: "x".into(), id: None, rotation: ROTATION_INVERTED };
        assert!(!o.is_portrait());
    }
}
