use crate::{
    state::ClickEvent, ActionExecutor, Config, InputBackend, Mode, MovementStyle, PauseControl,
    PowerBackend, Result, SharedConfig, SharedState,
};
use rand::{rngs::ThreadRng, Rng};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::{Duration, Instant},
};

const STEP_MS: u64 = 8;

pub struct Engine {
    cfg: SharedConfig,
    actions: ActionExecutor,
    power: Box<dyn PowerBackend + Send>,
    stop: Arc<AtomicBool>,
    pause: Arc<PauseControl>,
    state: SharedState,
    verbose: bool,
    awake: bool,
    awake_retry_at: Instant,
    awake_error_logged: bool,
    pos: (f32, f32),
    angle: f32,
    clicks_done: u32,
}

impl Engine {
    pub fn new(
        cfg: SharedConfig,
        input: Box<dyn InputBackend + Send>,
        power: Box<dyn PowerBackend + Send>,
        stop: Arc<AtomicBool>,
        state: SharedState,
    ) -> Self {
        Self {
            cfg,
            actions: ActionExecutor::new(input, stop.clone()),
            power,
            stop,
            pause: Arc::new(PauseControl::default()),
            state,
            verbose: false,
            awake: false,
            awake_retry_at: Instant::now(),
            awake_error_logged: false,
            pos: (0.5, 0.5),
            angle: 0.0,
            clicks_done: 0,
        }
    }

    /// Share a pause controller with the UI and activity monitor.
    pub fn with_pause_control(mut self, pause: Arc<PauseControl>) -> Self {
        self.pause = pause;
        self
    }

    /// Also print log lines to stderr (used by the CLI).
    pub fn verbose(mut self, on: bool) -> Self {
        self.verbose = on;
        self
    }

    /// Runs until the stop flag is set. Config edits made while running apply live.
    pub fn run(&mut self) -> Result<()> {
        {
            let mut s = self.lock();
            s.running = true;
            s.started_at = Some(Instant::now());
            s.error = None;
        }
        self.log("engine started");
        let result = self.run_loop();

        // Release every tracked key and button before shutting down.
        let cleanup = self.actions.finish();
        if let Err(error) = &cleanup {
            self.log(&format!("input cleanup failed during shutdown: {error}"));
        } else {
            self.lock().pressed = false;
        }

        if self.awake {
            match self.power.release() {
                Ok(()) => {
                    self.awake = false;
                    self.log("keep-awake OFF");
                }
                Err(e) => {
                    self.awake_retry_at = Instant::now() + Duration::from_secs(5);
                    self.log(&format!("keep-awake release failed during shutdown: {e}"));
                }
            }
        }

        {
            let mut state = self.lock();
            state.running = false;
            state.paused = false;
            state.manually_paused = false;
        }
        self.log("engine stopped");

        match (result, cleanup) {
            (Err(primary), Err(cleanup_error)) => Err(crate::Error::Backend(format!(
                "{primary}; input cleanup also failed: {cleanup_error}"
            ))),
            (Err(primary), Ok(())) => Err(primary),
            (Ok(()), Err(cleanup_error)) => Err(cleanup_error),
            (Ok(()), Ok(())) => Ok(()),
        }
    }

