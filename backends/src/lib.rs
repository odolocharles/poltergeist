//! Per-platform backends. Each OS gets its own module behind `cfg`, so the
//! workspace compiles everywhere and a broken backend never affects another OS.

pub mod dry_run;

pub mod capture;
pub use capture::start_display_capture;
#[cfg(target_os = "linux")]
pub use capture::start_window_capture;

pub mod video;
pub mod video_recorder;
pub use video::{VideoCapture, VideoError, VideoFrame, VideoPixelFormat};
pub use video_recorder::{RecordingStats, RecordingStatus, VideoFrameSink, VideoRecorder};

#[cfg(target_os = "linux")]
pub mod accessibility;
#[cfg(target_os = "linux")]
pub mod activity;
#[cfg(target_os = "linux")]
pub mod linux;
#[cfg(target_os = "macos")]
pub mod macos;
#[cfg(target_os = "macos")]
pub mod macos_screen_capture;
#[cfg(target_os = "macos")]
pub use macos_screen_capture::MacScreenCapture;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub mod unsupported;
#[cfg(windows)]
pub mod windows;
#[cfg(windows)]
pub mod windows_screen_capture;
#[cfg(windows)]
pub use windows_screen_capture::WindowsScreenCapture;

#[cfg(target_os = "linux")]
pub use accessibility::{
    discover_accessible_applications, inspect_accessible_application, invoke_accessible_action,
    AccessibleApplication, AccessibleNode,
};
#[cfg(target_os = "linux")]
pub use activity::ActivityMonitor;
#[cfg(target_os = "linux")]
pub use linux::{SystemdInhibit as NativePower, UinputInput as NativeInput};
#[cfg(target_os = "macos")]
pub use macos::{MacInput as NativeInput, MacPower as NativePower};
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub use unsupported::{UnsupportedInput as NativeInput, UnsupportedPower as NativePower};
#[cfg(windows)]
pub use windows::{WindowsInput as NativeInput, WindowsPower as NativePower};

#[cfg(target_os = "linux")]
pub mod accessibility_recorder;

#[cfg(target_os = "linux")]
pub use accessibility_recorder::{AccessibilityRecorder, RecordedAccessibilityEvent};

#[cfg(target_os = "linux")]
pub mod recorder;

#[cfg(target_os = "linux")]
pub use recorder::{MouseRecorder, RecordedMouseEvent};

#[cfg(target_os = "linux")]
pub mod screen_capture;

pub mod mp4_recording;
pub use mp4_recording::Mp4FileSink;

pub mod video_session;
pub use video_session::VideoRecordingSession;
