//! Outgoing video: screen capture, H264 encoding and NAL extraction.
//!
//! Capture and encoding run in an `ffmpeg` child process (x11grab or any
//! other input); its Annex-B H264 output is split into NAL units here and
//! handed to the RTP payloader in [`crate::rtp_video`].

use std::collections::VecDeque;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdout, Command, Stdio};

/// Put a pipe fd into non-blocking mode. Used so a wedged ffmpeg cannot
/// pin the thread reading/writing its pipes forever: readers poll a stop
/// flag, and writers (the loopback preview) fail instead of stalling the
/// share thread when the child stops consuming.
pub(crate) fn set_nonblocking(fd: std::os::fd::RawFd) {
    extern "C" {
        fn fcntl(fd: i32, cmd: i32, arg: i32) -> i32;
    }
    const F_GETFL: i32 = 3;
    const F_SETFL: i32 = 4;
    const O_NONBLOCK: i32 = 0o4000;
    unsafe {
        let flags = fcntl(fd, F_GETFL, 0);
        if flags >= 0 {
            fcntl(fd, F_SETFL, flags | O_NONBLOCK);
        }
    }
}

/// The 3-byte Annex-B start code `00 00 01` (a 4-byte code is the same with
/// one extra leading zero).
fn find_start_code(data: &[u8], from: usize) -> Option<usize> {
    let mut index = from;
    while index + 3 <= data.len() {
        if data[index] == 0 && data[index + 1] == 0 && data[index + 2] == 1 {
            return Some(index);
        }
        index += 1;
    }
    None
}

/// Incremental Annex-B splitter: feed arbitrary byte chunks, get complete
/// NAL units (without start codes) back.
#[derive(Default)]
pub struct AnnexBSplitter {
    buffer: Vec<u8>,
}

impl AnnexBSplitter {
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        self.buffer.extend_from_slice(data);
        let mut units = Vec::new();
        loop {
            let Some(start) = find_start_code(&self.buffer, 0) else { break };
            let body = start + 3;
            let Some(next) = find_start_code(&self.buffer, body) else { break };
            // Trailing zero bytes belong to the next start code.
            let mut end = next;
            while end > body && self.buffer[end - 1] == 0 {
                end -= 1;
            }
            if end > body {
                units.push(self.buffer[body..end].to_vec());
            }
            self.buffer.drain(..next);
        }
        units
    }

    /// The last NAL unit when the stream ends without a following start code.
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        let start = find_start_code(&self.buffer, 0)?;
        let mut end = self.buffer.len();
        while end > start + 3 && self.buffer[end - 1] == 0 {
            end -= 1;
        }
        let unit = (end > start + 3).then(|| self.buffer[start + 3..end].to_vec());
        self.buffer.clear();
        unit
    }
}

/// An ffmpeg process encoding H264 (Annex-B) to stdout.
pub struct H264Encoder {
    child: Child,
    stdout: ChildStdout,
    splitter: AnnexBSplitter,
    pending: VecDeque<Vec<u8>>,
}

impl H264Encoder {
    /// Spawn ffmpeg with `input` arguments (for example [`x11_input`]).
    /// `fps` sets the keyframe interval to two seconds.
    pub fn spawn(input: &[String], fps: u32) -> Result<Self, String> {
        Self::spawn_with(input, fps, Stdio::null())
    }

