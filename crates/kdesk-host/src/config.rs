//! Command line options and the portal restore token on disk.

use anyhow::{bail, Context, Result};
use std::path::PathBuf;

pub const HELP: &str = "\
kdesk-host - use your Android device as a wired, touch-enabled second screen

USAGE:
    kdesk-host [OPTIONS]

OPTIONS:
    -p, --port <PORT>        TCP port to listen on (localhost only)  [default: 7420]
    -b, --bitrate <KBPS>     H.264 bitrate in kbit/s                 [default: 12000]
    -e, --encoder <NAME>     auto | x264 | va | nv                   [default: auto]
        --input <MODE>       eis | touch | pointer                    [default: eis]
                               eis     multitouch through the portal's input channel,
                                       placed inside the virtual screen (falls back
                                       to touch if unavailable)
                               touch   plain portal touch calls
                               pointer single-finger mouse
        --touch-offset       Add the virtual screen's position to touch coordinates
                             (try this if touches land on the wrong monitor)
        --no-rotate          Don't turn the virtual screen when the phone rotates
        --wifi               Also accept paired phones over Wi-Fi (prints the link)
        --forget             Delete the saved portal permission and exit
    -h, --help               Print this help

Connect the device with USB debugging on, then:
    adb reverse tcp:7420 tcp:7420
and open kDesk on the device.
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncoderPref {
    Auto,
    X264,
    Va,
    Nv,
}

impl EncoderPref {
    pub const ALL: [EncoderPref; 4] = [Self::Auto, Self::X264, Self::Va, Self::Nv];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::X264 => "x264",
            Self::Va => "va",
            Self::Nv => "nv",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|e| e.as_str() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputMode {
    Eis,
    Touch,
    Pointer,
}

impl InputMode {
    pub const ALL: [InputMode; 3] = [Self::Eis, Self::Touch, Self::Pointer];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eis => "eis",
            Self::Touch => "touch",
            Self::Pointer => "pointer",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.as_str() == s)
    }
}

#[derive(Debug, Clone)]
pub struct Config {
    pub port: u16,
    pub bitrate_kbps: u32,
    pub encoder: EncoderPref,
    pub input: InputMode,
    pub touch_offset: bool,
    /// Turn the virtual monitor to match the phone (portrait/landscape).
    pub auto_rotate: bool,
    pub forget: bool,
    /// Also accept paired phones over the network.
    pub wifi: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            port: kdesk_proto::DEFAULT_PORT,
            bitrate_kbps: 12_000,
            encoder: EncoderPref::Auto,
            input: InputMode::Eis,
            touch_offset: false,
            auto_rotate: true,
            forget: false,
            wifi: false,
        }
    }
}

/// Parse arguments (without argv[0]). `Ok(None)` means help was printed.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<Config>> {
    let mut cfg = Config::default();
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        // Accept both `--port 1` and `--port=1`.
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") => (f.to_string(), Some(v.to_string())),
            _ => (arg, None),
        };
        let mut value = |name: &str| -> Result<String> {
            match inline.clone().or_else(|| it.next()) {
                Some(v) => Ok(v),
                None => bail!("{name} needs a value"),
            }
        };
        match flag.as_str() {
            "-h" | "--help" => return Ok(None),
            "-p" | "--port" => {
                cfg.port = value("--port")?.parse().context("--port must be 1-65535")?;
            }
            "-b" | "--bitrate" => {
                cfg.bitrate_kbps = value("--bitrate")?
                    .parse()
                    .context("--bitrate must be a number in kbit/s")?;
                if cfg.bitrate_kbps == 0 {
                    bail!("--bitrate must be greater than 0");
                }
            }
            "-e" | "--encoder" => {
                let v = value("--encoder")?;
                cfg.encoder = EncoderPref::parse(&v)
                    .with_context(|| format!("unknown encoder '{v}' (auto, x264, va, nv)"))?;
            }
            "--input" => {
                let v = value("--input")?;
                cfg.input = InputMode::parse(&v)
                    .with_context(|| format!("unknown input mode '{v}' (eis, touch, pointer)"))?;
            }
            "--touch-offset" => cfg.touch_offset = true,
            "--no-rotate" => cfg.auto_rotate = false,
            "--forget" => cfg.forget = true,
            "--wifi" => cfg.wifi = true,
            other => bail!("unknown option '{other}' (try --help)"),
        }
    }
    Ok(Some(cfg))
}

pub(crate) fn config_dir() -> Result<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(v) if !v.is_empty() => PathBuf::from(v),
        _ => PathBuf::from(std::env::var_os("HOME").context("HOME is not set")?).join(".config"),
    };
    Ok(base.join("kdesk"))
}

fn token_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("restore_token"))
}

fn settings_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("settings"))
}

