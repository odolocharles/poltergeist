use evdev::{
    uinput::{VirtualDevice, VirtualDeviceBuilder},
    AbsInfo, AbsoluteAxisType, AttributeSet, EventType, InputEvent, Key, PropType,
    RelativeAxisType, UinputAbsSetup,
};
use poltergeist_core::{Button, Error, InputBackend, Key as ActionKey, PowerBackend, Result};
use std::process::{Child, Command, Stdio};

const ABS_MAX: i32 = 32767;

fn be<E: std::fmt::Display>(e: E) -> Error {
    Error::Backend(e.to_string())
}

/// A virtual absolute pointer (like a USB tablet, the same kind virtual machines
/// use) created through /dev/uinput. Events enter the kernel input stack exactly
/// like hardware events, so X11, Wayland compositors and the console all see a
/// normal pointer with real press/release events. No network is involved.
/// Needs access to /dev/uinput (see packaging/linux/setup-uinput.sh).
pub struct UinputInput {
    dev: VirtualDevice,
}

impl UinputInput {
    pub fn new() -> Result<Self> {
        let mut keys = AttributeSet::<Key>::new();
        keys.insert(Key::BTN_LEFT);
        keys.insert(Key::BTN_RIGHT);
        keys.insert(Key::BTN_MIDDLE);

        for key in [
            Key::KEY_ENTER,
            Key::KEY_ESC,
            Key::KEY_TAB,
            Key::KEY_SPACE,
            Key::KEY_BACKSPACE,
            Key::KEY_DELETE,
            Key::KEY_UP,
            Key::KEY_DOWN,
            Key::KEY_LEFT,
            Key::KEY_RIGHT,
            Key::KEY_HOME,
            Key::KEY_END,
            Key::KEY_PAGEUP,
            Key::KEY_PAGEDOWN,
            Key::KEY_LEFTCTRL,
            Key::KEY_LEFTSHIFT,
            Key::KEY_LEFTALT,
            Key::KEY_LEFTMETA,
            Key::KEY_A,
            Key::KEY_B,
            Key::KEY_C,
            Key::KEY_D,
            Key::KEY_E,
            Key::KEY_F,
            Key::KEY_G,
            Key::KEY_H,
            Key::KEY_I,
            Key::KEY_J,
            Key::KEY_K,
            Key::KEY_L,
            Key::KEY_M,
            Key::KEY_N,
            Key::KEY_O,
            Key::KEY_P,
            Key::KEY_Q,
            Key::KEY_R,
            Key::KEY_S,
            Key::KEY_T,
            Key::KEY_U,
            Key::KEY_V,
            Key::KEY_W,
            Key::KEY_X,
            Key::KEY_Y,
            Key::KEY_Z,
            Key::KEY_0,
            Key::KEY_1,
            Key::KEY_2,
            Key::KEY_3,
            Key::KEY_4,
            Key::KEY_5,
            Key::KEY_6,
            Key::KEY_7,
            Key::KEY_8,
            Key::KEY_9,
        ] {
            keys.insert(key);
        }

        let mut properties = AttributeSet::<PropType>::new();
        properties.insert(PropType::POINTER);

        let mut rel = AttributeSet::<RelativeAxisType>::new();
        rel.insert(RelativeAxisType::REL_X);
        rel.insert(RelativeAxisType::REL_Y);
        rel.insert(RelativeAxisType::REL_WHEEL);
        rel.insert(RelativeAxisType::REL_HWHEEL);
        let x = UinputAbsSetup::new(
            AbsoluteAxisType::ABS_X,
            AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0),
        );
        let y = UinputAbsSetup::new(
            AbsoluteAxisType::ABS_Y,
            AbsInfo::new(0, 0, ABS_MAX, 0, 0, 0),
        );

