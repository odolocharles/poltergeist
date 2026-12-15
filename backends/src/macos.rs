//! macOS backend. The pointer and keys go through CoreGraphics events; keep-awake uses
//! the system's own `caffeinate` tool. The C declarations are written out by hand, so
//! there is no binding crate to break.
//!
//! macOS only delivers synthetic events to apps that have the Accessibility
//! permission (System Settings, Privacy & Security, Accessibility).

use poltergeist_core::{Button, Error, InputBackend, Key, PowerBackend, Result};
use std::{
    ffi::c_void,
    process::{Child, Command, Stdio},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

type CGEventRef = *mut c_void;

#[cfg_attr(target_os = "macos", link(name = "CoreGraphics", kind = "framework"))]
extern "C" {
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        kind: u32,
        pos: CGPoint,
        button: u32,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> CGEventRef;
    fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CGEventRef);
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
}
#[cfg_attr(target_os = "macos", link(name = "CoreFoundation", kind = "framework"))]
extern "C" {
    fn CFRelease(cf: *const c_void);
}
#[cfg_attr(
    target_os = "macos",
    link(name = "ApplicationServices", kind = "framework")
)]
extern "C" {
    fn AXIsProcessTrusted() -> bool;
}

const HID_TAP: u32 = 0; // kCGHIDEventTap: events enter at the hardware level
const MOUSE_MOVED: u32 = 5;
const CLICK_STATE_FIELD: u32 = 1; // kCGMouseEventClickState
const SCROLL_UNIT_LINE: u32 = 1;

fn post(event: CGEventRef) -> Result<()> {
    if event.is_null() {
        return Err(Error::Backend(
            "macOS could not create the input event".into(),
        ));
    }
    // SAFETY: `event` is a valid, owned CGEvent; it is released right after posting.
    unsafe {
        CGEventPost(HID_TAP, event);
        CFRelease(event as *const c_void);
    }
    Ok(())
}

/// Pointer and keys via CoreGraphics. Coordinates are normalized to the main display.
pub struct MacInput {
    pos: (f32, f32),
}

impl MacInput {
    pub fn new() -> Result<Self> {
        // SAFETY: plain query with no arguments.
        if !unsafe { AXIsProcessTrusted() } {
            // Take the user straight to the right settings page.
            let _ = Command::new("open")
                .arg(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                )
                .spawn();
            return Err(Error::Backend(
                "grant Poltergeist the Accessibility permission (System Settings, Privacy & Security), then press Start again"
                    .into(),
            ));
        }
        Ok(Self { pos: (0.5, 0.5) })
    }

    fn point(&self) -> CGPoint {
        // SAFETY: plain queries; bounds are in points, which is what events use.
        let b = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        CGPoint {
            x: b.origin.x + self.pos.0.clamp(0.0, 1.0) as f64 * (b.size.width - 1.0).max(0.0),
            y: b.origin.y + self.pos.1.clamp(0.0, 1.0) as f64 * (b.size.height - 1.0).max(0.0),
        }
    }

