//! Windows backend. Pointer and keys go through `SendInput`; keep-awake uses
//! `SetThreadExecutionState`. The Win32 declarations are written out by hand so there is
//! no binding-crate version to break.
//!
//! Notes: Windows marks synthetic input as "injected", which hooks and some
//! security software can see, and a non-elevated process cannot send input to an
//! elevated (administrator) window.

use poltergeist_core::{Button, Error, InputBackend, Key, PowerBackend, Result};

#[repr(C)]
#[derive(Clone, Copy)]
struct MouseInput {
    dx: i32,
    dy: i32,
    mouse_data: u32,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct KeybdInput {
    vk: u16,
    scan: u16,
    flags: u32,
    time: u32,
    extra: usize,
}

#[repr(C)]
#[derive(Clone, Copy)]
union InputUnion {
    mi: MouseInput,
    ki: KeybdInput,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Input {
    kind: u32,
    u: InputUnion,
}

#[link(name = "user32")]
extern "system" {
    fn SendInput(count: u32, inputs: *const Input, size: i32) -> u32;
}
#[link(name = "kernel32")]
extern "system" {
    fn SetThreadExecutionState(flags: u32) -> u32;
}

const INPUT_MOUSE: u32 = 0;
const INPUT_KEYBOARD: u32 = 1;
const MOUSEEVENTF_MOVE: u32 = 0x0001;
const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_RIGHTUP: u32 = 0x0010;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_MIDDLEUP: u32 = 0x0040;
const MOUSEEVENTF_WHEEL: u32 = 0x0800;
const MOUSEEVENTF_HWHEEL: u32 = 0x1000;
const MOUSEEVENTF_ABSOLUTE: u32 = 0x8000;
const KEYEVENTF_KEYUP: u32 = 0x0002;
const VK_SHIFT: u16 = 0x10;
const WHEEL_DELTA: i32 = 120;
const MAX_WHEEL_STEPS_PER_EVENT: i32 = 273;
const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;
const ES_DISPLAY_REQUIRED: u32 = 0x0000_0002;

fn mouse_data(flags: u32, dx: i32, dy: i32, data: u32) -> Input {
    Input {
        kind: INPUT_MOUSE,
        u: InputUnion {
            mi: MouseInput {
                dx,
                dy,
                mouse_data: data,
                flags,
                time: 0,
                extra: 0,
            },
        },
    }
}

fn mouse(flags: u32, dx: i32, dy: i32) -> Input {
    mouse_data(flags, dx, dy, 0)
}

fn virtual_key(key: Key) -> u16 {
    match key {
        Key::Enter => 0x0D,
        Key::Escape => 0x1B,
        Key::Tab => 0x09,
        Key::Space => 0x20,
        Key::Backspace => 0x08,
        Key::Delete => 0x2E,
        Key::ArrowUp => 0x26,
        Key::ArrowDown => 0x28,
        Key::ArrowLeft => 0x25,
        Key::ArrowRight => 0x27,
        Key::Home => 0x24,
        Key::End => 0x23,
        Key::PageUp => 0x21,
        Key::PageDown => 0x22,
        Key::Control => 0x11,
        Key::Shift => 0x10,
        Key::Alt => 0x12,
        Key::Super => 0x5B,
        Key::A => 0x41,
        Key::B => 0x42,
        Key::C => 0x43,
        Key::D => 0x44,
        Key::E => 0x45,
        Key::F => 0x46,
        Key::G => 0x47,
        Key::H => 0x48,
        Key::I => 0x49,
        Key::J => 0x4A,
        Key::K => 0x4B,
        Key::L => 0x4C,
        Key::M => 0x4D,
        Key::N => 0x4E,
        Key::O => 0x4F,
        Key::P => 0x50,
        Key::Q => 0x51,
        Key::R => 0x52,
        Key::S => 0x53,
        Key::T => 0x54,
        Key::U => 0x55,
        Key::V => 0x56,
        Key::W => 0x57,
        Key::X => 0x58,
        Key::Y => 0x59,
        Key::Z => 0x5A,
        Key::Digit0 => 0x30,
        Key::Digit1 => 0x31,
        Key::Digit2 => 0x32,
        Key::Digit3 => 0x33,
        Key::Digit4 => 0x34,
        Key::Digit5 => 0x35,
        Key::Digit6 => 0x36,
        Key::Digit7 => 0x37,
        Key::Digit8 => 0x38,
        Key::Digit9 => 0x39,
    }
}

fn send_wheel(flags: u32, steps: i32) -> Result<()> {
    let mut remaining = steps;

    while remaining != 0 {
        let chunk = remaining.clamp(-MAX_WHEEL_STEPS_PER_EVENT, MAX_WHEEL_STEPS_PER_EVENT);
        let delta = chunk * WHEEL_DELTA;
        send(&[mouse_data(flags, 0, 0, delta as u32)])?;
        remaining -= chunk;
    }

    Ok(())
}

fn key(vk: u16, up: bool) -> Input {
    let flags = if up { KEYEVENTF_KEYUP } else { 0 };
    Input {
        kind: INPUT_KEYBOARD,
        u: InputUnion {
            ki: KeybdInput {
                vk,
                scan: 0,
                flags,
                time: 0,
                extra: 0,
            },
        },
    }
}

fn send(inputs: &[Input]) -> Result<()> {
    // SAFETY: `inputs` is a valid slice of correctly laid out INPUT structs.
    let sent = unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<Input>() as i32,
        )
    };
    if sent as usize == inputs.len() {
        Ok(())
    } else {
        Err(Error::Backend(
            "Windows refused the input (the target window may be running as administrator)".into(),
        ))
    }
}

