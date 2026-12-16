use poltergeist_core::{
    state::new_state, Button, Config, Engine, Error, InputBackend, Key, Mode, PauseControl,
    PowerBackend, Result,
};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc, Mutex,
};
use std::{thread, time::Duration};

#[derive(Debug, Clone, PartialEq)]
enum Ev {
    Move(f32, f32),
    Press,
    Release,
}

struct Rec(Arc<Mutex<Vec<Ev>>>);
impl InputBackend for Rec {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        self.0.lock().unwrap().push(Ev::Move(x, y));
        Ok(())
    }
    fn press(&mut self, _: Button) -> Result<()> {
        self.0.lock().unwrap().push(Ev::Press);
        Ok(())
    }
    fn release(&mut self, _: Button) -> Result<()> {
        self.0.lock().unwrap().push(Ev::Release);
        Ok(())
    }
    fn key_down(&mut self, _: Key) -> Result<()> {
        Ok(())
    }
    fn key_up(&mut self, _: Key) -> Result<()> {
        Ok(())
    }
    fn tap_idle_key(&mut self) -> Result<()> {
        Ok(())
    }
}
struct NoPower;
impl PowerBackend for NoPower {
    fn inhibit(&mut self) -> Result<()> {
        Ok(())
    }
    fn release(&mut self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn click_arrives_at_target_then_presses_and_releases_in_order() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = Config::default();
    cfg.mode = Mode::Cursor;
    cfg.min_interval_s = 100.0; // no random wandering during the test
    cfg.max_interval_s = 100.0;
    cfg.click.enabled = true;
    cfg.click.x = 0.25;
    cfg.click.y = 0.75;
    cfg.click.min_interval_s = 0.1;
    cfg.click.max_interval_s = 0.1;
    cfg.click.max_clicks = 3;
    let shared_cfg = cfg.shared();
    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));

    let (c2, s2, st2) = (shared_cfg.clone(), state.clone(), stop.clone());
    let ev2 = events.clone();
    let h = thread::spawn(move || {
        Engine::new(c2, Box::new(Rec(ev2)), Box::new(NoPower), st2, s2)
            .run()
            .unwrap();
    });

    // Wait for 3 clicks (the engine disables auto-click itself afterwards).
    for _ in 0..100 {
        if state.lock().unwrap().click_count >= 3 {
            break;
        }
        thread::sleep(Duration::from_millis(100));
    }
    stop.store(true, Ordering::Relaxed);
    h.join().unwrap();

    let ev = events.lock().unwrap().clone();
    assert_eq!(
        state.lock().unwrap().click_count,
        3,
        "should click exactly max_clicks times"
    );
    assert!(
        !shared_cfg.read().unwrap().click.enabled,
        "auto-click disables itself at the limit"
    );

    // Every press must be followed by a release, and the last pointer position
    // before each press must be exactly on the target.
    let presses: Vec<usize> = ev
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Ev::Press)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(presses.len(), 3);
    for i in presses {
        assert_eq!(ev[i + 1], Ev::Release, "press must be followed by release");
        let last = ev[..i].iter().rev().find_map(|e| {
            if let Ev::Move(x, y) = e {
                Some((*x, *y))
            } else {
                None
            }
        });
        let (x, y) = last.expect("pointer must have moved before the first press");
        assert!(
            (x - 0.25).abs() < 1e-4 && (y - 0.75).abs() < 1e-4,
            "pointer must be on target before pressing, was {x},{y}"
        );
    }
    // All positions stay on screen.
    for e in &ev {
        if let Ev::Move(x, y) = e {
            assert!((0.0..=1.0).contains(x) && (0.0..=1.0).contains(y));
        }
    }
}

