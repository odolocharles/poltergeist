use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
    time::{Duration, Instant},
};

/// Shared pause state used by the engine, UI and physical-activity monitor.
///
/// Manual pause always takes priority. Physical activity causes a temporary
/// pause that automatically ends after the configured idle interval.
pub struct PauseControl {
    manually_paused: AtomicBool,
    idle_timeout_ms: AtomicU64,
    last_activity: Mutex<Option<Instant>>,
}

impl Default for PauseControl {
    fn default() -> Self {
        Self {
            manually_paused: AtomicBool::new(false),
            idle_timeout_ms: AtomicU64::new(5_000),
            last_activity: Mutex::new(None),
        }
    }
}

impl PauseControl {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn pause(&self) {
        self.manually_paused.store(true, Ordering::Release);
    }

    pub fn resume(&self) {
        self.manually_paused.store(false, Ordering::Release);
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Call only for genuine physical user input, never Poltergeist input.
    pub fn notify_activity(&self) {
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }

    pub fn set_idle_timeout(&self, timeout: Duration) {
        let millis = timeout.as_millis().clamp(250, 120_000) as u64;
        self.idle_timeout_ms.store(millis, Ordering::Release);
    }

    pub fn idle_timeout(&self) -> Duration {
        Duration::from_millis(self.idle_timeout_ms.load(Ordering::Acquire))
    }

    pub fn is_manually_paused(&self) -> bool {
        self.manually_paused.load(Ordering::Acquire)
    }

    pub fn is_paused(&self) -> bool {
        if self.is_manually_paused() {
            return true;
        }

        let activity = *self.last_activity.lock().unwrap_or_else(|e| e.into_inner());
        match activity {
            Some(at) => at.elapsed() < self.idle_timeout(),
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PauseControl;
    use std::time::Duration;

    #[test]
    fn manual_pause_stays_active_until_resume() {
        let pause = PauseControl::new();

        pause.pause();
        assert!(pause.is_paused());
        assert!(pause.is_manually_paused());

        pause.resume();
        assert!(!pause.is_paused());
        assert!(!pause.is_manually_paused());
    }

    #[test]
    fn physical_activity_temporarily_pauses() {
        let pause = PauseControl::new();
        pause.set_idle_timeout(Duration::from_millis(250));

        pause.notify_activity();
        assert!(pause.is_paused());
        assert!(!pause.is_manually_paused());

        std::thread::sleep(Duration::from_millis(300));
        assert!(!pause.is_paused());
    }

    #[test]
    fn manual_pause_overrides_activity_timeout() {
        let pause = PauseControl::new();
        pause.set_idle_timeout(Duration::from_millis(250));

        pause.notify_activity();
        pause.pause();

        std::thread::sleep(Duration::from_millis(300));
        assert!(pause.is_paused());
        assert!(pause.is_manually_paused());
    }
}