/// Moves the pointer and clicks with `SendInput`. Coordinates are normalized to the
/// primary monitor.
pub struct WindowsInput;

impl WindowsInput {
    pub fn new() -> Result<Self> {
        Ok(Self)
    }
}

impl InputBackend for WindowsInput {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        let ax = (x.clamp(0.0, 1.0) * 65535.0) as i32;
        let ay = (y.clamp(0.0, 1.0) * 65535.0) as i32;
        send(&[mouse(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, ax, ay)])
    }

    fn press(&mut self, button: Button) -> Result<()> {
        let f = match button {
            Button::Left => MOUSEEVENTF_LEFTDOWN,
            Button::Right => MOUSEEVENTF_RIGHTDOWN,
            Button::Middle => MOUSEEVENTF_MIDDLEDOWN,
        };
        send(&[mouse(f, 0, 0)])
    }

    fn release(&mut self, button: Button) -> Result<()> {
        let f = match button {
            Button::Left => MOUSEEVENTF_LEFTUP,
            Button::Right => MOUSEEVENTF_RIGHTUP,
            Button::Middle => MOUSEEVENTF_MIDDLEUP,
        };
        send(&[mouse(f, 0, 0)])
    }

    fn scroll(&mut self, horizontal: i32, vertical: i32) -> Result<()> {
        if vertical != 0 {
            send_wheel(MOUSEEVENTF_WHEEL, vertical)?;
        }
        if horizontal != 0 {
            send_wheel(MOUSEEVENTF_HWHEEL, horizontal)?;
        }
        Ok(())
    }

    fn key_down(&mut self, key_code: Key) -> Result<()> {
        send(&[key(virtual_key(key_code), false)])
    }

    fn key_up(&mut self, key_code: Key) -> Result<()> {
        send(&[key(virtual_key(key_code), true)])
    }

    fn tap_idle_key(&mut self) -> Result<()> {
        self.tap_key(Key::Shift)
    }
}

/// Keep-awake. The execution state belongs to the calling thread, and the engine takes
/// and drops it on its own thread, so this works as written.
#[derive(Default)]
pub struct WindowsPower;

impl PowerBackend for WindowsPower {
    fn inhibit(&mut self) -> Result<()> {
        // SAFETY: plain Win32 call with flag constants.
        let prev = unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
        if prev == 0 {
            Err(Error::Backend("SetThreadExecutionState failed".into()))
        } else {
            Ok(())
        }
    }

    fn release(&mut self) -> Result<()> {
        // SAFETY: as above.
        let prev = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        if prev == 0 {
            Err(Error::Backend(
                "SetThreadExecutionState failed while releasing keep-awake".into(),
            ))
        } else {
            Ok(())
        }
    }
}