impl Config {
    /// Settings the GUI saved last time, over the defaults. Unknown or
    /// invalid lines are ignored, so an old or hand-edited file never stops
    /// the app from starting.
    pub fn load_saved() -> Config {
        settings_path()
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .map(|t| Config::from_settings_text(&t))
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = settings_path()?;
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&path, self.to_settings_text())
            .with_context(|| format!("writing {}", path.display()))
    }

    pub fn to_settings_text(&self) -> String {
        format!(
            "port={}\nbitrate_kbps={}\nencoder={}\ninput={}\ntouch_offset={}\nauto_rotate={}\nwifi={}\n",
            self.port,
            self.bitrate_kbps,
            self.encoder.as_str(),
            self.input.as_str(),
            self.touch_offset,
            self.auto_rotate,
            self.wifi
        )
    }

    pub fn from_settings_text(text: &str) -> Config {
        let mut cfg = Config::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            match k.trim() {
                "port" => {
                    if let Ok(p) = v.parse::<u16>() {
                        if p != 0 {
                            cfg.port = p;
                        }
                    }
                }
                "bitrate_kbps" => {
                    if let Ok(b) = v.parse::<u32>() {
                        if b != 0 {
                            cfg.bitrate_kbps = b;
                        }
                    }
                }
                "encoder" => {
                    if let Some(e) = EncoderPref::parse(v) {
                        cfg.encoder = e;
                    }
                }
                "input" => {
                    if let Some(m) = InputMode::parse(v) {
                        cfg.input = m;
                    }
                }
                "touch_offset" => cfg.touch_offset = v == "true",
                "auto_rotate" => cfg.auto_rotate = v != "false",
                "wifi" => cfg.wifi = v == "true",
                _ => {}
            }
        }
        cfg
    }
}

/// The keyboard has a portal session of its own, so it has its own token.
fn keyboard_token_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("keyboard_restore_token"))
}

fn load_token(path: Result<PathBuf>) -> Option<String> {
    let text = std::fs::read_to_string(path.ok()?).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn save_token(path: Result<PathBuf>, token: &str) -> Result<()> {
    let path = path?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&path, token).with_context(|| format!("writing {}", path.display()))
}

fn remove_token(path: Result<PathBuf>) -> Result<bool> {
    let path = path?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
    }
}

/// The portal hands out a token after the first approval so later runs can
/// skip the dialog. Missing file is not an error.
pub fn load_restore_token() -> Option<String> {
    load_token(token_path())
}

pub fn save_restore_token(token: &str) -> Result<()> {
    save_token(token_path(), token)
}

pub fn load_keyboard_token() -> Option<String> {
    load_token(keyboard_token_path())
}

pub fn save_keyboard_token(token: &str) -> Result<()> {
    save_token(keyboard_token_path(), token)
}

/// Delete both saved permissions. `true` if there was anything to delete.
pub fn forget_restore_token() -> Result<bool> {
    let screen = remove_token(token_path())?;
    let keyboard = remove_token(keyboard_token_path())?;
    Ok(screen || keyboard)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Option<Config>> {
        parse_args(args.iter().map(|s| s.to_string()))
    }

    #[test]
    fn defaults() {
        let c = parse(&[]).unwrap().unwrap();
        assert_eq!(c.port, 7420);
        assert_eq!(c.bitrate_kbps, 12_000);
        assert_eq!(c.encoder, EncoderPref::Auto);
    }

    #[test]
    fn flags_both_styles() {
        let c = parse(&[
            "--port=9000",
            "-b",
            "20000",
            "-e",
            "x264",
            "--touch-offset",
            "--forget",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(c.port, 9000);
        assert_eq!(c.bitrate_kbps, 20_000);
        assert_eq!(c.encoder, EncoderPref::X264);
        assert!(c.touch_offset);
        assert!(c.forget);
        assert_eq!(c.input, InputMode::Eis);
    }

    #[test]
    fn settings_roundtrip() {
        let c = Config {
            port: 9001,
            bitrate_kbps: 30_000,
            encoder: EncoderPref::Va,
            input: InputMode::Pointer,
            touch_offset: true,
            auto_rotate: false,
            forget: false,
            wifi: true,
        };
        let back = Config::from_settings_text(&c.to_settings_text());
        assert_eq!(back.port, 9001);
        assert_eq!(back.bitrate_kbps, 30_000);
        assert_eq!(back.encoder, EncoderPref::Va);
        assert_eq!(back.input, InputMode::Pointer);
        assert!(back.touch_offset);
        assert!(!back.auto_rotate);
        assert!(back.wifi);
    }

    #[test]
    fn rotate_defaults_on_and_can_be_disabled() {
        assert!(parse(&[]).unwrap().unwrap().auto_rotate);
        assert!(!parse(&["--no-rotate"]).unwrap().unwrap().auto_rotate);
        assert!(Config::from_settings_text("").auto_rotate);
    }

    #[test]
    fn settings_ignore_garbage() {
        let c = Config::from_settings_text(
            "port=0\nbitrate_kbps=abc\nencoder=magic\ninput=pen\nnonsense\n=\nport=7000\n",
        );
        assert_eq!(c.port, 7000);
        assert_eq!(c.bitrate_kbps, 12_000);
        assert_eq!(c.encoder, EncoderPref::Auto);
        assert_eq!(c.input, InputMode::Eis);
    }

    #[test]
    fn input_mode() {
        let c = parse(&["--input", "pointer"]).unwrap().unwrap();
        assert_eq!(c.input, InputMode::Pointer);
        let c = parse(&["--input=touch"]).unwrap().unwrap();
        assert_eq!(c.input, InputMode::Touch);
        assert!(parse(&["--input", "pen"]).is_err());
    }

    #[test]
    fn errors_and_help() {
        assert!(parse(&["--nope"]).is_err());
        assert!(parse(&["--port"]).is_err());
        assert!(parse(&["--port", "99999"]).is_err());
        assert!(parse(&["--bitrate", "0"]).is_err());
        assert!(parse(&["--encoder", "magic"]).is_err());
        assert!(parse(&["--help"]).unwrap().is_none());
    }
}
