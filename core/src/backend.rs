use crate::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Left,
    Right,
    Middle,
}

/// Common keyboard keys supported by the native input backends.
/// Delete means forward-delete; Backspace means delete-before-cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Key {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
    Delete,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Home,
    End,
    PageUp,
    PageDown,
    Control,
    Shift,
    Alt,
    Super,
}

/// Moves the pointer and presses buttons. One implementation per platform.
/// Positions are normalized: (0.0, 0.0) is the top-left of the screen and
/// (1.0, 1.0) the bottom-right, so the same config works at any resolution.
pub trait InputBackend {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()>;

    /// Move the pointer by relative device units.
    /// Backends that cannot provide relative movement may reject this operation.
    fn move_relative(&mut self, _dx: i32, _dy: i32) -> Result<()> {
        Err(crate::Error::Backend(
            "relative pointer movement is not supported by this backend".into(),
        ))
    }

    fn press(&mut self, button: Button) -> Result<()>;
    fn release(&mut self, button: Button) -> Result<()>;

    /// Scroll by logical wheel steps. Positive horizontal is right;
    /// positive vertical is up. Each unit represents one standard wheel step.
    fn scroll(&mut self, _horizontal: i32, _vertical: i32) -> Result<()> {
        Err(crate::Error::Backend(
            "scrolling is not implemented by this input backend".into(),
        ))
    }

    /// Press and hold a key. A successful call must be paired with key_up.
    fn key_down(&mut self, _key: Key) -> Result<()> {
        Err(crate::Error::Backend(
            "keyboard input is not implemented by this input backend".into(),
        ))
    }

    /// Release a previously pressed key.
    fn key_up(&mut self, _key: Key) -> Result<()> {
        Err(crate::Error::Backend(
            "keyboard input is not implemented by this input backend".into(),
        ))
    }

    /// Press and release one key, attempting key-up even if key-down fails.
    fn tap_key(&mut self, key: Key) -> Result<()> {
        let down = self.key_down(key);
        let up = self.key_up(key);

        match (down, up) {
            (Err(error), _) => Err(error),
            (Ok(()), result) => result,
        }
    }

    /// Harmless key tap that resets idle timers ignoring the mouse.
    fn tap_idle_key(&mut self) -> Result<()>;
}

/// Prevents sleep / screen blanking while held.
pub trait PowerBackend {
    fn inhibit(&mut self) -> Result<()>;
    fn release(&mut self) -> Result<()>;
}
