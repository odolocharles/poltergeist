//! Linux physical-input activity monitoring.
//!
//! This monitor observes evdev devices without grabbing them or injecting input.
//! Virtual devices are excluded so Poltergeist cannot trigger its own auto-pause.

use evdev::{
    raw_stream::RawDevice, AbsoluteAxisType, InputEvent, InputEventKind, Key, RelativeAxisType,
};
use poltergeist_core::PauseControl;
use std::{
    collections::HashSet,
    io,
    os::fd::AsRawFd,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const POLL_TIMEOUT_MS: i32 = 100;
const DEVICE_RESCAN_INTERVAL: Duration = Duration::from_secs(2);
const VIRTUAL_INPUT_SYSFS: &str = "/sys/devices/virtual/input";

/// Observes physical Linux input devices and reports activity to PauseControl.
///
/// The monitor is read-only. It does not grab devices, suppress events, or
/// record typed text. Only activity timestamps are retained.
pub struct ActivityMonitor {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl ActivityMonitor {
    /// Starts monitoring accessible physical input devices in the background.
    pub fn start(pause: Arc<PauseControl>) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop);

        let worker = thread::Builder::new()
            .name("poltergeist-input-activity".to_string())
            .spawn(move || monitor_loop(thread_stop, pause))?;

        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }

    /// Stops the monitor and waits for its polling thread to finish.
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ActivityMonitor {
    fn drop(&mut self) {
        self.stop();
    }
}

fn monitor_loop(stop: Arc<AtomicBool>, pause: Arc<PauseControl>) {
    let mut devices: Vec<(PathBuf, RawDevice)> = Vec::new();
    let mut next_scan = Instant::now();

    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= next_scan {
            discover_devices(&mut devices);
            next_scan = Instant::now() + DEVICE_RESCAN_INTERVAL;
        }

        if devices.is_empty() {
            thread::sleep(Duration::from_millis(POLL_TIMEOUT_MS as u64));
            continue;
        }

        let mut poll_fds: Vec<libc::pollfd> = devices
            .iter()
            .map(|(_, device)| libc::pollfd {
                fd: device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();

        // SAFETY: poll_fds is a valid writable array for the duration of poll.
        let ready = unsafe {
            libc::poll(
                poll_fds.as_mut_ptr(),
                poll_fds.len() as libc::nfds_t,
                POLL_TIMEOUT_MS,
            )
        };

        if ready < 0 {
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                thread::sleep(Duration::from_millis(25));
            }
            continue;
        }

        if ready == 0 {
            continue;
        }

        let mut remove = vec![false; devices.len()];

        for (index, descriptor) in poll_fds.iter().enumerate() {
            if descriptor.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                remove[index] = true;
                continue;
            }

            if descriptor.revents & libc::POLLIN == 0 {
                continue;
            }

            match devices[index].1.fetch_events() {
                Ok(events) => {
                    if events.into_iter().any(is_user_activity_event) {
                        pause.notify_activity();
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => remove[index] = true,
            }
        }

        let mut index = 0;
        devices.retain(|_| {
            let keep = !remove[index];
            index += 1;
            keep
        });
    }
}

fn discover_devices(devices: &mut Vec<(PathBuf, RawDevice)>) {
    let known: HashSet<PathBuf> = devices.iter().map(|(path, _)| path.clone()).collect();

    for (path, device) in evdev::raw_stream::enumerate() {
        if known.contains(&path) || is_virtual_device(&path, device.name()) {
            continue;
        }

        if is_activity_capable(&device) {
            // fetch_events() must never block the monitor's shutdown thread.
            if set_nonblocking(&device).is_ok() {
                devices.push((path, device));
            }
        }
    }
}

fn is_virtual_device(path: &Path, name: Option<&str>) -> bool {
    if name.is_some_and(|value| value.to_ascii_lowercase().contains("poltergeist")) {
        return true;
    }

    let Some(event_name) = path.file_name() else {
        return false;
    };

    let sysfs_device = Path::new("/sys/class/input")
        .join(event_name)
        .join("device");

    std::fs::canonicalize(sysfs_device)
        .map(|resolved| resolved.starts_with(VIRTUAL_INPUT_SYSFS))
        .unwrap_or(false)
}

/// Preserve existing descriptor flags while enabling nonblocking reads.
fn set_nonblocking(device: &RawDevice) -> io::Result<()> {
    let fd = device.as_raw_fd();

    // SAFETY: fcntl operates on the valid descriptor owned by RawDevice.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }

    if flags & libc::O_NONBLOCK != 0 {
        return Ok(());
    }

    // SAFETY: F_SETFL updates status flags on the same valid descriptor.
    let result = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };

    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn is_activity_capable(device: &RawDevice) -> bool {
    let has_keys = device
        .supported_keys()
        .is_some_and(|keys| keys.iter().any(|key| key != Key::KEY_RESERVED));

    let has_relative = device.supported_relative_axes().is_some_and(|axes| {
        axes.contains(RelativeAxisType::REL_X)
            || axes.contains(RelativeAxisType::REL_Y)
            || axes.contains(RelativeAxisType::REL_WHEEL)
            || axes.contains(RelativeAxisType::REL_HWHEEL)
    });

    let has_absolute = device.supported_absolute_axes().is_some_and(|axes| {
        axes.contains(AbsoluteAxisType::ABS_X)
            || axes.contains(AbsoluteAxisType::ABS_Y)
            || axes.contains(AbsoluteAxisType::ABS_MT_POSITION_X)
            || axes.contains(AbsoluteAxisType::ABS_MT_POSITION_Y)
    });

    has_keys || has_relative || has_absolute
}

fn is_user_activity_event(event: InputEvent) -> bool {
    match event.kind() {
        // Value 1 is a new press. Releases and key-repeat do not extend idle time.
        InputEventKind::Key(_) => event.value() == 1,

        InputEventKind::RelAxis(axis) => {
            event.value() != 0
                && (axis == RelativeAxisType::REL_X
                    || axis == RelativeAxisType::REL_Y
                    || axis == RelativeAxisType::REL_WHEEL
                    || axis == RelativeAxisType::REL_HWHEEL)
        }

        InputEventKind::AbsAxis(axis) => {
            axis == AbsoluteAxisType::ABS_X
                || axis == AbsoluteAxisType::ABS_Y
                || axis == AbsoluteAxisType::ABS_MT_POSITION_X
                || axis == AbsoluteAxisType::ABS_MT_POSITION_Y
        }

        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::is_user_activity_event;
    use evdev::{AbsoluteAxisType, EventType, InputEvent, Key, RelativeAxisType};

    #[test]
    fn keyboard_press_is_activity_but_release_and_repeat_are_not() {
        assert!(is_user_activity_event(InputEvent::new(
            EventType::KEY,
            Key::KEY_A.code(),
            1
        )));
        assert!(!is_user_activity_event(InputEvent::new(
            EventType::KEY,
            Key::KEY_A.code(),
            0
        )));
        assert!(!is_user_activity_event(InputEvent::new(
            EventType::KEY,
            Key::KEY_A.code(),
            2
        )));
    }

    #[test]
    fn mouse_movement_and_wheel_are_activity() {
        assert!(is_user_activity_event(InputEvent::new(
            EventType::RELATIVE,
            RelativeAxisType::REL_X.0,
            1
        )));
        assert!(is_user_activity_event(InputEvent::new(
            EventType::RELATIVE,
            RelativeAxisType::REL_WHEEL.0,
            -1
        )));
    }

    #[test]
    fn touchpad_absolute_motion_is_activity() {
        assert!(is_user_activity_event(InputEvent::new(
            EventType::ABSOLUTE,
            AbsoluteAxisType::ABS_MT_POSITION_X.0,
            120
        )));
    }

    #[test]
    fn unrelated_events_are_ignored() {
        assert!(!is_user_activity_event(InputEvent::new(
            EventType::RELATIVE,
            RelativeAxisType::REL_X.0,
            0
        )));
        assert!(!is_user_activity_event(InputEvent::new(
            EventType::SYNCHRONIZATION,
            0,
            0
        )));
    }
}