#[test]
fn stop_during_travel_prevents_a_later_click() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = Config::default();
    cfg.mode = Mode::Cursor;
    cfg.min_interval_s = 100.0;
    cfg.max_interval_s = 100.0;
    cfg.click.enabled = true;
    cfg.click.x = 0.1;
    cfg.click.y = 0.9;
    cfg.click.min_interval_s = 0.05;
    cfg.click.max_interval_s = 0.05;

    let shared_cfg = cfg.shared();
    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));

    let (c2, st2, s2) = (shared_cfg, stop.clone(), state.clone());
    let ev2 = events.clone();

    let handle = thread::spawn(move || {
        Engine::new(c2, Box::new(Rec(ev2)), Box::new(NoPower), st2, s2)
            .run()
            .unwrap();
    });

    // Wait until the engine has begun travelling toward the click target.
    let mut travelling = false;
    for _ in 0..300 {
        let moves = events
            .lock()
            .unwrap()
            .iter()
            .filter(|event| matches!(event, Ev::Move(_, _)))
            .count();

        if moves >= 3 {
            travelling = true;
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    assert!(travelling, "engine should begin pointer travel");
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    let recorded = events.lock().unwrap();
    assert!(
        !recorded.iter().any(|event| *event == Ev::Press),
        "no click may occur after Stop during travel"
    );
    assert!(!state.lock().unwrap().running);
}

#[test]
fn stop_during_button_hold_releases_button_promptly() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let mut cfg = Config::default();
    cfg.mode = Mode::Cursor;
    cfg.min_interval_s = 100.0;
    cfg.max_interval_s = 100.0;
    cfg.click.enabled = true;
    cfg.click.x = 0.5;
    cfg.click.y = 0.5;
    cfg.click.min_interval_s = 0.05;
    cfg.click.max_interval_s = 0.05;
    cfg.click.hold_ms_min = 5000;
    cfg.click.hold_ms_max = 5000;

    let shared_cfg = cfg.shared();
    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));

    let (c2, st2, s2) = (shared_cfg, stop.clone(), state.clone());
    let ev2 = events.clone();

    let handle = thread::spawn(move || {
        Engine::new(c2, Box::new(Rec(ev2)), Box::new(NoPower), st2, s2)
            .run()
            .unwrap();
    });

    // Wait until a button press has actually been recorded.
    let mut pressed = false;
    for _ in 0..600 {
        pressed = events
            .lock()
            .unwrap()
            .iter()
            .any(|event| *event == Ev::Press);

        if pressed {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }

    assert!(pressed, "engine should begin the configured click");
    let stopped_at = std::time::Instant::now();
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert!(
        stopped_at.elapsed() < Duration::from_secs(1),
        "Stop should interrupt a long button hold promptly"
    );

    let recorded = events.lock().unwrap();
    let press_index = recorded
        .iter()
        .position(|event| *event == Ev::Press)
        .expect("press event must exist");

    assert_eq!(
        recorded.get(press_index + 1),
        Some(&Ev::Release),
        "a successful press must be followed by release"
    );
    assert!(!state.lock().unwrap().running);
    assert!(!state.lock().unwrap().pressed);
}

struct RetryPower {
    release_attempts: Arc<AtomicUsize>,
}

impl PowerBackend for RetryPower {
    fn inhibit(&mut self) -> Result<()> {
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        let attempt = self.release_attempts.fetch_add(1, Ordering::SeqCst);
        if attempt == 0 {
            Err(Error::Backend("intentional first-release failure".into()))
        } else {
            Ok(())
        }
    }
}