    /// Spawn ffmpeg reading raw I420 frames from stdin. The returned writer
    /// accepts frames of `width * height * 3 / 2` bytes.
    pub fn spawn_raw(
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<(Self, std::process::ChildStdin), String> {
        let input: Vec<String> = [
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv420p",
            "-video_size",
            &format!("{width}x{height}"),
            "-framerate",
            &fps.to_string(),
            "-i",
            "-",
        ]
        .iter()
        .map(|arg| arg.to_string())
        .collect();
        let mut encoder = Self::spawn_with(&input, fps, Stdio::piped())?;
        let stdin = encoder.child.stdin.take().ok_or("ffmpeg: no stdin")?;
        Ok((encoder, stdin))
    }

    fn spawn_with(input: &[String], fps: u32, stdin: Stdio) -> Result<Self, String> {
        let gop = (fps.max(1) * 2).to_string();
        let mut command = Command::new("ffmpeg");
        command.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        command.args(input);
        command.args([
            "-an",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-tune",
            "zerolatency",
            "-profile:v",
            "baseline",
            "-pix_fmt",
            "yuv420p",
            "-g",
            &gop,
            "-keyint_min",
            &gop,
            "-sc_threshold",
            "0",
            "-bf",
            "0",
            "-f",
            "h264",
            "pipe:1",
        ]);
        let mut child = command
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| format!("ffmpeg: {error}"))?;
        // Drain stderr into the log: encoder failures used to vanish into
        // /dev/null, leaving a black share with no diagnostic.
        if let Some(stderr) = child.stderr.take() {
            std::thread::Builder::new()
                .name("wcord-ffmpeg-log".into())
                .spawn(move || {
                    use std::io::{BufRead, BufReader};
                    let reader = BufReader::new(stderr);
                    for line in reader.lines() {
                        match line {
                            Ok(line) if !line.trim().is_empty() => log::debug!("ffmpeg: {line}"),
                            _ => break,
                        }
                    }
                })
                .ok();
        }
        let stdout = child.stdout.take().ok_or("ffmpeg: no stdout")?;
        // Non-blocking so next_nal_until can observe a stop request while
        // ffmpeg is wedged producing nothing (a plain blocking read would
        // pin the share thread - and leak the encoder child - forever).
        set_nonblocking(stdout.as_raw_fd());
        Ok(Self { child, stdout, splitter: AnnexBSplitter::default(), pending: VecDeque::new() })
    }

    /// The next complete NAL unit, blocking until the encoder produces one.
    pub fn next_nal(&mut self) -> Option<Vec<u8>> {
        self.next_nal_until(&|| false)
    }

    /// Like [`Self::next_nal`], but returns `None` promptly when `stop`
    /// fires, even if ffmpeg is wedged and producing nothing. The caller
    /// drops the encoder afterwards, whose `Drop` kills the child - with
    /// a blocking read that drop could never be reached.
    pub fn next_nal_until(&mut self, stop: &dyn Fn() -> bool) -> Option<Vec<u8>> {
        loop {
            if let Some(unit) = self.pending.pop_front() {
                return Some(unit);
            }
            if stop() {
                return None;
            }
            let mut chunk = [0u8; 8192];
            match self.stdout.read(&mut chunk) {
                Ok(0) => {
                    self.pending.extend(self.splitter.flush());
                    return self.pending.pop_front();
                }
                Ok(len) => self.pending.extend(self.splitter.push(&chunk[..len])),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(_) => {
                    self.pending.extend(self.splitter.flush());
                    return self.pending.pop_front();
                }
            }
        }
    }
}

