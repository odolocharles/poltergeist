use poltergeist_core::{ActionExecutor, Button, InputBackend, Key, Result};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

#[derive(Clone, Default)]
struct RecordingInput {
    events: Arc<Mutex<Vec<String>>>,
}

impl RecordingInput {
    fn record(&self, event: String) {
        self.events.lock().unwrap().push(event);
    }
}

impl InputBackend for RecordingInput {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        self.record(format!("move:{x:.2},{y:.2}"));
        Ok(())
    }

    fn press(&mut self, button: Button) -> Result<()> {
        self.record(format!("press:{button:?}"));
        Ok(())
    }

    fn release(&mut self, button: Button) -> Result<()> {
        self.record(format!("release:{button:?}"));
        Ok(())
    }

    fn scroll(&mut self, horizontal: i32, vertical: i32) -> Result<()> {
        self.record(format!("scroll:{horizontal},{vertical}"));
        Ok(())
    }

    fn key_down(&mut self, key: Key) -> Result<()> {
        self.record(format!("down:{key:?}"));
        Ok(())
    }

    fn key_up(&mut self, key: Key) -> Result<()> {
        self.record(format!("up:{key:?}"));
        Ok(())
    }

    fn tap_idle_key(&mut self) -> Result<()> {
        self.record("idle".into());
        Ok(())
    }
}

fn executor() -> (ActionExecutor, Arc<AtomicBool>, Arc<Mutex<Vec<String>>>) {
    let stop = Arc::new(AtomicBool::new(false));
    let input = RecordingInput::default();
    let events = input.events.clone();
    (
        ActionExecutor::new(Box::new(input), stop.clone()),
        stop,
        events,
    )
}

fn recorded(events: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    events.lock().unwrap().clone()
}

#[test]
fn cursor_position_updates_only_after_successful_native_move() {
    let (mut executor, _, events) = executor();
    assert_eq!(executor.cursor_position(), None);

    executor.move_cursor_to(0.25, 0.75).unwrap();
    assert_eq!(executor.cursor_position(), Some((0.25, 0.75)));
    assert_eq!(recorded(&events), vec!["move:0.25,0.75"]);

    assert!(executor.move_cursor_to(2.0, 0.5).is_err());
    assert_eq!(executor.cursor_position(), Some((0.25, 0.75)));
    assert_eq!(recorded(&events).len(), 1);
}

#[test]
fn cancellation_prevents_new_input_events() {
    let (mut executor, stop, events) = executor();
    stop.store(true, Ordering::Release);

    assert!(executor.move_cursor_to(0.5, 0.5).is_err());
    assert!(executor.click(Button::Left).is_err());
    assert!(recorded(&events).is_empty());
}

#[test]
fn finish_releases_held_inputs_in_reverse_press_order() {
    let (mut executor, _, events) = executor();

    executor.key_down(Key::Control).unwrap();
    executor.key_down(Key::A).unwrap();
    executor.press_button(Button::Left).unwrap();
    executor.finish().unwrap();

    assert_eq!(
        recorded(&events),
        vec![
            "down:Control",
            "down:A",
            "press:Left",
            "release:Left",
            "up:A",
            "up:Control",
        ]
    );
}

#[test]
fn chord_presses_and_releases_in_expected_order() {
    let (mut executor, _, events) = executor();

    executor.chord(&[Key::Control, Key::Shift], Key::A).unwrap();
    executor.finish().unwrap();

    assert_eq!(
        recorded(&events),
        vec![
            "down:Control",
            "down:Shift",
            "down:A",
            "up:A",
            "up:Shift",
            "up:Control",
        ]
    );
}

#[test]
fn cancelled_chord_releases_previously_held_modifier() {
    let (mut executor, stop, events) = executor();

    executor.key_down(Key::Control).unwrap();
    stop.store(true, Ordering::Release);

    assert!(executor.chord(&[Key::Shift], Key::A).is_err());
    executor.finish().unwrap();

    assert_eq!(recorded(&events), vec!["down:Control", "up:Control"]);
}

#[test]
fn click_and_scroll_use_backend_methods() {
    let (mut executor, _, events) = executor();

    executor.click(Button::Right).unwrap();
    executor.scroll(2, -3).unwrap();

    assert_eq!(
        recorded(&events),
        vec!["press:Right", "release:Right", "scroll:2,-3",]
    );
}
