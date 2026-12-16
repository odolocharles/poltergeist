// Linux physical mouse event recorder.
// Records relative pointer movement and mouse-button presses.
// Does not grab devices or suppress physical input.

use evdev::{raw_stream::RawDevice, InputEventKind, Key, RelativeAxisType};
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

const POLL_MS: i32 = 50;
const RESCAN: Duration = Duration::from_secs(2);

#[derive(Debug, Clone)]
pub enum RecordedMouseEvent {
    Move {
        dx: i32,
        dy: i32,
        elapsed_ms: u64,
    },
    Click {
        button: String,
        elapsed_ms: u64,
    },
    Scroll {
        horizontal: i32,
        vertical: i32,
        elapsed_ms: u64,
    },
    Key {
        key: String,
        elapsed_ms: u64,
    },
    KeyCombo {
        keys: Vec<String>,
        elapsed_ms: u64,
    },
}

pub struct MouseRecorder {
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl MouseRecorder {
    pub fn start(callback: Arc<dyn Fn(RecordedMouseEvent) + Send + Sync>) -> io::Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();

        let worker = thread::Builder::new()
            .name("poltergeist-mouse-recorder".into())
            .spawn(move || {
                recorder_loop(thread_stop, callback);
            })?;

        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for MouseRecorder {
    fn drop(&mut self) {
        self.stop();
    }
}

fn recorder_loop(stop: Arc<AtomicBool>, callback: Arc<dyn Fn(RecordedMouseEvent) + Send + Sync>) {
    let started = Instant::now();
    let mut pressed_modifiers: HashSet<Key> = HashSet::new();
    let mut used_modifiers: HashSet<Key> = HashSet::new();
    let mut pending_dx = 0_i32;
    let mut pending_dy = 0_i32;
    let mut pending_elapsed_ms = 0_u64;
    let mut pending_since: Option<Instant> = None;
    let mut devices: Vec<(PathBuf, RawDevice)> = Vec::new();
    let mut next_scan = Instant::now();

    while !stop.load(Ordering::Acquire) {
        if Instant::now() >= next_scan {
            discover(&mut devices);
            next_scan = Instant::now() + RESCAN;
        }

        if devices.is_empty() {
            thread::sleep(Duration::from_millis(POLL_MS as u64));
            continue;
        }

        let mut descriptors: Vec<libc::pollfd> = devices
            .iter()
            .map(|(_, device)| libc::pollfd {
                fd: device.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();

        let ready = unsafe {
            libc::poll(
                descriptors.as_mut_ptr(),
                descriptors.len() as libc::nfds_t,
                POLL_MS,
            )
        };

        if ready <= 0 {
            continue;
        }

        let mut remove = vec![false; devices.len()];

        for (index, descriptor) in descriptors.iter().enumerate() {
            if descriptor.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                remove[index] = true;
                continue;
            }

            if descriptor.revents & libc::POLLIN == 0 {
                continue;
            }

            match devices[index].1.fetch_events() {
                Ok(events) => {
                    for event in events {
                        let elapsed_ms = started.elapsed().as_millis() as u64;
                        let is_move = matches!(
                            event.kind(),
                            InputEventKind::RelAxis(RelativeAxisType::REL_X)
                                | InputEventKind::RelAxis(RelativeAxisType::REL_Y)
                        );

                        if !is_move {
                            flush_pending_move(
                                &callback,
                                &mut pending_dx,
                                &mut pending_dy,
                                &mut pending_elapsed_ms,
                                &mut pending_since,
                            );
                        }

                        match event.kind() {
                            InputEventKind::RelAxis(RelativeAxisType::REL_X) => {
                                pending_since.get_or_insert_with(Instant::now);
                                pending_dx = pending_dx.saturating_add(event.value());
                                pending_elapsed_ms = elapsed_ms;
                            }
                            InputEventKind::RelAxis(RelativeAxisType::REL_Y) => {
                                pending_since.get_or_insert_with(Instant::now);
                                pending_dy = pending_dy.saturating_add(event.value());
                                pending_elapsed_ms = elapsed_ms;
                            }
                            InputEventKind::RelAxis(RelativeAxisType::REL_WHEEL) => {
                                (callback)(RecordedMouseEvent::Scroll {
                                    horizontal: 0,
                                    vertical: event.value(),
                                    elapsed_ms,
                                });
                            }
                            InputEventKind::RelAxis(RelativeAxisType::REL_HWHEEL) => {
                                (callback)(RecordedMouseEvent::Scroll {
                                    horizontal: event.value(),
                                    vertical: 0,
                                    elapsed_ms,
                                });
                            }
                            InputEventKind::Key(key) => {
                                let button = match key {
                                    Key::BTN_LEFT => Some("left"),
                                    Key::BTN_RIGHT => Some("right"),
                                    Key::BTN_MIDDLE => Some("middle"),
                                    _ => None,
                                };

                                if let Some(button) = button {
                                    if event.value() == 1 {
                                        (callback)(RecordedMouseEvent::Click {
                                            button: button.into(),
                                            elapsed_ms,
                                        });
                                    }
                                    continue;
                                }

                                let Some(name) = recorded_key_name(key) else {
                                    continue;
                                };

                                if is_recorded_modifier(&name) {
                                    match event.value() {
                                        1 => {
                                            pressed_modifiers.insert(key);
                                        }
                                        0 => {
                                            pressed_modifiers.remove(&key);

                                            // A modifier that was never used in a
                                            // combination is a standalone key tap.
                                            if !used_modifiers.remove(&key) {
                                                (callback)(RecordedMouseEvent::Key {
                                                    key: name,
                                                    elapsed_ms,
                                                });
                                            }
                                        }
                                        _ => {}
                                    }
                                    continue;
                                }

                                if event.value() != 1 {
                                    continue;
                                }

                                let mut keys = Vec::new();
                                used_modifiers.extend(pressed_modifiers.iter().copied());

                                for modifier in ["Control", "Alt", "Shift", "Super"] {
                                    if pressed_modifiers.iter().any(|pressed| {
                                        recorded_key_name(*pressed).as_deref() == Some(modifier)
                                    }) {
                                        keys.push(modifier.to_string());
                                    }
                                }

                                if keys.is_empty() {
                                    (callback)(RecordedMouseEvent::Key {
                                        key: name,
                                        elapsed_ms,
                                    });
                                } else {
                                    keys.push(name);
                                    (callback)(RecordedMouseEvent::KeyCombo { keys, elapsed_ms });
                                }
                            }
                            _ => {}
                        }
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(_) => remove[index] = true,
            }
        }

        if pending_since.is_some_and(|since| since.elapsed() >= Duration::from_millis(12)) {
            flush_pending_move(
                &callback,
                &mut pending_dx,
                &mut pending_dy,
                &mut pending_elapsed_ms,
                &mut pending_since,
            );
        }

        let mut index = 0;
        devices.retain(|_| {
            let keep = !remove[index];
            index += 1;
            keep
        });
    }

    // Preserve the final movement when recording is stopped.
    flush_pending_move(
        &callback,
        &mut pending_dx,
        &mut pending_dy,
        &mut pending_elapsed_ms,
        &mut pending_since,
    );
}

fn flush_pending_move(
    callback: &Arc<dyn Fn(RecordedMouseEvent) + Send + Sync>,
    dx: &mut i32,
    dy: &mut i32,
    elapsed_ms: &mut u64,
    since: &mut Option<Instant>,
) {
    if since.is_none() {
        return;
    }

    // Ignore only movements whose combined displacement is less than 2 units.
    let distance_squared = (*dx as i64 * *dx as i64) + (*dy as i64 * *dy as i64);

    if distance_squared >= 4 {
        (callback)(RecordedMouseEvent::Move {
            dx: *dx,
            dy: *dy,
            elapsed_ms: *elapsed_ms,
        });
    }

    *dx = 0;
    *dy = 0;
    *elapsed_ms = 0;
    *since = None;
}

fn discover(devices: &mut Vec<(PathBuf, RawDevice)>) {
    let known: HashSet<PathBuf> = devices.iter().map(|(path, _)| path.clone()).collect();

    for (path, device) in evdev::raw_stream::enumerate() {
        if known.contains(&path) || is_virtual(&path, device.name()) {
            continue;
        }

        let keys = device.supported_keys();
        let mouse = keys.is_some_and(|keys| {
            keys.contains(Key::BTN_LEFT)
                || keys.contains(Key::BTN_RIGHT)
                || keys.contains(Key::BTN_MIDDLE)
        });
        let keyboard =
            keys.is_some_and(|keys| keys.contains(Key::KEY_A) && keys.contains(Key::KEY_ENTER));

        let axes = device.supported_relative_axes();
        let movement = axes.is_some_and(|axes| {
            axes.contains(RelativeAxisType::REL_X) && axes.contains(RelativeAxisType::REL_Y)
        });
        let scrolling = axes.is_some_and(|axes| {
            axes.contains(RelativeAxisType::REL_WHEEL)
                || axes.contains(RelativeAxisType::REL_HWHEEL)
        });

        if (keyboard || (mouse && movement) || (mouse && scrolling))
            && set_nonblocking(&device).is_ok()
        {
            devices.push((path, device));
        }
    }
}

fn is_recorded_modifier(name: &str) -> bool {
    matches!(name, "Control" | "Alt" | "Shift" | "Super")
}

fn recorded_key_name(key: Key) -> Option<String> {
    let name = format!("{key:?}");
    let name = name.strip_prefix("KEY_")?;

    let mapped = match name {
        "ESC" => "Escape",
        "ENTER" => "Enter",
        "TAB" => "Tab",
        "SPACE" => "Space",
        "BACKSPACE" => "Backspace",
        "DELETE" => "Delete",
        "LEFT" => "Left",
        "RIGHT" => "Right",
        "UP" => "Up",
        "DOWN" => "Down",
        "HOME" => "Home",
        "END" => "End",
        "PAGEUP" => "PageUp",
        "PAGEDOWN" => "PageDown",
        "LEFTSHIFT" | "RIGHTSHIFT" => "Shift",
        "LEFTCTRL" | "RIGHTCTRL" => "Control",
        "LEFTALT" | "RIGHTALT" => "Alt",
        "LEFTMETA" | "RIGHTMETA" => "Super",
        value if value.len() == 1 && value.as_bytes()[0].is_ascii_uppercase() => value,
        value if value.len() == 1 && value.as_bytes()[0].is_ascii_digit() => value,
        _ => return None,
    };

    Some(mapped.to_string())
}

fn is_virtual(path: &Path, name: Option<&str>) -> bool {
    if name.is_some_and(|n| n.to_ascii_lowercase().contains("poltergeist")) {
        return true;
    }

    let Some(event_name) = path.file_name() else {
        return false;
    };

    let sysfs = Path::new("/sys/class/input")
        .join(event_name)
        .join("device");

    std::fs::canonicalize(sysfs)
        .map(|p| p.starts_with("/sys/devices/virtual/input"))
        .unwrap_or(false)
}

fn set_nonblocking(device: &RawDevice) -> io::Result<()> {
    let fd = device.as_raw_fd();

    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(io::Error::last_os_error());
    }

    let result = unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) };

    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
