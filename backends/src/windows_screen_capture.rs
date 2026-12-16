//! Native Windows Graphics Capture adapter.

use crate::video::{VideoCapture, VideoFrame};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;
use windows::core::HRESULT;
use windows::Win32::Foundation::{ERROR_INVALID_THREAD_ID, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
use windows_capture::capture::{Context, GraphicsCaptureApiHandler};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::InternalCaptureControl;
use windows_capture::graphics_capture_picker::GraphicsCapturePicker;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};

type SharedFrame = Arc<Mutex<Option<VideoFrame>>>;
type SharedError = Arc<Mutex<Option<String>>>;

struct WindowsFrameHandler {
    latest: SharedFrame,
    started: Instant,
}

impl GraphicsCaptureApiHandler for WindowsFrameHandler {
    type Flags = SharedFrame;
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            latest: ctx.flags,
            started: Instant::now(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let mut buffer = frame.buffer().map_err(|e| e.to_string())?;

        let captured = VideoFrame {
            width: buffer.width(),
            height: buffer.height(),
            stride: buffer.row_pitch() as usize,
            pixels: buffer.as_raw_buffer().to_vec(),
            timestamp_ns: self.started.elapsed().as_nanos().min(i64::MAX as u128) as i64,
        };

        captured.validate().map_err(|e| e.to_string())?;

        *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(captured);
        Ok(())
    }
}

pub struct WindowsScreenCapture {
    latest: SharedFrame,
    error: SharedError,
    worker_thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl WindowsScreenCapture {
    /// Opens the native Windows picker for a display or application window.
    pub fn start() -> Result<Self, String> {
        let latest = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));

        let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();

        let worker_latest = Arc::clone(&latest);
        let worker_error = Arc::clone(&error);

        let worker = thread::Builder::new()
            .name("poltergeist-windows-capture".into())
            .spawn(move || {
                let item = match GraphicsCapturePicker::pick_item() {
                    Ok(Some(item)) => item,
                    Ok(None) => {
                        let _ =
                            ready_tx.send(Err("Screen capture selection was cancelled.".into()));
                        return;
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e.to_string()));
                        return;
                    }
                };

                let settings = Settings::new(
                    item,
                    CursorCaptureSettings::Default,
                    DrawBorderSettings::Default,
                    SecondaryWindowSettings::Default,
                    MinimumUpdateIntervalSettings::Default,
                    DirtyRegionSettings::Default,
                    ColorFormat::Bgra8,
                    worker_latest,
                );

                let thread_id = unsafe { GetCurrentThreadId() };

                if ready_tx.send(Ok(thread_id)).is_err() {
                    return;
                }

                if let Err(e) = WindowsFrameHandler::start(settings) {
                    *worker_error.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                }
            })
            .map_err(|e| e.to_string())?;

        match ready_rx.recv() {
            Ok(Ok(worker_thread_id)) => Ok(Self {
                latest,
                error,
                worker_thread_id,
                worker: Some(worker),
            }),
            Ok(Err(e)) => {
                let _ = worker.join();
                Err(e)
            }
            Err(e) => {
                let _ = worker.join();
                Err(e.to_string())
            }
        }
    }
}

impl VideoCapture for WindowsScreenCapture {
    fn latest_frame(&self) -> Option<VideoFrame> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn capture_error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            loop {
                match unsafe {
                    PostThreadMessageW(
                        self.worker_thread_id,
                        WM_QUIT,
                        WPARAM::default(),
                        LPARAM::default(),
                    )
                } {
                    Ok(()) => break,
                    Err(e) => {
                        if worker.is_finished() {
                            break;
                        }

                        if e.code() != HRESULT::from_win32(ERROR_INVALID_THREAD_ID.0) {
                            *self.error.lock().unwrap_or_else(|e| e.into_inner()) =
                                Some(format!("Could not stop screen capture thread: {e}"));
                            return;
                        }

                        thread::yield_now();
                    }
                }
            }

            if worker.join().is_err() {
                *self.error.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some("Screen capture thread panicked.".into());
            }
        }
    }
}

impl Drop for WindowsScreenCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
