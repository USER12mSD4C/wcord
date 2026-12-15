//! Minimal in-app audio player.
//!
//! `libmpg123` decodes MP3 files and PulseAudio plays them, on a worker
//! thread so the UI never blocks. Commands are a channel; playback stops at
//! the next small buffer when asked.

use crate::Waker;
use std::ffi::CString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

/// Signed 16-bit PCM (mpg123_enc_enum).
const MPG123_ENC_SIGNED_16: i32 = 0xD0;
const MPG123_OK: i32 = 0;
const MPG123_DONE: i32 = -12;
const MPG123_NEW_FORMAT: i32 = -11;

#[repr(C)]
struct MpgHandle {
    _private: [u8; 0],
}

#[link(name = "mpg123")]
extern "C" {
    fn mpg123_init() -> i32;
    fn mpg123_new(decoder: *const i8, error: *mut i32) -> *mut MpgHandle;
    fn mpg123_open(handle: *mut MpgHandle, path: *const i8) -> i32;
    fn mpg123_getformat(handle: *mut MpgHandle, rate: *mut i64, channels: *mut i32, encoding: *mut i32) -> i32;
    fn mpg123_format_none(handle: *mut MpgHandle) -> i32;
    fn mpg123_format(handle: *mut MpgHandle, rate: i64, channels: i32, encodings: i32) -> i32;
    fn mpg123_read(handle: *mut MpgHandle, out: *mut u8, size: usize, done: *mut usize) -> i32;
    fn mpg123_close(handle: *mut MpgHandle) -> i32;
    fn mpg123_delete(handle: *mut MpgHandle);
}

use crate::pulse::{pa_simple_drain, pa_simple_free, pa_simple_write, PaChannelMap, PaSampleSpec};

#[derive(Debug, Clone)]
pub enum PlayerCommand {
    Play { url: String, name: String },
    /// Play a local file after anything already queued (UI sounds);
    /// failures are silent and no events are emitted.
    PlayLocal { path: std::path::PathBuf },
    Stop,
    Shutdown,
}

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    Started { name: String },
    Finished,
    Error(String),
}

/// Handle to the playback worker. Cheap to keep on the app struct.
pub struct AudioPlayer {
    commands: Sender<PlayerCommand>,
    events: Receiver<PlayerEvent>,
    stop: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
}

impl AudioPlayer {
    pub fn spawn(waker: Waker) -> Self {
        let (commands, command_rx) = channel();
        let (event_tx, events) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = stop.clone();
        let volume = Arc::new(AtomicU32::new(1000));
        let worker_volume = volume.clone();
        std::thread::Builder::new()
            .name("wcord-audio".into())
            .spawn(move || run_worker(command_rx, event_tx, worker_stop, worker_volume, waker))
            .expect("spawn audio thread");
        Self { commands, events, stop, volume }
    }

    /// Playback volume 0.0..=1.0, applied per chunk (live-adjustable).
    pub fn set_volume(&self, volume: f32) {
        let milli = (volume.clamp(0.0, 1.0) * 1000.0).round() as u32;
        self.volume.store(milli, Ordering::Relaxed);
    }

    pub fn volume(&self) -> f32 {
        self.volume.load(Ordering::Relaxed) as f32 / 1000.0
    }

