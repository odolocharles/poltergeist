//! Coordinates native capture and the shared video recording pipeline.

use crate::video::{VideoCapture, VideoError, VideoFrame};
use crate::video_recorder::{RecordingStats, VideoFrameSink, VideoRecorder};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

const SESSION_RECORDING: u8 = 1;
const SESSION_PAUSED: u8 = 2;
const SESSION_STOPPING: u8 = 3;
const SESSION_STOPPED: u8 = 4;
const SESSION_FAILED: u8 = 5;

struct SessionShared {
    status: AtomicU8,
    stop: AtomicBool,
    error: Mutex<Option<String>>,
    stats: Mutex<RecordingStats>,
    latest_frame: Mutex<Option<VideoFrame>>,
}

pub struct VideoRecordingSession {
    shared: Arc<SessionShared>,
    worker: Option<JoinHandle<()>>,
}

impl VideoRecordingSession {
    /// Start recording frames from an already-authorized native capture.
    pub fn start(
        mut capture: Box<dyn VideoCapture>,
        sink: Box<dyn VideoFrameSink>,
    ) -> Result<Self, VideoError> {
        let shared = Arc::new(SessionShared {
            status: AtomicU8::new(SESSION_RECORDING),
            stop: AtomicBool::new(false),
            error: Mutex::new(None),
            stats: Mutex::new(RecordingStats::default()),
            latest_frame: Mutex::new(None),
        });

        let worker_shared = Arc::clone(&shared);

        let worker = thread::Builder::new()
            .name("poltergeist-video-session".into())
            .spawn(move || {
                let mut recorder = match VideoRecorder::start(sink) {
                    Ok(recorder) => recorder,
                    Err(error) => {
                        set_error(&worker_shared, error.to_string());
                        worker_shared
                            .status
                            .store(SESSION_FAILED, Ordering::Release);
                        capture.stop();
                        return;
                    }
                };

                let mut last_timestamp = None;
                let mut paused = false;
                let mut failed = false;

                while !worker_shared.stop.load(Ordering::Acquire) {
                    let requested_status = worker_shared.status.load(Ordering::Acquire);

                    if requested_status == SESSION_PAUSED && !paused {
                        if let Err(error) = recorder.pause() {
                            set_error(&worker_shared, error.to_string());
                            failed = true;
                            break;
                        }
                        paused = true;
                    } else if requested_status == SESSION_RECORDING && paused {
                        if let Err(error) = recorder.resume() {
                            set_error(&worker_shared, error.to_string());
                            failed = true;
                            break;
                        }
                        paused = false;
                    }

                    if !paused {
                        if let Some(frame) = capture.latest_frame() {
                            if last_timestamp != Some(frame.timestamp_ns) {
                                last_timestamp = Some(frame.timestamp_ns);

                                *worker_shared
                                    .latest_frame
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = Some(frame.clone());

                                if let Err(error) = recorder.submit_frame(frame) {
                                    set_error(&worker_shared, error.to_string());
                                    failed = true;
                                    break;
                                }
                            }
                        }
                    }

                    if let Some(error) = capture.capture_error() {
                        set_error(&worker_shared, error);
                        failed = true;
                        break;
                    }

                    *worker_shared
                        .stats
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = recorder.stats();

                    thread::sleep(Duration::from_millis(16));
                }

                worker_shared
                    .status
                    .store(SESSION_STOPPING, Ordering::Release);
                capture.stop();

                if let Err(error) = recorder.stop() {
                    set_error(&worker_shared, error.to_string());
                    failed = true;
                }

                *worker_shared
                    .stats
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = recorder.stats();

                worker_shared.status.store(
                    if failed {
                        SESSION_FAILED
                    } else {
                        SESSION_STOPPED
                    },
                    Ordering::Release,
                );
            })
            .map_err(|error| VideoError::Recording(error.to_string()))?;

        Ok(Self {
            shared,
            worker: Some(worker),
        })
    }

    pub fn pause(&self) {
        if self.shared.status.load(Ordering::Acquire) == SESSION_RECORDING {
            self.shared.status.store(SESSION_PAUSED, Ordering::Release);
        }
    }

    pub fn resume(&self) {
        if self.shared.status.load(Ordering::Acquire) == SESSION_PAUSED {
            self.shared
                .status
                .store(SESSION_RECORDING, Ordering::Release);
        }
    }

    pub fn status(&self) -> &'static str {
        match self.shared.status.load(Ordering::Acquire) {
            SESSION_RECORDING => "recording",
            SESSION_PAUSED => "paused",
            SESSION_STOPPING => "stopping",
            SESSION_STOPPED => "stopped",
            SESSION_FAILED => "failed",
            _ => "starting",
        }
    }

    pub fn stats(&self) -> RecordingStats {
        *self.shared.stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Return the most recently sampled frame for the live preview.
    pub fn latest_frame(&self) -> Option<VideoFrame> {
        self.shared
            .latest_frame
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn stop(&mut self) -> Result<RecordingStats, VideoError> {
        self.shared.stop.store(true, Ordering::Release);

        if let Some(worker) = self.worker.take() {
            worker
                .join()
                .map_err(|_| VideoError::Recording("Video recording session panicked".into()))?;
        }

        if let Some(error) = self.error() {
            return Err(VideoError::Recording(error));
        }

        Ok(self.stats())
    }
}

fn set_error(shared: &SessionShared, error: String) {
    *shared.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
}

impl Drop for VideoRecordingSession {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}