#[test]
fn failed_keep_awake_release_is_retried() {
    let mut cfg = Config::default();
    cfg.mode = Mode::KeepAwake;

    let shared_cfg = cfg.shared();
    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));
    let release_attempts = Arc::new(AtomicUsize::new(0));

    let (c2, s2, st2) = (shared_cfg.clone(), state.clone(), stop.clone());
    let attempts = release_attempts.clone();

    let handle = thread::spawn(move || {
        Engine::new(
            c2,
            Box::new(Rec(Arc::new(Mutex::new(Vec::new())))),
            Box::new(RetryPower {
                release_attempts: attempts,
            }),
            st2,
            s2,
        )
        .run()
        .unwrap();
    });

    // Wait until keep-awake has been enabled by the engine.
    let mut enabled = false;
    for _ in 0..200 {
        if state.lock().unwrap().running {
            enabled = true;
        }
        if enabled {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(enabled, "engine should start");

    // Allow the first engine tick to acquire the keep-awake inhibitor.
    thread::sleep(Duration::from_millis(300));

    {
        let mut config = shared_cfg.write().unwrap();
        config.mode = Mode::Cursor;
    }

    // First release fails. The engine must retry after its retry interval.
    let deadline = std::time::Instant::now() + Duration::from_secs(8);
    while release_attempts.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert!(
        release_attempts.load(Ordering::SeqCst) >= 2,
        "a failed release must be retried rather than treated as successful"
    );
}

#[test]
fn pause_during_button_hold_releases_once_and_resumes_without_repressing() {
    let events = Arc::new(Mutex::new(Vec::new()));

    let mut cfg = Config::default();
    cfg.mode = Mode::Cursor;
    cfg.min_interval_s = 100.0;
    cfg.max_interval_s = 100.0;
    cfg.click.enabled = true;
    cfg.click.x = 0.5;
    cfg.click.y = 0.5;
    cfg.click.min_interval_s = 0.05;
    cfg.click.max_interval_s = 0.05;
    cfg.click.hold_ms_min = 5_000;
    cfg.click.hold_ms_max = 5_000;
    cfg.click.max_clicks = 1;

    let shared_cfg = cfg.shared();
    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));
    let pause = Arc::new(PauseControl::new());

    let (cfg2, state2, stop2, pause2) = (
        shared_cfg.clone(),
        state.clone(),
        stop.clone(),
        pause.clone(),
    );
    let events2 = events.clone();

    let handle = thread::spawn(move || {
        Engine::new(
            cfg2,
            Box::new(Rec(events2)),
            Box::new(NoPower),
            stop2,
            state2,
        )
        .with_pause_control(pause2)
        .run()
        .unwrap();
    });

    let mut pressed = false;
    for _ in 0..600 {
        pressed = events
            .lock()
            .unwrap()
            .iter()
            .any(|event| *event == Ev::Press);
        if pressed {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(pressed, "engine should begin the configured click");

    pause.pause();

    let mut paused = false;
    for _ in 0..200 {
        paused = state.lock().unwrap().paused;
        if paused {
            break;
        }
        thread::sleep(Duration::from_millis(5));
    }
    assert!(paused, "engine should publish its paused state");

    {
        let recorded = events.lock().unwrap();
        let press_index = recorded
            .iter()
            .position(|event| *event == Ev::Press)
            .expect("press event must exist");

        assert_eq!(
            recorded.get(press_index + 1),
            Some(&Ev::Release),
            "pause must release the held button immediately"
        );
        assert_eq!(
            recorded.iter().filter(|event| **event == Ev::Press).count(),
            1,
            "there must be only one press"
        );
        assert_eq!(
            recorded
                .iter()
                .filter(|event| **event == Ev::Release)
                .count(),
            1,
            "pause cleanup must release the button exactly once"
        );
    }

    pause.resume();

    let mut completed = false;
    for _ in 0..1_200 {
        completed = state.lock().unwrap().click_count == 1;
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }

    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();

    assert!(
        completed,
        "the interrupted click should finish after resume"
    );

    let recorded = events.lock().unwrap();
    assert_eq!(
        recorded.iter().filter(|event| **event == Ev::Press).count(),
        1,
        "resuming must not send a second press"
    );
    assert_eq!(
        recorded
            .iter()
            .filter(|event| **event == Ev::Release)
            .count(),
        1,
        "resuming must not send a duplicate release"
    );

    let final_state = state.lock().unwrap();
    assert!(!final_state.running);
    assert!(!final_state.paused);
    assert!(!final_state.pressed);
}

struct FailingReleaseInput {
    events: Arc<Mutex<Vec<Ev>>>,
    release_attempts: Arc<AtomicUsize>,
}

impl InputBackend for FailingReleaseInput {
    fn move_to(&mut self, x: f32, y: f32) -> Result<()> {
        self.events.lock().unwrap().push(Ev::Move(x, y));
        Ok(())
    }

    fn press(&mut self, _: Button) -> Result<()> {
        self.events.lock().unwrap().push(Ev::Press);
        Ok(())
    }

    fn release(&mut self, _: Button) -> Result<()> {
        self.events.lock().unwrap().push(Ev::Release);
        self.release_attempts.fetch_add(1, Ordering::SeqCst);
        Err(Error::Backend("intentional release failure".into()))
    }

    fn key_down(&mut self, _: Key) -> Result<()> {
        Ok(())
    }

    fn key_up(&mut self, _: Key) -> Result<()> {
        Ok(())
    }

    fn tap_idle_key(&mut self) -> Result<()> {
        Ok(())
    }
}

#[test]
fn shutdown_reports_persistent_button_release_failure() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let release_attempts = Arc::new(AtomicUsize::new(0));

    let mut cfg = Config::default();
    cfg.mode = Mode::Cursor;
    cfg.min_interval_s = 100.0;
    cfg.max_interval_s = 100.0;
    cfg.click.enabled = true;
    cfg.click.x = 0.5;
    cfg.click.y = 0.5;
    cfg.click.min_interval_s = 0.05;
    cfg.click.max_interval_s = 0.05;
    cfg.click.hold_ms_min = 5000;
    cfg.click.hold_ms_max = 5000;

    let state = new_state();
    let stop = Arc::new(AtomicBool::new(false));
    let input = FailingReleaseInput {
        events: events.clone(),
        release_attempts: release_attempts.clone(),
    };

    let (cfg2, state2, stop2) = (cfg.shared(), state.clone(), stop.clone());
    let handle = thread::spawn(move || {
        Engine::new(cfg2, Box::new(input), Box::new(NoPower), stop2, state2).run()
    });

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let pressed = events
            .lock()
            .unwrap()
            .iter()
            .any(|event| *event == Ev::Press);

        if pressed {
            break;
        }

        assert!(
            std::time::Instant::now() < deadline,
            "engine should begin the configured click"
        );
        thread::sleep(Duration::from_millis(5));
    }

    stop.store(true, Ordering::Release);

    let result = handle.join().unwrap();
    assert!(result.is_err(), "shutdown must report release failure");
    assert!(
        release_attempts.load(Ordering::SeqCst) >= 2,
        "shutdown and final drop should both attempt cleanup"
    );
    assert!(
        state.lock().unwrap().pressed,
        "failed release must not be reported as successful"
    );
    assert!(!state.lock().unwrap().running);
}
