//! Native Windows Graphics Capture adapter.

use crate::video::{VideoCapture, VideoFrame};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use windows_capture::capture::{CaptureControl, Context, GraphicsCaptureApiHandler};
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
    error: SharedError,
    started: Instant,
}

impl GraphicsCaptureApiHandler for WindowsFrameHandler {
    type Flags = (SharedFrame, SharedError);
    type Error = String;

    fn new(ctx: Context<Self::Flags>) -> Result<Self, Self::Error> {
        Ok(Self {
            latest: ctx.flags.0,
            error: ctx.flags.1,
            started: Instant::now(),
        })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _capture_control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let mut buffer = frame.buffer().map_err(|e| e.to_string())?;

        let width = buffer.width();
        let height = buffer.height();
        let stride = buffer.row_pitch() as usize;

        // Windows capture is configured as BGRA8. Preserve row padding and
        // stride so the shared frame remains valid without an extra copy pass.
        let pixels = buffer.as_raw_buffer().to_vec();

        let captured = VideoFrame {
            width,
            height,
            stride,
            pixels,
            timestamp_ns: self.started.elapsed().as_nanos().min(i64::MAX as u128) as i64,
        };

        captured.validate().map_err(|e| e.to_string())?;

        *self.latest.lock().unwrap_or_else(|e| e.into_inner()) = Some(captured);
        Ok(())
    }
}

type WindowsControl = CaptureControl<WindowsFrameHandler, String>;

pub struct WindowsScreenCapture {
    control: Option<WindowsControl>,
    latest: SharedFrame,
    error: SharedError,
}

impl WindowsScreenCapture {
    /// Opens the native Windows picker for a display or application window.
    pub fn start() -> Result<Self, String> {
        let item = GraphicsCapturePicker::pick_item()
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Screen capture selection was cancelled.".to_string())?;

        let latest = Arc::new(Mutex::new(None));
        let error = Arc::new(Mutex::new(None));

        let settings = Settings::new(
            item,
            CursorCaptureSettings::Default,
            DrawBorderSettings::Default,
            SecondaryWindowSettings::Default,
            MinimumUpdateIntervalSettings::Default,
            DirtyRegionSettings::Default,
            ColorFormat::Bgra8,
            (Arc::clone(&latest), Arc::clone(&error)),
        );

        let control =
            WindowsFrameHandler::start_free_threaded(settings).map_err(|e| e.to_string())?;

        Ok(Self {
            control: Some(control),
            latest,
            error,
        })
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
        if let Some(control) = self.control.take() {
            if let Err(error) = control.stop() {
                *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(error.to_string());
            }
        }
    }
}

impl Drop for WindowsScreenCapture {
    fn drop(&mut self) {
        self.stop();
    }
}
