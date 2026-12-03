//! "Start at login" for desktops that follow the XDG autostart spec (KDE,
//! GNOME, Xfce, ...): a `.desktop` file in `~/.config/autostart`.
//!
//! Started this way the app runs with `--background`: no window, tray icon
//! only, already listening for the phone.

use std::io;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "org.k1.kdesk.desktop";

/// `$XDG_CONFIG_HOME`, or `~/.config`.
pub fn config_home() -> Option<PathBuf> {
    // In Flatpak XDG_CONFIG_HOME points inside the sandbox; the desktop reads
    // the real ~/.config (we have `xdg-config/autostart:create` for it).
    if kdesk_host::adb::in_flatpak() {
        return std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config"));
    }
    match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if !v.is_empty() => Some(PathBuf::from(v)),
        _ => std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")),
    }
}

fn entry_path(config_dir: &Path) -> PathBuf {
    config_dir.join("autostart").join(FILE_NAME)
}

/// Quote one argument for a desktop entry `Exec=` line.
///
/// Arguments with spaces or shell-ish characters go in double quotes, with
/// `"`, `` ` ``, `$` and `\` backslash-escaped (and the backslash doubled
/// again, because `Exec` is itself an escaped string). `%` becomes `%%` so it
/// isn't read as a field code.
pub fn quote_exec_arg(arg: &str) -> String {
    let arg = arg.replace('%', "%%");
    const SPECIAL: &[char] = &[
        ' ', '\t', '\n', '"', '\'', '\\', '>', '<', '~', '|', '&', ';', '$', '*', '?', '#', '(',
        ')', '`',
    ];
    if !arg.contains(SPECIAL) {
        return arg;
    }
    let mut out = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' => {
                out.push('\\');
                out.push(c);
            }
            '\\' => out.push_str("\\\\\\\\"),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

pub fn entry_text(exe: &Path) -> String {
    entry_text_with(&quote_exec_arg(&exe.to_string_lossy()))
}

/// The autostart entry for a Flatpak install.
pub fn flatpak_entry_text() -> String {
    entry_text_with("flatpak run org.k1.kdesk")
}

fn entry_text_with(command: &str) -> String {
    format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=kDesk\n\
         Comment=Use your Android device as a wired second screen\n\
         Exec={} --background\n\
         Icon=org.k1.kdesk\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n",
        command
    )
}

pub fn is_enabled_in(config_dir: &Path) -> bool {
    entry_path(config_dir).is_file()
}

pub fn set_enabled_in(config_dir: &Path, exe: &Path, enabled: bool) -> io::Result<()> {
    let path = entry_path(config_dir);
    if enabled {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let text = if kdesk_host::adb::in_flatpak() {
            flatpak_entry_text()
        } else {
            entry_text(exe)
        };
        std::fs::write(path, text)
    } else {
        match std::fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

pub fn is_enabled() -> bool {
    config_home().is_some_and(|d| is_enabled_in(&d))
}

pub fn set_enabled(enabled: bool) -> io::Result<()> {
    let dir = config_home().ok_or_else(|| io::Error::other("no config directory"))?;
    let exe = std::env::current_exe()?;
    set_enabled_in(&dir, &exe, enabled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("kdesk-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn plain_paths_are_not_quoted() {
        assert_eq!(quote_exec_arg("/usr/bin/kdesk"), "/usr/bin/kdesk");
    }

    #[test]
    fn paths_with_spaces_are_quoted() {
        assert_eq!(
            quote_exec_arg("/home/me/My Apps/kdesk"),
            "\"/home/me/My Apps/kdesk\""
        );
    }

    #[test]
    fn special_characters_are_escaped() {
        assert_eq!(quote_exec_arg("a\"b$c`d"), "\"a\\\"b\\$c\\`d\"");
        assert_eq!(quote_exec_arg("a\\b"), "\"a\\\\\\\\b\"");
        assert_eq!(quote_exec_arg("100%"), "100%%");
    }

    #[test]
    fn entry_runs_in_the_background() {
        let text = entry_text(Path::new("/usr/bin/kdesk"));
        assert!(text.contains("Exec=/usr/bin/kdesk --background\n"));
        assert!(text.starts_with("[Desktop Entry]\n"));
    }

    #[test]
    fn enable_then_disable_roundtrip() {
        let dir = scratch("roundtrip");
        let exe = Path::new("/opt/kdesk/bin/kdesk");
        assert!(!is_enabled_in(&dir));
        set_enabled_in(&dir, exe, true).unwrap();
        assert!(is_enabled_in(&dir));
        let text = std::fs::read_to_string(dir.join("autostart").join(FILE_NAME)).unwrap();
        assert!(text.contains("/opt/kdesk/bin/kdesk --background"));
        set_enabled_in(&dir, exe, false).unwrap();
        assert!(!is_enabled_in(&dir));
        // Disabling when already disabled is fine.
        set_enabled_in(&dir, exe, false).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
