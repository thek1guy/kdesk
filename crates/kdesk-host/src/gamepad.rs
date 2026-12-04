//! A virtual Xbox-style gamepad, made through `/dev/uinput`.
//!
//! The desktop portals (and libei) can inject touch, mouse and keyboard but
//! not gamepads, so this goes to the kernel directly. It needs write access to
//! `/dev/uinput`; see `packaging/70-kdesk-uinput.rules`.
//!
//! The pad poses as a wired Xbox 360 controller (same name and USB ids, same
//! axis layout as the kernel's `xpad` driver), which games, SDL and Steam all
//! already have mappings for.

use anyhow::{Context, Result};
use evdev::{
    uinput::VirtualDevice, AbsInfo, AbsoluteAxisCode, AttributeSet, BusType, EventType, InputEvent,
    InputId, KeyCode, UinputAbsSetup,
};
use kdesk_proto::{pad, GamepadState};
use std::fs::OpenOptions;
use tracing::info;

const UINPUT: &str = "/dev/uinput";

/// Can we make a virtual pad here? (Is `/dev/uinput` writable?)
pub fn available() -> bool {
    OpenOptions::new().write(true).open(UINPUT).is_ok()
}

/// (our button bit, the evdev key it becomes)
const BUTTONS: [(u32, KeyCode); 11] = [
    (pad::A, KeyCode::BTN_SOUTH),
    (pad::B, KeyCode::BTN_EAST),
    (pad::X, KeyCode::BTN_NORTH),
    (pad::Y, KeyCode::BTN_WEST),
    (pad::LB, KeyCode::BTN_TL),
    (pad::RB, KeyCode::BTN_TR),
    (pad::BACK, KeyCode::BTN_SELECT),
    (pad::START, KeyCode::BTN_START),
    (pad::GUIDE, KeyCode::BTN_MODE),
    (pad::L3, KeyCode::BTN_THUMBL),
    (pad::R3, KeyCode::BTN_THUMBR),
];

/// One evdev event: (type, code, value).
pub type Ev = (u16, u16, i32);

fn hat(state: &GamepadState) -> (i32, i32) {
    let b = state.buttons;
    let x = (b & pad::DPAD_RIGHT != 0) as i32 - (b & pad::DPAD_LEFT != 0) as i32;
    let y = (b & pad::DPAD_DOWN != 0) as i32 - (b & pad::DPAD_UP != 0) as i32;
    (x, y)
}

/// The events that take the pad from `prev` to `next`. Only what changed.
pub fn diff(prev: &GamepadState, next: &GamepadState) -> Vec<Ev> {
    let mut out = Vec::new();
    for (bit, key) in BUTTONS {
        let (was, is) = (prev.buttons & bit != 0, next.buttons & bit != 0);
        if was != is {
            out.push((EventType::KEY.0, key.code(), is as i32));
        }
    }
    let abs = |axis: AbsoluteAxisCode| axis.0;
    let (ph, nh) = (hat(prev), hat(next));
    if ph.0 != nh.0 {
        out.push((EventType::ABSOLUTE.0, abs(AbsoluteAxisCode::ABS_HAT0X), nh.0));
    }
    if ph.1 != nh.1 {
        out.push((EventType::ABSOLUTE.0, abs(AbsoluteAxisCode::ABS_HAT0Y), nh.1));
    }
    let axes: [(AbsoluteAxisCode, i32, i32); 6] = [
        (AbsoluteAxisCode::ABS_X, prev.lx as i32, next.lx as i32),
        (AbsoluteAxisCode::ABS_Y, prev.ly as i32, next.ly as i32),
        (AbsoluteAxisCode::ABS_RX, prev.rx as i32, next.rx as i32),
        (AbsoluteAxisCode::ABS_RY, prev.ry as i32, next.ry as i32),
        (AbsoluteAxisCode::ABS_Z, prev.lt as i32, next.lt as i32),
        (AbsoluteAxisCode::ABS_RZ, prev.rt as i32, next.rt as i32),
    ];
    for (axis, was, is) in axes {
        if was != is {
            out.push((EventType::ABSOLUTE.0, abs(axis), is));
        }
    }
    out
}

pub struct VirtualPad {
    dev: VirtualDevice,
    state: GamepadState,
}

