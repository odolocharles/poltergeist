//! Platform-selected native screen capture factory.

use crate::video::VideoCapture;

/// Start the native display/application capture picker for this platform.
pub fn start_display_capture() -> Result<Box<dyn VideoCapture>, String> {
    #[cfg(target_os = "linux")]
    {
        Ok(Box::new(crate::screen_capture::ScreenCapture::start()))
    }

    #[cfg(target_os = "macos")]
    {
        Ok(Box::new(
            crate::macos_screen_capture::MacScreenCapture::start()?,
        ))
    }

    #[cfg(target_os = "windows")]
    {
        Ok(Box::new(
            crate::windows_screen_capture::WindowsScreenCapture::start()?,
        ))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        Err("Screen capture is not supported on this platform.".into())
    }
}

/// Start capture of a specific native window where supported.
#[cfg(target_os = "linux")]
pub fn start_window_capture(id: pinray::SourceId) -> Result<Box<dyn VideoCapture>, String> {
    Ok(Box::new(
        crate::screen_capture::ScreenCapture::start_window(id),
    ))
}