    fn snapshot_cfg(&self) -> Config {
        self.cfg.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, crate::Shared> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn log(&self, msg: &str) {
        if self.verbose {
            eprintln!("poltergeist: {msg}");
        }
        self.lock().push_log(msg.to_string());
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn run_loop(&mut self) -> Result<()> {
        let mut rng = rand::thread_rng();
        let mut next_move = Instant::now();
        let mut next_click = Instant::now();
        let mut was_clicking = false;
        let mut positioned = false;

        while !self.stopped() {
            if !self.wait_interruptible(Duration::ZERO) {
                break;
            }
            let cfg = self.snapshot_cfg();
            self.sync_awake(&cfg);

            let moves = matches!(cfg.mode, Mode::Cursor | Mode::Both);
            let clicks = cfg.click.enabled;

            if (moves || clicks) && !positioned {
                self.actions.move_cursor_to(0.5, 0.5)?;
                self.set_pos((0.5, 0.5));
                positioned = true;
            }

            if clicks && !was_clicking {
                self.clicks_done = 0;
                next_click = Instant::now()
                    + secs(&mut rng, cfg.click.min_interval_s, cfg.click.max_interval_s);
                self.log("auto-click armed");
            }
            was_clicking = clicks;

            if moves && Instant::now() >= next_move {
                if !self.do_move(&cfg, &mut rng)? {
                    break;
                }
                next_move = Instant::now() + secs(&mut rng, cfg.min_interval_s, cfg.max_interval_s);
            }

            if clicks && Instant::now() >= next_click {
                if !self.do_click(&cfg, &mut rng)? {
                    break;
                }
                next_click = Instant::now()
                    + secs(&mut rng, cfg.click.min_interval_s, cfg.click.max_interval_s);
                if cfg.click.max_clicks > 0 && self.clicks_done >= cfg.click.max_clicks {
                    self.cfg
                        .write()
                        .unwrap_or_else(|e| e.into_inner())
                        .click
                        .enabled = false;
                    self.log("max clicks reached, auto-click disabled");
                }
            }

            // Idle (keep-awake only) ticks slowly to save battery.
            if !self.wait_interruptible(Duration::from_millis(if moves || clicks {
                20
            } else {
                250
            })) {
                break;
            }
        }
        Ok(())
    }

    /// Takes or drops the keep-awake lock to match the current mode.
    fn sync_awake(&mut self, cfg: &Config) {
        let want = matches!(cfg.mode, Mode::KeepAwake | Mode::Both);
        if want && !self.awake && Instant::now() >= self.awake_retry_at {
            match self.power.inhibit() {
                Ok(()) => {
                    self.awake = true;
                    self.awake_error_logged = false;
                    self.log("keep-awake ON");
                }
                Err(e) => {
                    // Retry periodically, without flooding the activity log.
                    self.awake_retry_at = Instant::now() + Duration::from_secs(5);
                    if !self.awake_error_logged {
                        self.log(&format!("keep-awake unavailable: {e}"));
                        self.awake_error_logged = true;
                    }
                }
            }
        } else if !want && self.awake && Instant::now() >= self.awake_retry_at {
            match self.power.release() {
                Ok(()) => {
                    self.awake = false;
                    self.awake_error_logged = false;
                    self.awake_retry_at = Instant::now();
                    self.log("keep-awake OFF");
                }
                Err(e) => {
                    self.awake_retry_at = Instant::now() + Duration::from_secs(5);
                    if !self.awake_error_logged {
                        self.log(&format!("keep-awake release failed; will retry: {e}"));
                        self.awake_error_logged = true;
                    }
                }
            }
        }
    }

    fn set_pos(&mut self, p: (f32, f32)) {
        self.pos = p;
        let mut s = self.lock();
        s.pos = p;
    }

    fn do_move(&mut self, cfg: &Config, rng: &mut ThreadRng) -> Result<bool> {
        let r = cfg.radius;
        let target = match cfg.style {
            MovementStyle::Random => (
                self.pos.0 + rng.gen_range(-r..=r),
                self.pos.1 + rng.gen_range(-r..=r),
            ),
            MovementStyle::Jitter => (
                self.pos.0 + rng.gen_range(-0.004..=0.004),
                self.pos.1 + rng.gen_range(-0.004..=0.004),
            ),
            MovementStyle::Circle => {
                self.angle += 0.7;
                (0.5 + r * self.angle.cos(), 0.5 + r * self.angle.sin())
            }
        };
        let target = (target.0.clamp(0.02, 0.98), target.1.clamp(0.02, 0.98));
        if !self.travel(target, cfg.humanize, rng)? {
            return Ok(false);
        }
        self.lock().move_count += 1;
        if !self.stopped() && rng.gen_bool(cfg.idle_key_chance) {
            self.actions.tap_idle_key()?;
        }
        Ok(!self.stopped())
    }

    fn do_click(&mut self, cfg: &Config, rng: &mut ThreadRng) -> Result<bool> {
        let c = &cfg.click;
        let mut t = (c.x, c.y);
        if c.scatter > 0.0 {
            t.0 += rng.gen_range(-c.scatter..=c.scatter);
            t.1 += rng.gen_range(-c.scatter..=c.scatter);
        }
        let t = (t.0.clamp(0.0, 1.0), t.1.clamp(0.0, 1.0));

        if !self.travel(t, cfg.humanize, rng)? {
            return Ok(false);
        }

        // Do not begin a click after cancellation during the pre-click delay.
        if !self.wait_interruptible(Duration::from_millis(rng.gen_range(50..=160))) {
            return Ok(false);
        }
        if self.stopped() {
            return Ok(false);
        }

        self.actions.press_button(c.button)?;
        self.lock().pressed = true;

        // Stop interrupts the hold, but a successful press is always released.
        let completed = self.wait_interruptible(Duration::from_millis(
            rng.gen_range(c.hold_ms_min..=c.hold_ms_max),
        ));
        let released = self.actions.release_button_if_held(c.button);
        if released.is_ok() {
            self.lock().pressed = false;
        }

        {
            let mut s = self.lock();
            s.click_count += 1;
            s.recent_clicks.push(ClickEvent {
                x: t.0,
                y: t.1,
                at: Instant::now(),
            });
            if s.recent_clicks.len() > 24 {
                s.recent_clicks.remove(0);
            }
        }
        self.clicks_done += 1;
        self.log(&format!(
            "click at {:.1}%, {:.1}%",
            t.0 * 100.0,
            t.1 * 100.0
        ));

        released.map(|()| completed && !self.stopped())
    }

    /// Glides the pointer to `to`. With `humanize`, the path bows slightly and
    /// eases in and out instead of travelling in a perfectly straight line.
    fn travel(&mut self, to: (f32, f32), humanize: bool, rng: &mut ThreadRng) -> Result<bool> {
        let from = self.pos;
        let (dx, dy) = (to.0 - from.0, to.1 - from.1);
        let dist = (dx * dx + dy * dy).sqrt();
        if dist < 0.0005 {
            return Ok(!self.stopped());
        }
        let dur_ms = (150.0 + dist * 900.0).clamp(120.0, 1200.0);
        let steps = (dur_ms / STEP_MS as f32) as u32;
        let bow = if humanize {
            rng.gen_range(-0.25..0.25f32) * dist
        } else {
            0.0
        };
        let (nx, ny) = (-dy / dist, dx / dist);

        for i in 1..=steps {
            if !self.wait_interruptible(Duration::ZERO) {
                return Ok(false);
            }
            let t = i as f32 / steps as f32;
            let e = if humanize { t * t * (3.0 - 2.0 * t) } else { t };
            let arc = 4.0 * e * (1.0 - e) * bow;
            let p = (
                (from.0 + dx * e + nx * arc).clamp(0.0, 1.0),
                (from.1 + dy * e + ny * arc).clamp(0.0, 1.0),
            );
            self.actions.move_cursor_to(p.0, p.1)?;
            self.set_pos(p);
            if !self.wait_interruptible(Duration::from_millis(STEP_MS)) {
                return Ok(false);
            }
        }

        // Cancellation may arrive after the final step's wait.
        if self.stopped() {
            return Ok(false);
        }

        // Do not send the final movement if a pause arrived at the end of travel.
        if !self.wait_interruptible(Duration::ZERO) {
            return Ok(false);
        }

        // Land exactly on the target.
        self.actions.move_cursor_to(to.0, to.1)?;
        self.set_pos(to);
        Ok(!self.stopped())
    }

    /// Wait in short increments, honoring Stop and both pause modes.
    /// Held native inputs are released immediately when entering a pause.
    fn wait_interruptible(&mut self, duration: Duration) -> bool {
        let mut deadline = Instant::now() + duration;
        let mut pause_announced = false;
        let mut release_retry_at = Instant::now();

        loop {
            if self.stopped() {
                return false;
            }

            if self.pause.is_paused() {
                if !pause_announced {
                    let result = self.actions.release_all();

                    {
                        let mut state = self.lock();
                        state.paused = true;
                        state.manually_paused = self.pause.is_manually_paused();
                        if result.is_ok() {
                            state.pressed = false;
                        }
                    }

                    self.log(if self.pause.is_manually_paused() {
                        "manually paused; waiting for Resume"
                    } else {
                        "automatically paused; waiting for user inactivity"
                    });

                    if let Err(error) = result {
                        self.log(&format!("input release failed during pause: {error}"));
                    }

                    pause_announced = true;
                    release_retry_at = Instant::now() + Duration::from_millis(100);
                } else {
                    let manual = self.pause.is_manually_paused();
                    self.lock().manually_paused = manual;

                    // Retry failed releases while paused; never leave a held
                    // key or button unreleased merely because one attempt failed.
                    if Instant::now() >= release_retry_at {
                        match self.actions.release_all() {
                            Ok(()) => self.lock().pressed = false,
                            Err(error) => {
                                self.log(&format!("input release retry failed: {error}"));
                            }
                        }
                        release_retry_at = Instant::now() + Duration::from_millis(250);
                    }
                }

                thread::sleep(Duration::from_millis(5));
                continue;
            }

            if pause_announced {
                {
                    let mut state = self.lock();
                    state.paused = false;
                    state.manually_paused = false;
                    state.pressed = false;
                }
                self.log("automation resumed");
                pause_announced = false;

                // Start the interrupted wait again after resuming.
                deadline = Instant::now() + duration;
            }

            let now = Instant::now();
            if now >= deadline {
                return !self.stopped();
            }

            thread::sleep((deadline - now).min(Duration::from_millis(5)));
        }
    }
}

fn secs(rng: &mut ThreadRng, lo: f64, hi: f64) -> Duration {
    let (lo, hi) = if lo <= hi { (lo, hi) } else { (hi, lo) };
    Duration::from_secs_f64(rng.gen_range(lo..=hi))
}
