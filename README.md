# kDesk

Use an Android device as a **wired, touch-enabled second screen for Linux**.
Think Deskreen (but over a cable, not Wi-Fi) plus spacedesk (but with a Linux
host and real touch input).

```
 Linux host (Rust)                                  Android client (Kotlin)
 ┌──────────────────────────────────┐   USB / adb   ┌───────────────────────┐
 │ xdg portal: virtual monitor      │   reverse     │ MediaCodec -> Surface │
 │ PipeWire -> GStreamer -> H.264 ──┼───────────────┼─> decode + draw       │
 │ RemoteDesktop portal  <── touch ─┼───────────────┼── touch events        │
 └──────────────────────────────────┘   TCP :7420   └───────────────────────┘
```

## Status

| Part | State |
|------|-------|
| `kdesk-proto` wire protocol | done, unit tested |
| `kdesk-host` encode pipeline (GStreamer, x264/VA/NVENC) | done, tested on a test pattern: opens on an IDR with in-band SPS/PPS, honours keyframe requests |
| `kdesk-host` backpressure (drop until next keyframe) | done, unit tested |
| `kdesk-host` virtual screen + touch (portal, libei/EIS) | works on KDE Plasma: virtual monitor appears and multitouch lands on it |
| `kdesk-host` adb helper (detect phone, set up the tunnel, open the app) | done, parsing and status logic unit tested |
| Android client (`android/`, Kotlin, package `org.k1.kdesk`) | works on a real phone |
| `kdesk-gtk` GUI (GTK4 + libadwaita) | done; start/stop, live status, USB setup, settings, tray, autostart. Tray and window behaviour checked against a fake tray host, not yet on a real KDE panel |

## How it works

1. The phone connects to the host. The host listens on `127.0.0.1:7420` only;
   `adb reverse` tunnels the phone's `localhost:7420` to it over USB.
2. The host asks the desktop portal for a **virtual screen**. On KDE Plasma
   this is the "Share virtual screen" option in the screen sharing dialog.
   Tick *Allow the application to do this without asking next time* and the
   permission is stored, so later runs skip the dialog.
3. KWin creates the monitor, the host reads it from PipeWire and encodes
   low-latency H.264 (no B-frames, SPS/PPS before every IDR).
4. Touches from the phone go to the compositor through the portal's libei
   (EIS) channel. The host picks the touch region that belongs to the virtual
   screen and places each touch inside it, so they land on that monitor and
   not on your main one. (Plain portal touch calls are available as
   `--input touch`, but on KDE they hit the wrong monitor.)
5. The phone tells the host its screen size, again each time it rotates. On
   KDE the host turns the virtual monitor to match (portrait or landscape)
   with `kscreen-doctor`, so rotating the phone rotates the screen. Without
   `kscreen-doctor` (or with `--no-rotate`) the picture is just letterboxed.
6. If the phone can't keep up, the host drops frames until the next keyframe
   instead of building up lag.

The protocol is documented at the top of
[`crates/kdesk-proto/src/lib.rs`](crates/kdesk-proto/src/lib.rs).

## Android app

Open the `android/` folder in Android Studio and let it sync (it may offer to
bump the Gradle/AGP versions, which is fine). No AndroidX or Compose, plain
framework Views only. Run it on a device or in Waydroid.

