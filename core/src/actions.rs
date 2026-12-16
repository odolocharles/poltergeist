use crate::{Button, Error, InputBackend, Key, Result, ScrollConfig, ScrollMode};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HeldInput {
    Button(Button),
    Key(Key),
}

/// Executes real input through the selected native OS input backend.
///
/// Coordinates are normalized: (0, 0) is the top-left and (1, 1) is
/// the bottom-right. This type does not draw or simulate a GUI cursor.
pub struct ActionExecutor {
    input: Box<dyn InputBackend + Send>,
    stop: Arc<AtomicBool>,
    held: Vec<HeldInput>,
    cursor_position: Option<(f32, f32)>,
    finished: bool,
}

impl ActionExecutor {
    pub fn new(input: Box<dyn InputBackend + Send>, stop: Arc<AtomicBool>) -> Self {
        Self {
            input,
            stop,
            held: Vec::new(),
            cursor_position: None,
            finished: false,
        }
    }

    /// Last position successfully sent to the native input backend.
    /// None means this executor has not successfully moved the pointer yet.
    pub fn cursor_position(&self) -> Option<(f32, f32)> {
        self.cursor_position
    }

    fn check_active(&self) -> Result<()> {
        if self.finished {
            return Err(Error::Backend("action executor is finished".into()));
        }
        if self.stop.load(Ordering::Acquire) {
            return Err(Error::Backend("action execution cancelled".into()));
        }
        Ok(())
    }

    fn contains(&self, item: HeldInput) -> bool {
        self.held.contains(&item)
    }

    pub fn move_cursor_to(&mut self, x: f32, y: f32) -> Result<()> {
        self.check_active()?;

        if !x.is_finite()
            || !y.is_finite()
            || !(0.0..=1.0).contains(&x)
            || !(0.0..=1.0).contains(&y)
        {
            return Err(Error::Backend(
                "cursor coordinates must be finite normalized values from 0 to 1".into(),
            ));
        }

        self.input.move_to(x, y)?;
        self.cursor_position = Some((x, y));
        Ok(())
    }

    /// Replay a recorded relative pointer movement.
    pub fn move_cursor_by(&mut self, dx: i32, dy: i32) -> Result<()> {
        self.check_active()?;
        self.input.move_relative(dx, dy)
    }

    /// Send raw horizontal and vertical wheel steps to the native backend.
    pub fn scroll(&mut self, horizontal: i32, vertical: i32) -> Result<()> {
        self.check_active()?;
        self.input.scroll(horizontal, vertical)
    }

    /// Execute one configured scroll action.
    ///
    /// In wheel mode, the requested direction is multiplied by the configured
    /// wheel-step amount and multiplier. In page mode, vertical movement uses
    /// actual PageUp/PageDown key presses. Horizontal movement remains wheel-based.
    pub fn scroll_configured(
        &mut self,
        config: &ScrollConfig,
        horizontal: i32,
        vertical: i32,
    ) -> Result<()> {
        self.check_active()?;

        let scale = config.wheel_steps_per_action as f64 * config.multiplier as f64;

        let horizontal = if config.horizontal_enabled {
            scaled_scroll_component(horizontal, scale)
        } else {
            0
        };

        match config.mode {
            ScrollMode::Wheel => {
                let vertical = scaled_scroll_component(vertical, scale);
                self.input.scroll(horizontal, vertical)
            }
            ScrollMode::Page => {
                if horizontal != 0 {
                    self.input.scroll(horizontal, 0)?;
                }

                if vertical != 0 {
                    let key = if vertical > 0 {
                        Key::PageUp
                    } else {
                        Key::PageDown
                    };

                    for _ in 0..config.pages_per_action {
                        self.tap_key(key)?;
                    }
                }

                Ok(())
            }
        }
    }

    pub fn press_button(&mut self, button: Button) -> Result<()> {
        self.check_active()?;
        let item = HeldInput::Button(button);

        if self.contains(item) {
            return Ok(());
        }

        // Track before sending: a backend may partially deliver an event
        // even when it reports an error.
        self.held.push(item);

        if let Err(error) = self.input.press(button) {
            let cleanup = self.release_held(item);
            return Err(combine_errors(error, cleanup.err()));
        }

        Ok(())
    }

    pub fn release_button(&mut self, button: Button) -> Result<()> {
        self.release_held(HeldInput::Button(button))
    }