impl Drop for H264Encoder {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// ffmpeg input arguments capturing a V4L2 camera device.
pub fn v4l2_input(device: &str, size: (u32, u32), fps: u32) -> Vec<String> {
    [
        "-f",
        "v4l2",
        "-video_size",
        &format!("{}x{}", size.0, size.1),
        "-framerate",
        &fps.to_string(),
        "-i",
        device,
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect()
}

/// ffmpeg input arguments capturing an X11 screen region.
pub fn x11_input(display: &str, offset: (i32, i32), size: (u32, u32), fps: u32) -> Vec<String> {
    [
        "-f",
        "x11grab",
        "-framerate",
        &fps.to_string(),
        "-video_size",
        &format!("{}x{}", size.0, size.1),
        "-i",
        &format!("{display}+{},{}", offset.0, offset.1),
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rtp_video::{H264Depacketizer, H264Payloader};

    #[test]
    fn splitter_handles_chunked_annex_b() {
        let stream = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let mut splitter = AnnexBSplitter::default();
        let mut units = Vec::new();
        // Feed one byte at a time: start codes span chunks.
        for byte in stream {
            units.extend(splitter.push(&[byte]));
        }
        units.extend(splitter.flush());
        assert_eq!(units, vec![vec![0x67, 1, 2], vec![0x68, 3], vec![0x65, 4, 5]]);
    }

    #[test]
    fn splitter_keeps_an_incomplete_unit_buffered() {
        let mut splitter = AnnexBSplitter::default();
        assert!(splitter.push(&[0, 0, 1, 0x41, 9]).is_empty());
        assert_eq!(splitter.flush(), Some(vec![0x41, 9]));
    }

    #[test]
    fn x11_input_has_capture_arguments() {
        let args = x11_input(":1", (0, 0), (1280, 720), 30);
        assert_eq!(args[0..2], ["-f".to_string(), "x11grab".to_string()]);
        assert!(args.contains(&"1280x720".to_string()));
        assert!(args.contains(&":1+0,0".to_string()));
        assert!(args.contains(&"30".to_string()));
    }

    #[test]
    fn v4l2_input_has_capture_arguments() {
        let args = v4l2_input("/dev/video2", (1280, 720), 30);
        assert_eq!(args[0..2], ["-f".to_string(), "v4l2".to_string()]);
        assert!(args.contains(&"1280x720".to_string()));
        assert_eq!(args[args.len() - 1], "/dev/video2");
        assert!(args.contains(&"30".to_string()));
    }

    #[test]
    fn splitter_output_feeds_the_rtp_payloader() {
        let stream = [0, 0, 1, 0x41, 1, 2, 3];
        let mut splitter = AnnexBSplitter::default();
        let mut units = splitter.push(&stream);
        units.extend(splitter.flush());
        assert_eq!(units.len(), 1);
        let payloads = H264Payloader.push(&units[0], 1200);
        let mut depacketizer = H264Depacketizer::default();
        let mut out = None;
        let last = payloads.len() - 1;
        for (index, payload) in payloads.iter().enumerate() {
            out = depacketizer.push(payload, index == last);
        }
        assert_eq!(out, Some(vec![0, 0, 0, 1, 0x41, 1, 2, 3]));
    }

    /// Captures the local X11 display through x11grab.
    #[test]
    #[ignore = "captures the local X11 display"]
    fn captures_the_x11_screen() {
        let display = std::env::var("DISPLAY").unwrap_or_default();
        if display.is_empty() {
            return;
        }
        let mut encoder =
            H264Encoder::spawn(&x11_input(&display, (0, 0), (640, 480), 15), 15).expect("encoder");
        let mut nals = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while std::time::Instant::now() < deadline {
            if encoder.next_nal().is_some() {
                nals += 1;
            }
        }
        assert!(nals > 0, "no NALs from x11 capture on {display}");
    }

    /// A wedged encoder (ffmpeg alive but producing nothing because no
    /// frames are being fed) must not pin the reader: once the stop flag
    /// fires, next_nal_until returns None promptly. With a blocking read
    /// this test would hang forever.
    #[test]
    fn next_nal_until_returns_when_stopped_without_input() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let (mut encoder, _stdin) = H264Encoder::spawn_raw(320, 240, 15).expect("encoder");
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flipper = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200));
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            })
        };
        let started = std::time::Instant::now();
        let unit = encoder.next_nal_until(&|| stop.load(std::sync::atomic::Ordering::Relaxed));
        assert!(unit.is_none(), "stopped without input must yield no NAL");
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "returned promptly: {:?}", started.elapsed());
        flipper.join().expect("flipper thread");
    }

    /// Needs the ffmpeg binary with libx264; generates a test pattern so no
    /// display is required.
    #[test]
    fn encoder_produces_sps_and_an_idr() {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }
        let input: Vec<String> = ["-f", "lavfi", "-i", "testsrc=size=160x120:rate=15:duration=1"]
            .iter()
            .map(|arg| arg.to_string())
            .collect();
        let mut encoder = H264Encoder::spawn(&input, 15).expect("encoder");
        let mut units = Vec::new();
        while let Some(unit) = encoder.next_nal() {
            units.push(unit);
        }
        assert!(units.iter().any(|unit| unit[0] & 0x1F == 7), "SPS");
        assert!(units.iter().any(|unit| unit[0] & 0x1F == 5), "IDR");
    }
}
