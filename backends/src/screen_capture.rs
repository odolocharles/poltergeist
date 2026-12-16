use pinray::{
    CaptureEvent, CaptureSession, CaptureSource, PinrayError, PixelFormat, SourceId,
    VideoCaptureTarget,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Backwards-compatible name for the shared video frame.
pub use crate::video::VideoFrame as CapturedFrame;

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
    latest: Arc<Mutex<Option<CapturedFrame>>>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    worker: Option<JoinHandle<()>>,
}

impl ScreenCapture {
    /// Start an authorized capture of the display selected by the system.
    ///
    /// The desktop portal presents the screen-sharing permission and
    /// source-selection dialog on compatible Wayland desktops.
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
        let latest = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));

        let worker_latest = Arc::clone(&latest);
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

                    // Keep the capture loop separate so every exit path attempts
                    // to stop the native session before returning.
                    let capture_result = (|| -> Result<(), String> {
                        while !worker_stop.load(Ordering::Relaxed) {
                            match session.next_event(Some(Duration::from_millis(100))) {
                                Ok(CaptureEvent::Video(frame)) => {
                                    let pixels = frame.to_tight_bytes().ok_or_else(|| {
                                        "Could not convert captured frame to BGRA pixels."
                                            .to_string()
                                    })?;

                                    if pixels.is_empty() {
                                        return Err(
                                            "Capture backend returned an empty video frame.".into(),
                                        );
                                    }

                                    let captured = CapturedFrame {
                                        width: frame.width,
                                        height: frame.height,
                                        stride: frame.width as usize * 4,
                                        pixels,
                                        timestamp_ns: frame.stream_time_ns,
                                    };

                                    captured.validate().map_err(|e| e.to_string())?;

                                    *worker_latest.lock().unwrap_or_else(|e| e.into_inner()) =
                                        Some(captured);
                                }
                                Ok(CaptureEvent::End) => {
                                    if !worker_stop.load(Ordering::Relaxed) {
                                        return Err("Screen capture stream ended.".into());
                                    }
                                    break;
                                }
                                Ok(_) => {}
                                // A timeout only means no frame arrived during
                                // this polling interval. Keep the PipeWire
                                // session alive and wait for the next event.
                                Err(PinrayError::Timeout(_)) => continue,
                                Err(e) => return Err(e.to_string()),
                            }
                        }
                        Ok(())
                    })();

                    let stop_result = session.stop().map_err(|e| e.to_string());

                    match (capture_result, stop_result) {
                        (Err(capture_error), _) => Err(capture_error),
                        (Ok(()), Err(stop_error)) => Err(stop_error),
                        (Ok(()), Ok(())) => Ok(()),
                    }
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
            latest,
            stop,
            error,
            worker,
        }
    }

    /// Return a copy of the latest frame without consuming it.
    ///
    /// Preview and recording can independently read the same frame.
    pub fn latest_frame(&self) -> Option<CapturedFrame> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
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

impl crate::video::VideoCapture for ScreenCapture {
    fn latest_frame(&self) -> Option<crate::video::VideoFrame> {
        ScreenCapture::latest_frame(self)
    }

    fn capture_error(&self) -> Option<String> {
        ScreenCapture::error(self)
    }

    fn stop(&mut self) {
        ScreenCapture::stop(self);
    }
}