    pub fn play(&self, url: String, name: String) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(PlayerCommand::Play { url, name });
    }

    /// Queue a local sound file (UI ding/ringtone one-shot).
    pub fn play_local(&self, path: std::path::PathBuf) {
        let _ = self.commands.send(PlayerCommand::PlayLocal { path });
    }

    /// Shared volume handle for standalone playback threads.
    pub fn volume_arc(&self) -> Arc<AtomicU32> {
        self.volume.clone()
    }

    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }

    /// Finished playback events since the last call.
    pub fn events(&self) -> Vec<PlayerEvent> {
        let mut out = Vec::new();
        loop {
            match self.events.try_recv() {
                Ok(event) => out.push(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        out
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.commands.send(PlayerCommand::Shutdown);
    }
}

fn run_worker(
    commands: Receiver<PlayerCommand>,
    events: Sender<PlayerEvent>,
    stop: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    waker: Waker,
) {
    while let Ok(command) = commands.recv() {
        match command {
            PlayerCommand::Play { url, name } => {
                stop.store(false, Ordering::Relaxed);
                let _ = events.send(PlayerEvent::Started { name: name.clone() });
                waker();
                let result = download(&url).and_then(|path| {
                    // mpg123 is the light path for MP3; voice messages, ogg,
                    // wav and m4a go through the ffmpeg decoder.
                    let result = play_mp3(&path, &stop, &volume).or_else(|_| {
                        if stop.load(Ordering::Relaxed) {
                            Ok(())
                        } else {
                            crate::video::play_audio_file(&path, &stop, &volume)
                        }
                    });
                    let _ = std::fs::remove_file(&path);
                    result
                });
                match result {
                    Ok(()) => {
                        if !stop.load(Ordering::Relaxed) {
                            let _ = events.send(PlayerEvent::Finished);
                        }
                    }
                    Err(error) => {
                        if !stop.load(Ordering::Relaxed) {
                            let _ = events.send(PlayerEvent::Error(error));
                        }
                    }
                }
                waker();
            }
            PlayerCommand::PlayLocal { path } => {
                stop.store(false, Ordering::Relaxed);
                let result = play_mp3(&path, &stop, &volume).or_else(|_| {
                    if stop.load(Ordering::Relaxed) {
                        Ok(())
                    } else {
                        crate::video::play_audio_file(&path, &stop, &volume)
                    }
                });
                if let Err(error) = result {
                    log::debug!("sound playback failed: {error}");
                }
                waker();
            }
            PlayerCommand::Stop => stop.store(true, Ordering::Relaxed),
            PlayerCommand::Shutdown => break,
        }
    }
}

fn download(url: &str) -> Result<PathBuf, String> {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(30))
        .user_agent("wcord/0.1 (native Discord client)")
        .build();
    let response = agent.get(url).call().map_err(|error| format!("download: {error}"))?;
    let mut hash: u32 = 0x811c_9dc5;
    for byte in url.as_bytes() {
        hash ^= *byte as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let dir = crate::config::cache_dir().join("audio");
    std::fs::create_dir_all(&dir).map_err(|error| format!("cache dir: {error}"))?;
    let path = dir.join(format!("{hash:08x}.media"));
    let mut file = std::fs::File::create(&path).map_err(|error| format!("create: {error}"))?;
    std::io::copy(&mut response.into_reader(), &mut file).map_err(|error| format!("save: {error}"))?;
    Ok(path)
}

fn play_mp3(path: &std::path::Path, stop: &AtomicBool, volume: &AtomicU32) -> Result<(), String> {
    unsafe {
        mpg123_init();
        let mut error = 0i32;
        let handle = mpg123_new(std::ptr::null(), &mut error);
        if handle.is_null() {
            return Err(format!("mpg123 init failed ({error})"));
        }
        let c_path = CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "bad path".to_string())?;
        if mpg123_open(handle, c_path.as_ptr()) != MPG123_OK {
            mpg123_delete(handle);
            return Err("could not open the audio file".into());
        }
        let (mut rate, mut channels, mut encoding) = (0i64, 0i32, 0i32);
        if mpg123_getformat(handle, &mut rate, &mut channels, &mut encoding) != MPG123_OK {
            mpg123_close(handle);
            mpg123_delete(handle);
            return Err("unknown audio format".into());
        }
        // Ask for plain signed 16-bit PCM at the file's native rate.
        mpg123_format_none(handle);
        mpg123_format(handle, rate, channels, MPG123_ENC_SIGNED_16);

        let spec = PaSampleSpec { format: 3 /* S16LE */, rate: rate as u32, channels: channels as u8 };
        let mut map = PaChannelMap { channels: channels as u8, map: [0; 32] };
        for (index, entry) in map.map.iter_mut().enumerate().take(channels as usize) {
            *entry = index as i32 + 1;
        }
        let stream = crate::pulse::pa_simple_new_timeout(
            "wcord",
            1, // playback
            None,
            "attachment",
            &spec,
            &map,
            Duration::from_secs(2),
        );
        let Some(stream) = stream else {
            mpg123_close(handle);
            mpg123_delete(handle);
            return Err("audio output unavailable".into());
        };

        let mut buffer = vec![0u8; 8192];
        let mut result = Ok(());
        loop {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let mut done = 0usize;
            let status = mpg123_read(handle, buffer.as_mut_ptr(), buffer.len(), &mut done);
            if done > 0 {
                crate::video::scale_pcm16(&mut buffer[..done], volume.load(Ordering::Relaxed));
                let mut write_error = 0i32;
                if pa_simple_write(stream, buffer.as_ptr(), done, &mut write_error) < 0 {
                    result = Err(format!("audio write failed ({write_error})"));
                    break;
                }
            }
            match status {
                MPG123_OK | MPG123_NEW_FORMAT => {}
                MPG123_DONE => break,
                _ => {
                    if done == 0 {
                        result = Err("audio decode failed".into());
                        break;
                    }
                }
            }
        }
        if result.is_ok() {
            let mut drain_error = 0i32;
            pa_simple_drain(stream, &mut drain_error);
        }
        pa_simple_free(stream);
        mpg123_close(handle);
        mpg123_delete(handle);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Real playback check: `WCORD_AUDIO_FILE=song.mp3 cargo test -p wcord-core plays_a_real_mp3 -- --ignored`
    #[test]
    #[ignore = "needs an audio server and WCORD_AUDIO_FILE"]
    fn plays_a_real_mp3() {
        let path = std::env::var("WCORD_AUDIO_FILE").expect("WCORD_AUDIO_FILE");
        let stop = AtomicBool::new(false);
        play_mp3(std::path::Path::new(&path), &stop, &AtomicU32::new(1000)).expect("playback");
    }

    /// `WCORD_AUDIO_FILE=voice.ogg cargo test -p wcord-core plays_a_real_audio_file -- --ignored`
    #[test]
    #[ignore = "needs an audio server and WCORD_AUDIO_FILE"]
    fn plays_a_real_audio_file() {
        let path = std::env::var("WCORD_AUDIO_FILE").expect("WCORD_AUDIO_FILE");
        let stop = AtomicBool::new(false);
        crate::video::play_audio_file(std::path::Path::new(&path), &stop, &AtomicU32::new(1000)).expect("audio playback");
    }

    #[test]
    fn events_drain_without_blocking() {
        let waker: Waker = Arc::new(|| {});
        let player = AudioPlayer::spawn(waker);
        assert!(player.events().is_empty());
        player.stop();
    }
}