impl VirtualPad {
    pub fn create() -> Result<Self> {
        let mut keys = AttributeSet::<KeyCode>::new();
        for (_, key) in BUTTONS {
            keys.insert(key);
        }
        let stick = AbsInfo::new(0, -32768, 32767, 16, 128, 0);
        let trigger = AbsInfo::new(0, 0, 255, 0, 0, 0);
        let hat = AbsInfo::new(0, -1, 1, 0, 0, 0);

        let mut builder = VirtualDevice::builder()
            .with_context(|| format!("opening {UINPUT} (see packaging/70-kdesk-uinput.rules)"))?
            .name("Microsoft X-Box 360 pad")
            .input_id(InputId::new(BusType::BUS_USB, 0x045e, 0x028e, 0x0110))
            .with_keys(&keys)?;
        for (axis, info) in [
            (AbsoluteAxisCode::ABS_X, stick),
            (AbsoluteAxisCode::ABS_Y, stick),
            (AbsoluteAxisCode::ABS_RX, stick),
            (AbsoluteAxisCode::ABS_RY, stick),
            (AbsoluteAxisCode::ABS_Z, trigger),
            (AbsoluteAxisCode::ABS_RZ, trigger),
            (AbsoluteAxisCode::ABS_HAT0X, hat),
            (AbsoluteAxisCode::ABS_HAT0Y, hat),
        ] {
            builder = builder.with_absolute_axis(&UinputAbsSetup::new(axis, info))?;
        }
        let dev = builder.build().context("creating the virtual gamepad")?;
        info!("virtual gamepad created");
        Ok(Self {
            dev,
            state: GamepadState::default(),
        })
    }

    pub fn update(&mut self, next: GamepadState) -> Result<()> {
        let events: Vec<InputEvent> = diff(&self.state, &next)
            .into_iter()
            .map(|(t, c, v)| InputEvent::new(t, c, v))
            .collect();
        self.state = next;
        if !events.is_empty() {
            self.dev.emit(&events)?;
        }
        Ok(())
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        // Lift everything first so no game is left holding a button, then the
        // device itself disappears with the struct.
        let _ = self.update(GamepadState::default());
        info!("virtual gamepad removed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode, v: i32) -> Ev {
        (EventType::KEY.0, code.code(), v)
    }
    fn abs(axis: AbsoluteAxisCode, v: i32) -> Ev {
        (EventType::ABSOLUTE.0, axis.0, v)
    }

    #[test]
    fn nothing_changed_nothing_sent() {
        let s = GamepadState { buttons: pad::A, lx: 5, ..Default::default() };
        assert!(diff(&s, &s).is_empty());
    }

    #[test]
    fn button_press_and_release() {
        let idle = GamepadState::default();
        let a = GamepadState { buttons: pad::A | pad::LB, ..idle };
        assert_eq!(
            diff(&idle, &a),
            vec![key(KeyCode::BTN_SOUTH, 1), key(KeyCode::BTN_TL, 1)]
        );
        assert_eq!(diff(&a, &idle), vec![key(KeyCode::BTN_SOUTH, 0), key(KeyCode::BTN_TL, 0)]);
    }

    #[test]
    fn dpad_is_a_hat_not_buttons() {
        let idle = GamepadState::default();
        let up_right = GamepadState { buttons: pad::DPAD_UP | pad::DPAD_RIGHT, ..idle };
        assert_eq!(
            diff(&idle, &up_right),
            vec![abs(AbsoluteAxisCode::ABS_HAT0X, 1), abs(AbsoluteAxisCode::ABS_HAT0Y, -1)]
        );
        // opposite directions cancel
        let both = GamepadState { buttons: pad::DPAD_LEFT | pad::DPAD_RIGHT, ..idle };
        assert!(diff(&idle, &both).is_empty());
        let down = GamepadState { buttons: pad::DPAD_DOWN, ..idle };
        assert_eq!(diff(&idle, &down), vec![abs(AbsoluteAxisCode::ABS_HAT0Y, 1)]);
    }

    #[test]
    fn sticks_and_triggers_send_only_what_moved() {
        let idle = GamepadState::default();
        let moved = GamepadState { lx: -32768, ry: 1000, rt: 255, ..idle };
        assert_eq!(
            diff(&idle, &moved),
            vec![
                abs(AbsoluteAxisCode::ABS_X, -32768),
                abs(AbsoluteAxisCode::ABS_RY, 1000),
                abs(AbsoluteAxisCode::ABS_RZ, 255),
            ]
        );
    }

    #[test]
    fn all_bits_have_a_key() {
        // every non-dpad button bit is mapped exactly once
        let mapped: u32 = BUTTONS.iter().fold(0, |m, (b, _)| m | b);
        let expect = pad::A | pad::B | pad::X | pad::Y | pad::LB | pad::RB | pad::BACK
            | pad::START | pad::GUIDE | pad::L3 | pad::R3;
        assert_eq!(mapped, expect);
    }
}