    /// Release a button only if this executor still tracks it as held.
    /// This is safe after pause cleanup has already released all inputs.
    pub fn release_button_if_held(&mut self, button: Button) -> Result<()> {
        if self.contains(HeldInput::Button(button)) {
            self.release_held(HeldInput::Button(button))
        } else {
            Ok(())
        }
    }

    pub fn click(&mut self, button: Button) -> Result<()> {
        self.press_button(button)?;
        self.release_button(button)?;
        self.check_active()
    }

    pub fn key_down(&mut self, key: Key) -> Result<()> {
        self.check_active()?;
        let item = HeldInput::Key(key);

        if self.contains(item) {
            return Ok(());
        }

        // Track before sending for the same partial-delivery safety.
        self.held.push(item);

        if let Err(error) = self.input.key_down(key) {
            let cleanup = self.release_held(item);
            return Err(combine_errors(error, cleanup.err()));
        }

        Ok(())
    }

    pub fn key_up(&mut self, key: Key) -> Result<()> {
        self.release_held(HeldInput::Key(key))
    }

    pub fn tap_key(&mut self, key: Key) -> Result<()> {
        self.key_down(key)?;
        self.key_up(key)
    }

    /// Send the backend's harmless idle-key operation through this executor.
    pub fn tap_idle_key(&mut self) -> Result<()> {
        self.tap_key(Key::Shift)
    }

    /// Press modifiers in order, tap the main key, then release modifiers
    /// in reverse order. All successfully held inputs are cleaned up even
    /// if cancellation or a backend error occurs during the chord.
    pub fn chord(&mut self, modifiers: &[Key], key: Key) -> Result<()> {
        self.check_active()?;

        let mut result = Ok(());

        for modifier in modifiers {
            if let Err(error) = self.key_down(*modifier) {
                result = Err(error);
                break;
            }
        }

        if result.is_ok() {
            result = self.key_down(key);
        }

        if result.is_ok() {
            result = self.key_up(key);
        }

        let cleanup = self.release_all();
        combine_result(result, cleanup)
    }

    fn release_held(&mut self, item: HeldInput) -> Result<()> {
        let Some(index) = self.held.iter().rposition(|held| *held == item) else {
            return match item {
                HeldInput::Button(button) => self.input.release(button),
                HeldInput::Key(key) => self.input.key_up(key),
            };
        };

        let result = match item {
            HeldInput::Button(button) => self.input.release(button),
            HeldInput::Key(key) => self.input.key_up(key),
        };

        if result.is_ok() {
            self.held.remove(index);
        }

        result
    }

    /// Release every held input in reverse press order.
    /// Continues attempting releases after an individual failure.
    pub fn release_all(&mut self) -> Result<()> {
        // Take a snapshot so each held input is attempted exactly once.
        // Persistent backend failures must never create an infinite loop.
        let pending = std::mem::take(&mut self.held);
        let mut failed_reverse = Vec::new();
        let mut first_error = None;

        for item in pending.into_iter().rev() {
            let result = match item {
                HeldInput::Button(button) => self.input.release(button),
                HeldInput::Key(key) => self.input.key_up(key),
            };

            if let Err(error) = result {
                if first_error.is_none() {
                    first_error = Some(error);
                }
                failed_reverse.push(item);
            }
        }

        // Restore original press order so the next cleanup retry again
        // releases the most recently pressed input first.
        failed_reverse.reverse();
        self.held = failed_reverse;

        match first_error {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    /// Release held inputs and close this executor.
    /// If a release fails, the executor remains open so cleanup can be retried.
    pub fn finish(&mut self) -> Result<()> {
        let result = self.release_all();
        if result.is_ok() {
            self.finished = true;
        }
        result
    }
}

impl Drop for ActionExecutor {
    fn drop(&mut self) {
        let _ = self.release_all();
    }
}

fn scaled_scroll_component(direction: i32, scale: f64) -> i32 {
    if direction == 0 {
        return 0;
    }

    let scaled = (direction as f64 * scale).round();
    scaled.clamp(i32::MIN as f64, i32::MAX as f64) as i32
}

fn combine_errors(primary: Error, cleanup: Option<Error>) -> Error {
    match cleanup {
        Some(cleanup) => Error::Backend(format!(
            "{primary}; additionally, input cleanup failed: {cleanup}"
        )),
        None => primary,
    }
}

fn combine_result(primary: Result<()>, cleanup: Result<()>) -> Result<()> {
    match (primary, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(error), Ok(())) | (Ok(()), Err(error)) => Err(error),
        (Err(primary), Err(cleanup)) => Err(combine_errors(primary, Some(cleanup))),
    }
}
