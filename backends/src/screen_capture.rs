use pinray::{
    CaptureEvent, CaptureSession, CaptureSource, PixelFormat, SourceId, VideoCaptureTarget,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// A CPU-accessible BGRA screen frame.
#[derive(Clone, Debug)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub pixels: Vec<u8>,
    pub timestamp_ns: i64,
}

/// A native application window that the current platform can capture.
#[derive(Clone, Debug)]
pub struct CaptureWindow {
    pub id: SourceId,
    pub title: String,
    pub app_name: Option<String>,
}

/// Enumerate capturable windows where the operating system exposes them.
/// Wayland intentionally returns no windows; its portal owns source selection.
pub fn available_windows() -> Result<Vec<CaptureWindow>, String> {
    let sources = pinray::enumerate_sources().map_err(|error| error.to_string())?;

    Ok(sources
        .into_iter()
        .filter_map(|source| match source {
            CaptureSource::Window(window) => Some(CaptureWindow {
                id: window.id,
                title: window.title,
                app_name: window.app_name,
            }),
            _ => None,
        })
        .collect())
}

pub struct ScreenCapture {
    receiver: Receiver<CapturedFrame>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
}

impl ScreenCapture {
    /// Start an authorized capture of the display selected by the system.
    ///
    /// On GNOME Wayland, the desktop portal presents the screen-sharing
    /// permission and source-selection dialog.
    /// Start capture using the operating system's default display/picker.
    pub fn start() -> Self {
        Self::start_with_target(VideoCaptureTarget::Display(SourceId::new("auto")))
    }

    /// Start capture of a specific native window.
    /// The ID must come from a fresh available_windows() call.
    pub fn start_window(id: SourceId) -> Self {
        Self::start_with_target(VideoCaptureTarget::Window(id))
    }

    fn start_with_target(target: VideoCaptureTarget) -> Self {
        let (sender, receiver) = mpsc::sync_channel(2);
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));

        let worker_stop = Arc::clone(&stop);
        let worker_error = Arc::clone(&error);

        let worker = thread::Builder::new()
            .name("poltergeist-screen-capture".into())
            .spawn(move || {
                let result = (|| -> Result<(), String> {
                    let mut session = CaptureSession::builder()
                        .video_target(target)
                        .pixel_format(PixelFormat::Bgra8888)
                        .frame_rate(Some(30))
                        .queue_depth(2)
                        .build()
                        .map_err(|e| e.to_string())?;

                    session.start().map_err(|e| e.to_string())?;

                    while !worker_stop.load(Ordering::Relaxed) {
                        match session.next_event(Some(Duration::from_millis(100))) {
                            Ok(CaptureEvent::Video(frame)) => {
                                let pixels = frame.to_tight_bytes().unwrap_or_default();

                                if pixels.is_empty() {
                                    continue;
                                }

                                let captured = CapturedFrame {
                                    width: frame.width,
                                    height: frame.height,
                                    stride: frame.width as usize * 4,
                                    pixels,
                                    timestamp_ns: frame.stream_time_ns,
                                };

                                match sender.try_send(captured) {
                                    Ok(()) => {}
                                    Err(mpsc::TrySendError::Full(_)) => {
                                        // Preview consumers should always get recent frames.
                                    }
                                    Err(mpsc::TrySendError::Disconnected(_)) => break,
                                }
                            }
                            Ok(CaptureEvent::End) => break,
                            Ok(_) => {}
                            Err(e) => return Err(e.to_string()),
                        }
                    }

                    session.stop().map_err(|e| e.to_string())?;
                    Ok(())
                })();

                if let Err(message) = result {
                    *worker_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
                }
            })
            .ok();

        if worker.is_none() {
            *error.lock().unwrap_or_else(|e| e.into_inner()) =
                Some("Could not start screen-capture worker.".into());
        }

        Self {
            receiver,
            stop,
            error,
            worker,
        }
    }

    /// Return the newest available frame, discarding older queued preview frames.
    pub fn latest_frame(&self) -> Option<CapturedFrame> {
        let mut latest = None;

        loop {
            match self.receiver.try_recv() {
                Ok(frame) => latest = Some(frame),
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }

        latest
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);

        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Drop for ScreenCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