        let dev = VirtualDeviceBuilder::new()
            .map_err(|e| {
                Error::Backend(format!(
                    "cannot open /dev/uinput ({e}). Run packaging/linux/setup-uinput.sh or use root"
                ))
            })?
            .name("Poltergeist Virtual Pointer")
            .with_properties(&properties)
            .map_err(be)?
            .with_keys(&keys)
            .map_err(be)?
            .with_relative_axes(&rel)
            .map_err(be)?
            .with_absolute_axis(&x)
            .map_err(be)?
            .with_absolute_axis(&y)
            .map_err(be)?
            .build()
            .map_err(be)?;
        std::thread::sleep(std::time::Duration::from_millis(500)); // let the system register it
        Ok(Self { dev })
    }

    fn key(&mut self, key: Key, value: i32) -> Result<()> {
        self.dev
            .emit(&[InputEvent::new(EventType::KEY, key.code(), value)])
            .map_err(be)
    }
}

fn evdev_key(key: ActionKey) -> Key {
    match key {
        ActionKey::Enter => Key::KEY_ENTER,
        ActionKey::Escape => Key::KEY_ESC,
        ActionKey::Tab => Key::KEY_TAB,
        ActionKey::Space => Key::KEY_SPACE,
        ActionKey::Backspace => Key::KEY_BACKSPACE,
        ActionKey::Delete => Key::KEY_DELETE,
        ActionKey::ArrowUp => Key::KEY_UP,
        ActionKey::ArrowDown => Key::KEY_DOWN,
        ActionKey::ArrowLeft => Key::KEY_LEFT,
        ActionKey::ArrowRight => Key::KEY_RIGHT,
        ActionKey::Home => Key::KEY_HOME,
        ActionKey::End => Key::KEY_END,
        ActionKey::PageUp => Key::KEY_PAGEUP,
        ActionKey::PageDown => Key::KEY_PAGEDOWN,
        ActionKey::Control => Key::KEY_LEFTCTRL,
        ActionKey::Shift => Key::KEY_LEFTSHIFT,
        ActionKey::Alt => Key::KEY_LEFTALT,
        ActionKey::Super => Key::KEY_LEFTMETA,
        ActionKey::A => Key::KEY_A,
        ActionKey::B => Key::KEY_B,
        ActionKey::C => Key::KEY_C,
        ActionKey::D => Key::KEY_D,
        ActionKey::E => Key::KEY_E,
        ActionKey::F => Key::KEY_F,
        ActionKey::G => Key::KEY_G,
        ActionKey::H => Key::KEY_H,
        ActionKey::I => Key::KEY_I,
        ActionKey::J => Key::KEY_J,
        ActionKey::K => Key::KEY_K,
        ActionKey::L => Key::KEY_L,
        ActionKey::M => Key::KEY_M,
        ActionKey::N => Key::KEY_N,
        ActionKey::O => Key::KEY_O,
        ActionKey::P => Key::KEY_P,
        ActionKey::Q => Key::KEY_Q,
        ActionKey::R => Key::KEY_R,
        ActionKey::S => Key::KEY_S,
        ActionKey::T => Key::KEY_T,
        ActionKey::U => Key::KEY_U,
        ActionKey::V => Key::KEY_V,
        ActionKey::W => Key::KEY_W,
        ActionKey::X => Key::KEY_X,
        ActionKey::Y => Key::KEY_Y,
        ActionKey::Z => Key::KEY_Z,
        ActionKey::Digit0 => Key::KEY_0,
        ActionKey::Digit1 => Key::KEY_1,
        ActionKey::Digit2 => Key::KEY_2,
        ActionKey::Digit3 => Key::KEY_3,
        ActionKey::Digit4 => Key::KEY_4,
        ActionKey::Digit5 => Key::KEY_5,
        ActionKey::Digit6 => Key::KEY_6,
        ActionKey::Digit7 => Key::KEY_7,
        ActionKey::Digit8 => Key::KEY_8,
        ActionKey::Digit9 => Key::KEY_9,
    }
}

fn btn(b: Button) -> Key {
    match b {
        Button::Left => Key::BTN_LEFT,
        Button::Right => Key::BTN_RIGHT,
        Button::Middle => Key::BTN_MIDDLE,
    }
}

