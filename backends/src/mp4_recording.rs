//! Cross-platform H.264 / MP4 recording sink.

use crate::video::{VideoError, VideoFrame};
use crate::video_recorder::VideoFrameSink;
use muxfin::api::{Muxer, MuxerBuilder, VideoCodec};
use openh264::encoder::Encoder;
use openh264::formats::{BgraSliceU8, YUVBuffer};
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// File writer that makes muxer flushes durable on disk.
struct SyncFile(File);

impl Write for SyncFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.0.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()?;
        self.0.sync_all()
    }
}

impl Seek for SyncFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.0.seek(position)
    }
}

impl Drop for SyncFile {
    fn drop(&mut self) {
        let _ = self.0.sync_all();
    }
}

pub struct Mp4FileSink {
    path: PathBuf,
    file: Option<File>,
    encoder: Option<Encoder>,
    muxer: Option<Muxer<SyncFile>>,
    frame_rate: u32,
    width: Option<u32>,
    height: Option<u32>,
    first_timestamp_ns: Option<i64>,
    last_pts: f64,
    frames_written: u64,
    finished: bool,
}

impl Mp4FileSink {
    pub fn create(path: impl AsRef<Path>, frame_rate: u32) -> Result<Self, VideoError> {
        if frame_rate == 0 || frame_rate > 120 {
            return Err(VideoError::Recording(
                "Frame rate must be between 1 and 120 FPS".into(),
            ));
        }

        let path = path.as_ref().to_path_buf();

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| VideoError::Recording(e.to_string()))?;
        }

        let file = File::create(&path).map_err(|e| VideoError::Recording(e.to_string()))?;

        Ok(Self {
            path,
            file: Some(file),
            encoder: None,
            muxer: None,
            frame_rate,
            width: None,
            height: None,
            first_timestamp_ns: None,
            last_pts: -1.0,
            frames_written: 0,
            finished: false,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    fn initialize(&mut self, frame: &VideoFrame) -> Result<(), VideoError> {
        if frame.width % 2 != 0 || frame.height % 2 != 0 {
            return Err(VideoError::InvalidFrame(
                "H.264 recording requires even frame dimensions".into(),
            ));
        }

        let encoder =
            Encoder::new().map_err(|e| VideoError::Recording(format!("H.264 encoder: {e}")))?;

        let file = self
            .file
            .take()
            .ok_or_else(|| VideoError::Recording("MP4 output file is unavailable".into()))?;

        let muxer = MuxerBuilder::new(SyncFile(file))
            .video(
                VideoCodec::H264,
                frame.width,
                frame.height,
                self.frame_rate as f64,
            )
            .build()
            .map_err(|e| VideoError::Recording(format!("MP4 muxer: {e}")))?;

        self.width = Some(frame.width);
        self.height = Some(frame.height);
        self.encoder = Some(encoder);
        self.muxer = Some(muxer);
        self.first_timestamp_ns = Some(frame.timestamp_ns);

        Ok(())
    }
}

impl VideoFrameSink for Mp4FileSink {
    fn write_frame(&mut self, frame: &VideoFrame) -> Result<(), VideoError> {
        frame.validate()?;

        if self.encoder.is_none() {
            self.initialize(frame)?;
        }

        if self.width != Some(frame.width) || self.height != Some(frame.height) {
            return Err(VideoError::InvalidFrame(
                "Frame resolution changed during recording".into(),
            ));
        }

        let row_bytes = frame.width as usize * 4;
        let packed_len = row_bytes
            .checked_mul(frame.height as usize)
            .ok_or_else(|| VideoError::InvalidFrame("Frame is too large".into()))?;

        let mut packed = Vec::with_capacity(packed_len);

        for row in 0..frame.height as usize {
            let start = row * frame.stride;
            packed.extend_from_slice(&frame.pixels[start..start + row_bytes]);
        }

        let mut source = YUVBuffer::new(frame.width as usize, frame.height as usize);
        source.read_bgra8(BgraSliceU8::new(
            &packed,
            (frame.width as usize, frame.height as usize),
        ));

        let (encoded, keyframe) = {
            let encoder = self
                .encoder
                .as_mut()
                .ok_or_else(|| VideoError::Recording("H.264 encoder was not initialized".into()))?;

            let bitstream = encoder
                .encode(&source)
                .map_err(|e| VideoError::Recording(format!("H.264 encoding: {e}")))?;

            let encoded = bitstream.to_vec();
            let keyframe = contains_idr_nal(&encoded);
            (encoded, keyframe)
        };

        if encoded.is_empty() {
            return Ok(());
        }

        let origin = self.first_timestamp_ns.unwrap_or(frame.timestamp_ns);
        let elapsed_ns = frame.timestamp_ns.saturating_sub(origin).max(0);
        let mut pts = elapsed_ns as f64 / 1_000_000_000.0;

        // The MP4 muxer requires strictly increasing presentation timestamps.
        if pts <= self.last_pts {
            pts = self.last_pts + 1.0 / self.frame_rate as f64;
        }

        self.muxer
            .as_mut()
            .ok_or_else(|| VideoError::Recording("MP4 muxer is unavailable".into()))?
            .write_video(pts, &encoded, keyframe)
            .map_err(|e| VideoError::Recording(format!("MP4 write: {e}")))?;

        self.last_pts = pts;
        self.frames_written += 1;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), VideoError> {
        if self.frames_written == 0 {
            return Err(VideoError::Recording(
                "Recording contains no encoded video frames".into(),
            ));
        }

        if let Some(mut muxer) = self.muxer.take() {
            muxer
                .finish_in_place()
                .map_err(|e| VideoError::Recording(format!("MP4 finalization: {e}")))?;
        }

        if let Some(file) = self.file.take() {
            file.sync_all()
                .map_err(|e| VideoError::Recording(format!("Saving MP4: {e}")))?;
        }

        self.finished = true;
        Ok(())
    }
}

impl Drop for Mp4FileSink {
    fn drop(&mut self) {
        if !self.finished {
            self.muxer.take();
            self.encoder.take();
            self.file.take();
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn contains_idr_nal(data: &[u8]) -> bool {
    let mut i = 0;

    while i + 3 < data.len() {
        let start_len = if data[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if data[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };

        let nal_header = i + start_len;
        if nal_header < data.len() && data[nal_header] & 0x1f == 5 {
            return true;
        }

        i = nal_header.saturating_add(1);
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_h264_idr_nal_with_four_byte_start_code() {
        assert!(contains_idr_nal(&[0, 0, 0, 1, 0x65, 0x88]));
    }

    #[test]
    fn detects_h264_idr_nal_with_three_byte_start_code() {
        assert!(contains_idr_nal(&[0, 0, 1, 0x65, 0x88]));
    }

    #[test]
    fn rejects_non_idr_nal() {
        assert!(!contains_idr_nal(&[0, 0, 0, 1, 0x41, 0x88]));
    }

    #[test]
    fn rejects_empty_bitstream() {
        assert!(!contains_idr_nal(&[]));
    }
}