- `Protocol.kt` mirrors the Rust protocol; `ProtocolTest.kt` asserts the same bytes the Rust tests do.
- `HostConnection.kt` dials `127.0.0.1:7420` and reconnects until stopped.
- `VideoDecoder.kt` is MediaCodec into the SurfaceView. It starts on a keyframe and, when it falls behind, drops everything and asks the host for a new one.
- `MainActivity.kt` is the full-screen letterboxed video; multitouch is normalised over the video rectangle.
- **Buttons:** a keyboard button and an exit button sit in the black bars the letterbox leaves (or float in a corner when there's no spare room). The keyboard types into the PC as X11 keysyms (`Keys.kt`, `KeyCaptureView.kt`), so any character works whatever the PC's layout. The host asks the portal for keyboard access along with touch, so the desktop's dialog appears once more after updating.

## Keyboard and gamepad

The phone shows a small bar with three buttons, in the black space the
letterbox leaves (or floating in a corner if there isn't any): keyboard,
gamepad, speaker, microphone, exit.

- **Keyboard** opens the phone's keyboard and types on the PC. The host asks
  the desktop portal for keyboard access along with touch, so the desktop's
  dialog appears once more after updating.
- **Gamepad** draws an Xbox-style controller over the picture: two sticks
  (tap a stick to click it), a d-pad, A/B/X/Y, bumpers, triggers and
  Back / Guide / Start. Touches that miss a control fall through to the
  desktop, so you can still use the screen. The host makes a virtual Xbox 360
  pad while the overlay is open (and removes it when you close it).
- **Speaker** (on by default) makes a virtual output called **kDesk-Phone**
  on the PC. Pick it in your sound settings (or per app) and that sound plays
  on the phone. Tap the button to turn it off.
- **Microphone** sends the phone's microphone to the PC as a virtual input
  called **kDesk-Phone-Mic**; pick it as the microphone in the app that needs
  it. Android asks for microphone permission the first time. If the speaker is
  on too, the phone cancels the echo.
- **Exit** disconnects and closes the app.

Audio needs `pactl` (package `pulseaudio-utils`) and works with PulseAudio or
PipeWire. It is sent uncompressed (about 1.5 Mbit/s), which is fine over USB
and Wi-Fi. The Flatpak runs `pactl` on the host through `flatpak-spawn`.

The gamepad is made through `/dev/uinput`, which the desktop portals can't do
for us. It needs write access once:

```sh
sudo install -Dm644 packaging/70-kdesk-uinput.rules /etc/udev/rules.d/70-kdesk-uinput.rules
echo uinput | sudo tee /etc/modules-load.d/uinput.conf
sudo modprobe uinput
sudo udevadm control --reload && sudo udevadm trigger /dev/uinput
```

Check with `test -w /dev/uinput && echo ok`. Without it the gamepad button is
dimmed and says why when tapped; everything else still works. (The Flatpak asks
for `--device=all` for this; remove it from the manifest if you'd rather not.)

## GUI

`kdesk` is a small GTK4 + libadwaita app around the same host code:

- **Start / Stop** with live status: waiting, approve the virtual screen,
  streaming (resolution, fps, bitrate).
- **Phone** row: finds your device over adb, sets up `adb reverse` for you
  (and again after a replug), and has an *Open on phone* button.
- **Settings**: encoder, touch input mode, bitrate, port. Saved to
  `~/.config/kdesk/settings`, applied on the next Start.
- **Tray icon** (StatusNotifierItem, so KDE and most other desktops).
  Closing the window hides it to the tray. If your desktop has no tray the
  close button quits instead.
- **Start at login** writes `~/.config/autostart/org.k1.kdesk.desktop`. That
  launches `kdesk --background`: no window, tray icon only, already waiting
  for the phone. The desktop's screen-share dialog only appears once the phone
  connects.
- Menu: *Forget saved screen permission* and *About*.

Build it (it needs the GTK4 and libadwaita development packages, so a plain
`cargo build` skips it):

```sh
# Debian / Ubuntu
sudo apt install libgtk-4-dev libadwaita-1-dev
# Arch
sudo pacman -S gtk4 libadwaita
# Fedora
sudo dnf install gtk4-devel libadwaita-devel

cargo build --release -p kdesk-gtk
./target/release/kdesk
```

To get it in your app launcher, install the binary and the desktop entry:

```sh
cargo install --path crates/kdesk-gtk      # puts `kdesk` in ~/.cargo/bin
install -Dm644 crates/kdesk-gtk/data/org.k1.kdesk.desktop \
  ~/.local/share/applications/org.k1.kdesk.desktop
# Launchers don't see the PATH from your shell rc, so give the full path:
sed -i "s|^Exec=.*|Exec=$HOME/.cargo/bin/kdesk|" ~/.local/share/applications/org.k1.kdesk.desktop
```

"Start at login" uses the path of the running binary, so install first, then
turn it on from the installed copy.

## Flatpak

```sh
sudo apt install flatpak-builder     # or your distro's equivalent
flatpak install flathub org.gnome.Platform//51 org.gnome.Sdk//51 \
  org.freedesktop.Sdk.Extension.rust-stable//26.08
./flatpak/build.sh
flatpak run org.k1.kdesk
```

Notes on the sandbox:

- **adb** runs on the host through `flatpak-spawn --host adb` (the sandbox can't
  see USB), so adb still has to be installed on your system.
- The virtual screen and touch go through the desktop portals, which work the
  same inside Flatpak.
- **Start at login** writes `~/.config/autostart/org.k1.kdesk.desktop` with
  `flatpak run org.k1.kdesk --background`.
- Encoding uses the runtime's VA-API (`vah264enc`), so it needs a GPU with
  VA-API. x264 isn't bundled yet; the manifest has the modules commented out
  if you want software encoding.

## Build

You need Rust, plus the GStreamer development packages and plugins.

Debian / Ubuntu:

```sh
sudo apt install libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-plugins-ugly \
  gstreamer1.0-pipewire
```

Arch:

```sh
sudo pacman -S gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
  gst-plugins-ugly gst-plugin-pipewire
```

Fedora (x264 comes from RPM Fusion):

```sh
sudo dnf install gstreamer1-devel gstreamer1-plugins-base-devel \
  gstreamer1-plugins-good gstreamer1-plugins-bad-free gstreamer1-plugins-ugly \
  gstreamer1-plugin-pipewire
```

Your desktop also needs a portal backend that can make virtual monitors:
`xdg-desktop-portal-kde` on Plasma 6 (the GNOME portal works too in recent
versions).

```sh
cargo build --release
./target/release/kdesk-host --help
```

`cargo build --no-default-features -p kdesk-host` builds without GStreamer
(everything except video encoding), which is handy for working on the rest.

## Run

1. On the Android device: enable **Developer options -> USB debugging**.
2. Plug it in and check `adb devices` shows it as `device`.
3. On the PC:

   ```sh
   adb reverse tcp:7420 tcp:7420
   ./target/release/kdesk-host
   ```

4. Open kDesk on the device. The desktop asks you to approve the virtual
   screen the first time; after that it appears and disappears with the
   connection.

Options:

| Flag | Meaning |
|------|---------|
| `-p, --port` | Port to listen on (default 7420, change the `adb reverse` to match) |
| `-b, --bitrate` | H.264 kbit/s (default 12000; USB has plenty of room, raise it for sharper text) |
| `-e, --encoder` | `auto`, `x264`, `va` (VA-API), `nv` (NVENC). `auto` prefers hardware |
| `--input` | `eis` (default): multitouch through the portal's libei channel, placed inside the virtual screen. `touch`: plain portal touch calls. `pointer`: single-finger mouse. `eis` falls back to `touch` if the compositor offers no matching touch region |
| `--no-rotate` | Don't turn the virtual screen when the phone rotates |
| `--forget` | Delete the saved portal permission |

Logging goes through `RUST_LOG` (e.g. `RUST_LOG=debug`).

## Testing with Waydroid

Waydroid is a fine way to iterate without a phone:

1. `waydroid session start`, then `waydroid status` for the container IP.
2. In Waydroid's settings enable Developer options and USB/ADB debugging.
3. `adb connect <waydroid-ip>:5555`, then `adb reverse tcp:7420 tcp:7420`.
4. Run `kdesk-host` and open the app inside Waydroid.

Clicking in the Waydroid window produces touch events, so this exercises the
whole touch path. It can't tell you anything about real USB latency, so plug in
a phone for that.

## Security note

The host only listens on `127.0.0.1`, but anything running as any user on your
machine can connect to that port and inject touch input into the virtual
screen while a session is open. If that matters to you, a per-run token in the
Hello message is the next thing to add.

## Layout

```
crates/kdesk-proto   wire protocol (shared types, encode/decode, tests)
crates/kdesk-gtk     GTK4 / libadwaita GUI (ui, backend, tray, autostart)
flatpak/             manifest, metainfo, icon, build.sh
packaging/           udev rule for /dev/uinput
crates/kdesk-host    adb.rs      detect the phone, set up the USB tunnel
                     gamepad.rs  virtual Xbox pad through /dev/uinput
                     display.rs  rotate the virtual monitor with the phone
                     eis.rs      touch through the portal's libei channel
                     portal.rs   virtual screen + touch via ashpd
                     capture.rs  PipeWire -> H.264 via GStreamer
                     server.rs   TCP server, backpressure, session lifecycle
                     config.rs   flags, saved portal permission
```
