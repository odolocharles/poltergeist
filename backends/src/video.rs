//! Platform-independent video capture contracts.
//!
//! Operating-system adapters deliver frames through this shared interface.
//! Frames use tightly packed BGRA8888 pixels and monotonic nanosecond timestamps.

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VideoPixelFormat {
    Bgra8888,
}

#[derive(Clone, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub pixels: Vec<u8>,
    pub timestamp_ns: i64,
}

impl VideoFrame {
    pub const FORMAT: VideoPixelFormat = VideoPixelFormat::Bgra8888;

    pub fn validate(&self) -> Result<(), VideoError> {
        if self.width == 0 || self.height == 0 {
            return Err(VideoError::InvalidFrame(
                "Frame dimensions are empty".into(),
            ));
        }

        let minimum_stride = self.width as usize * 4;
        if self.stride < minimum_stride {
            return Err(VideoError::InvalidFrame("Frame stride is too small".into()));
        }

        let required = self
            .stride
            .checked_mul(self.height as usize)
            .ok_or_else(|| VideoError::InvalidFrame("Frame size overflow".into()))?;

        if self.pixels.len() < required {
            return Err(VideoError::InvalidFrame(
                "Frame pixel buffer is incomplete".into(),
            ));
        }

        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum VideoError {
    Capture(String),
    InvalidFrame(String),
    Recording(String),
}

impl fmt::Display for VideoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Capture(message) => write!(f, "Capture error: {message}"),
            Self::InvalidFrame(message) => write!(f, "Invalid video frame: {message}"),
            Self::Recording(message) => write!(f, "Recording error: {message}"),
        }
    }
}

impl std::error::Error for VideoError {}

/// Common lifecycle implemented by each operating-system capture adapter.
pub trait VideoCapture: Send {
    /// Return the newest available frame, discarding stale preview frames.
    fn latest_frame(&self) -> Option<VideoFrame>;

    /// Return a capture failure, if one occurred.
    fn capture_error(&self) -> Option<String>;

    /// Stop capture and release operating-system resources.
    fn stop(&mut self);
}