    fn key_event(&self, key: Key, down: bool) -> Result<()> {
        let code = match key {
            Key::Enter => 0x24,
            Key::Escape => 0x35,
            Key::Tab => 0x30,
            Key::Space => 0x31,
            Key::Backspace => 0x33,
            Key::Delete => 0x75,
            Key::ArrowUp => 0x7E,
            Key::ArrowDown => 0x7D,
            Key::ArrowLeft => 0x7B,
            Key::ArrowRight => 0x7C,
            Key::Home => 0x73,
            Key::End => 0x77,
            Key::PageUp => 0x74,
            Key::PageDown => 0x79,
            Key::Control => 0x3B,
            Key::Shift => 0x38,
            Key::Alt => 0x3A,
            Key::Super => 0x37,
            Key::A => 0x00,
            Key::B => 0x0B,
            Key::C => 0x08,
            Key::D => 0x02,
            Key::E => 0x0E,
            Key::F => 0x03,
            Key::G => 0x05,
            Key::H => 0x04,
            Key::I => 0x22,
            Key::J => 0x26,
            Key::K => 0x28,
            Key::L => 0x25,
            Key::M => 0x2E,
            Key::N => 0x2D,
            Key::O => 0x1F,
            Key::P => 0x23,
            Key::Q => 0x0C,
            Key::R => 0x0F,
            Key::S => 0x01,
            Key::T => 0x11,
            Key::U => 0x20,
            Key::V => 0x09,
            Key::W => 0x0D,
            Key::X => 0x07,
            Key::Y => 0x10,
            Key::Z => 0x06,
            Key::Digit0 => 0x1D,
            Key::Digit1 => 0x12,
            Key::Digit2 => 0x13,
            Key::Digit3 => 0x14,
            Key::Digit4 => 0x15,
            Key::Digit5 => 0x17,
            Key::Digit6 => 0x16,
            Key::Digit7 => 0x1A,
            Key::Digit8 => 0x1C,
            Key::Digit9 => 0x19,
        };

        // SAFETY: null source is permitted; post checks and releases the event.
        post(unsafe { CGEventCreateKeyboardEvent(std::ptr::null(), code, down) })
    }

    fn button_event(&self, button: Button, down: bool) -> Result<()> {
        let (kind, idx) = match (button, down) {
            (Button::Left, true) => (1, 0),
            (Button::Left, false) => (2, 0),
            (Button::Right, true) => (3, 1),
            (Button::Right, false) => (4, 1),
            (Button::Middle, true) => (25, 2),
            (Button::Middle, false) => (26, 2),
        };
        // SAFETY: null source is allowed; the event is checked and released in `post`.
        let ev = unsafe { CGEventCreateMouseEvent(std::ptr::null(), kind, self.point(), idx) };
        if !ev.is_null() {
            // SAFETY: `ev` is non-null and valid.
            unsafe { CGEventSetIntegerValueField(ev, CLICK_STATE_FIELD, 1) };
        }
        post(ev)
    }
}

impl InputBackend for MacInput {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        self.pos = (x, y);
        // SAFETY: as in `button_event`.
        post(unsafe { CGEventCreateMouseEvent(std::ptr::null(), MOUSE_MOVED, self.point(), 0) })
    }

    fn press(&mut self, button: Button) -> Result<()> {
        self.button_event(button, true)
    }

    fn release(&mut self, button: Button) -> Result<()> {
        self.button_event(button, false)
    }

    fn scroll(&mut self, horizontal: i32, vertical: i32) -> Result<()> {
        if horizontal == 0 && vertical == 0 {
            return Ok(());
        }

        // CoreGraphics uses wheel1 for vertical and wheel2 for horizontal.
        // Positive values follow the shared contract: up and right.
        // SAFETY: null source is permitted; post checks and releases the event.
        post(unsafe {
            CGEventCreateScrollWheelEvent(
                std::ptr::null(),
                SCROLL_UNIT_LINE,
                2,
                vertical,
                horizontal,
                0,
            )
        })
    }

    fn key_down(&mut self, key: Key) -> Result<()> {
        self.key_event(key, true)
    }

    fn key_up(&mut self, key: Key) -> Result<()> {
        self.key_event(key, false)
    }

    fn tap_idle_key(&mut self) -> Result<()> {
        self.tap_key(Key::Shift)
    }
}

/// Keep-awake by running the system's `caffeinate` tool for as long as it is wanted.
#[derive(Default)]
pub struct MacPower {
    child: Option<Child>,
}

impl PowerBackend for MacPower {
    fn inhibit(&mut self) -> Result<()> {
        if self.child.is_some() {
            return Ok(());
        }
        let child = Command::new("caffeinate")
            .args(["-d", "-i"]) // no display sleep, no idle sleep
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| Error::Backend(format!("caffeinate not available: {e}")))?;
        self.child = Some(child);
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        Ok(())
    }
}

impl Drop for MacPower {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