impl InputBackend for UinputInput {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        let ax = (x.clamp(0.0, 1.0) * ABS_MAX as f32) as i32;
        let ay = (y.clamp(0.0, 1.0) * ABS_MAX as f32) as i32;
        self.dev
            .emit(&[
                InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_X.0, ax),
                InputEvent::new(EventType::ABSOLUTE, AbsoluteAxisType::ABS_Y.0, ay),
            ])
            .map_err(be)
    }

    fn move_relative(&mut self, dx: i32, dy: i32) -> Result<()> {
        let mut events = Vec::with_capacity(2);

        if dx != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_X.0,
                dx,
            ));
        }

        if dy != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_Y.0,
                dy,
            ));
        }

        if events.is_empty() {
            return Ok(());
        }

        self.dev.emit(&events).map_err(be)
    }

    fn press(&mut self, button: Button) -> Result<()> {
        self.key(btn(button), 1)
    }

    fn release(&mut self, button: Button) -> Result<()> {
        self.key(btn(button), 0)
    }

    fn scroll(&mut self, horizontal: i32, vertical: i32) -> Result<()> {
        let mut events = Vec::with_capacity(2);

        if vertical != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_WHEEL.0,
                vertical,
            ));
        }

        if horizontal != 0 {
            events.push(InputEvent::new(
                EventType::RELATIVE,
                RelativeAxisType::REL_HWHEEL.0,
                horizontal,
            ));
        }

        if events.is_empty() {
            return Ok(());
        }

        self.dev.emit(&events).map_err(be)
    }

    fn key_down(&mut self, key: ActionKey) -> Result<()> {
        self.key(evdev_key(key), 1)
    }

    fn key_up(&mut self, key: ActionKey) -> Result<()> {
        self.key(evdev_key(key), 0)
    }

    fn tap_idle_key(&mut self) -> Result<()> {
        self.tap_key(ActionKey::Shift)
    }
}

/// Holds a systemd-logind inhibitor lock by keeping `systemd-inhibit` running.
/// Fully local. A D-Bus implementation can replace this later.
#[derive(Default)]
pub struct SystemdInhibit {
    child: Option<Child>,
}

impl PowerBackend for SystemdInhibit {
    fn inhibit(&mut self) -> Result<()> {
        if let Some(child) = self.child.as_mut() {
            match child.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(status)) => {
                    self.child = None;
                    eprintln!("poltergeist: previous systemd-inhibit process exited: {status}");
                }
                Err(e) => {
                    return Err(Error::Backend(format!(
                        "cannot check systemd-inhibit process: {e}"
                    )));
                }
            }
        }

        let mut child = Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=Poltergeist",
                "--why=Keep the machine awake",
                "--mode=block",
                "sleep",
                "infinity",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::Backend(format!("systemd-inhibit not available: {e}")))?;

        // Give systemd-inhibit a moment to report immediate startup failures.
        std::thread::sleep(std::time::Duration::from_millis(50));

        match child.try_wait() {
            Ok(None) => {
                self.child = Some(child);
                Ok(())
            }
            Ok(Some(status)) => Err(Error::Backend(format!(
                "systemd-inhibit exited during startup: {status}"
            ))),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(Error::Backend(format!(
                    "cannot verify systemd-inhibit startup: {e}"
                )))
            }
        }
    }

    fn release(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) => {}
                Err(e) => {
                    self.child = Some(child);
                    return Err(Error::Backend(format!(
                        "cannot check systemd-inhibit before release: {e}"
                    )));
                }
            }

            if let Err(e) = child.kill() {
                // The process may have exited between try_wait and kill.
                match child.try_wait() {
                    Ok(Some(_)) => return Ok(()),
                    _ => {
                        self.child = Some(child);
                        return Err(Error::Backend(format!("cannot stop systemd-inhibit: {e}")));
                    }
                }
            }

            if let Err(e) = child.wait() {
                self.child = Some(child);
                return Err(Error::Backend(format!(
                    "cannot wait for systemd-inhibit shutdown: {e}"
                )));
            }
        }

        Ok(())
    }
}

impl Drop for SystemdInhibit {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
