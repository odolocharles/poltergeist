//! Shared recording lifecycle for all native screen-capture backends.

use crate::video::{VideoError, VideoFrame};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

const CREATED: u8 = 0;
const RECORDING: u8 = 1;
const PAUSED: u8 = 2;
const STOPPING: u8 = 3;
const STOPPED: u8 = 4;
const FAILED: u8 = 5;

const FRAME_QUEUE_CAPACITY: usize = 12;

pub trait VideoFrameSink: Send + 'static {
    fn write_frame(&mut self, frame: &VideoFrame) -> Result<(), VideoError>;
    fn finish(&mut self) -> Result<(), VideoError>;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordingStatus {
    Created,
    Recording,
    Paused,
    Stopping,
    Stopped,
    Failed,
}

impl RecordingStatus {
    fn from_value(value: u8) -> Self {
        match value {
            CREATED => Self::Created,
            RECORDING => Self::Recording,
            PAUSED => Self::Paused,
            STOPPING => Self::Stopping,
            STOPPED => Self::Stopped,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct RecordingStats {
    pub frames_written: u64,
    pub frames_dropped: u64,
}

enum Command {
    Frame(VideoFrame),
    Pause,
    Resume,
    Stop,
}

struct Shared {
    status: AtomicU8,
    written: AtomicU64,
    dropped: AtomicU64,
    error: Mutex<Option<String>>,
}

pub struct VideoRecorder {
    sender: SyncSender<Command>,
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl VideoRecorder {
    /// Start the recording worker with a platform-independent frame sink.
    pub fn start(mut sink: Box<dyn VideoFrameSink>) -> Result<Self, VideoError> {
        let (sender, receiver) = mpsc::sync_channel(FRAME_QUEUE_CAPACITY);

        let shared = Arc::new(Shared {
            status: AtomicU8::new(RECORDING),
            written: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            error: Mutex::new(None),
        });

        let worker_shared = Arc::clone(&shared);

        let worker = thread::Builder::new()
            .name("poltergeist-video-recorder".into())
            .spawn(move || {
                let mut failed = false;
                let mut paused = false;

                while let Ok(command) = receiver.recv() {
                    match command {
                        Command::Frame(frame) => {
                            if !paused {
                                match sink.write_frame(&frame) {
                                    Ok(()) => {
                                        worker_shared.written.fetch_add(1, Ordering::Relaxed);
                                    }
                                    Err(error) => {
                                        *worker_shared
                                            .error
                                            .lock()
                                            .unwrap_or_else(|e| e.into_inner()) =
                                            Some(error.to_string());
                                        failed = true;
                                        break;
                                    }
                                }
                            }
                        }
                        Command::Pause => paused = true,
                        Command::Resume => paused = false,
                        Command::Stop => break,
                    }
                }

                if let Err(error) = sink.finish() {
                    let mut stored_error = worker_shared
                        .error
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());

                    // Preserve the original frame-writing failure when
                    // finalization also fails.
                    if stored_error.is_none() {
                        *stored_error = Some(error.to_string());
                    }
                    failed = true;
                }

                worker_shared
                    .status
                    .store(if failed { FAILED } else { STOPPED }, Ordering::Release);
            })
            .map_err(|error| VideoError::Recording(error.to_string()))?;

        Ok(Self {
            sender,
            shared,
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> RecordingStatus {
        RecordingStatus::from_value(self.shared.status.load(Ordering::Acquire))
    }

    /// Submit a frame without blocking the capture callback.
    /// Returns false when paused or when the bounded queue is full.
    pub fn submit_frame(&self, frame: VideoFrame) -> Result<bool, VideoError> {
        if self.status() != RecordingStatus::Recording {
            return Ok(false);
        }

        frame.validate()?;

        match self.sender.try_send(Command::Frame(frame)) {
            Ok(()) => Ok(true),
            Err(TrySendError::Full(_)) => {
                self.shared.dropped.fetch_add(1, Ordering::Relaxed);
                Ok(false)
            }
            Err(TrySendError::Disconnected(_)) => {
                Err(VideoError::Recording("Recording worker has stopped".into()))
            }
        }
    }

    pub fn pause(&self) -> Result<(), VideoError> {
        if self.status() != RecordingStatus::Recording {
            return Ok(());
        }

        self.sender
            .send(Command::Pause)
            .map_err(|e| VideoError::Recording(e.to_string()))?;
        self.shared.status.store(PAUSED, Ordering::Release);
        Ok(())
    }

    pub fn resume(&self) -> Result<(), VideoError> {
        if self.status() != RecordingStatus::Paused {
            return Ok(());
        }

        self.sender
            .send(Command::Resume)
            .map_err(|e| VideoError::Recording(e.to_string()))?;
        self.shared.status.store(RECORDING, Ordering::Release);
        Ok(())
    }

    pub fn stats(&self) -> RecordingStats {
        RecordingStats {
            frames_written: self.shared.written.load(Ordering::Relaxed),
            frames_dropped: self.shared.dropped.load(Ordering::Relaxed),
        }
    }

    pub fn error(&self) -> Option<String> {
        self.shared
            .error
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn stop(&mut self) -> Result<(), VideoError> {
        if let Some(worker) = self.worker.take() {
            self.shared.status.store(STOPPING, Ordering::Release);
            let _ = self.sender.send(Command::Stop);

            worker
                .join()
                .map_err(|_| VideoError::Recording("Recording worker panicked".into()))?;
        }

        if let Some(error) = self.error() {
            return Err(VideoError::Recording(error));
        }

        Ok(())
    }
}

impl Drop for VideoRecorder {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestSink {
        written: Arc<AtomicUsize>,
        finished: Arc<AtomicUsize>,
    }

    impl VideoFrameSink for TestSink {
        fn write_frame(&mut self, _frame: &VideoFrame) -> Result<(), VideoError> {
            self.written.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn finish(&mut self) -> Result<(), VideoError> {
            self.finished.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
    }

    #[test]
    fn recorder_starts_and_stops_cleanly() {
        let written = Arc::new(AtomicUsize::new(0));
        let finished = Arc::new(AtomicUsize::new(0));

        let sink = TestSink {
            written: Arc::clone(&written),
            finished: Arc::clone(&finished),
        };

        let mut recorder = VideoRecorder::start(Box::new(sink)).unwrap();
        assert_eq!(recorder.status(), RecordingStatus::Recording);

        recorder.pause().unwrap();
        assert_eq!(recorder.status(), RecordingStatus::Paused);

        recorder.resume().unwrap();
        assert_eq!(recorder.status(), RecordingStatus::Recording);

        recorder.stop().unwrap();
        assert_eq!(recorder.status(), RecordingStatus::Stopped);
        assert_eq!(finished.load(Ordering::Relaxed), 1);
    }
}
