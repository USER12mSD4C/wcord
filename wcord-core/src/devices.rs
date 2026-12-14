//! Audio and video device discovery for the settings screen.
//!
//! PulseAudio/PipeWire devices are read from `pactl` (shipped by both sound
//! servers); cameras come from the V4L2 device nodes.

use std::io::Read;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run a command with a deadline (a hung pactl against a half-dead sound
/// server must not freeze the UI thread that enumerates devices).
/// Returns stdout only on a zero exit status.
fn run_with_timeout(program: &str, args: &[&str], timeout: Duration) -> Option<String> {
    let mut child = Command::new(program)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut out = String::new();
                if let Some(mut stdout) = child.stdout.take() {
                    let _ = stdout.read_to_string(&mut out);
                }
                return Some(out);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    }
}

fn run_pactl(args: &[&str]) -> Option<String> {
    run_with_timeout("pactl", args, Duration::from_secs(2))
}

/// Device names from `pactl list short sinks|sources`.
/// Each line is `index<TAB>name<TAB>driver<TAB>spec...`.
pub fn parse_pactl_devices(output: &str, skip_monitors: bool) -> Vec<String> {
    output
        .lines()
        .filter_map(|line| {
            let name = line.split_whitespace().nth(1)?;
            if skip_monitors && name.ends_with(".monitor") {
                return None;
            }
            Some(name.to_string())
        })
        .collect()
}

fn pactl(kind: &str) -> Vec<String> {
    let Some(output) = run_pactl(&["list", "short", kind]) else {
        return Vec::new();
    };
    parse_pactl_devices(&output, kind == "sources")
}

/// Playback devices (sinks) available to the sound server.
pub fn audio_outputs() -> Vec<String> {
    pactl("sinks")
}

/// Recording devices (sources), without monitor loopbacks.
pub fn audio_inputs() -> Vec<String> {
    pactl("sources")
}

/// The sound server's default recording device, if it has one.
///
/// `pa_simple_new` with a NULL device name fails on some PipeWire setups
/// ("No such entity"), so callers resolve the default explicitly.
pub fn default_input() -> Option<String> {
    pactl_default("Default Source")
}

/// The sound server's default playback device, if it has one.
pub fn default_output() -> Option<String> {
    pactl_default("Default Sink")
}

fn pactl_default(key: &str) -> Option<String> {
    let output = run_pactl(&["info"])?;
    parse_pactl_default(&output, key)
}

/// Read `Key: value` from `pactl info` output.
pub fn parse_pactl_default(output: &str, key: &str) -> Option<String> {
    let prefix = format!("{key}: ");
    output
        .lines()
        .find_map(|line| line.strip_prefix(&prefix).map(|value| value.trim().to_string()))
        .filter(|value| !value.is_empty())
}

/// Next entry in a device cycle: system default (None) -> each name -> None.
pub fn next_device(options: &[String], current: Option<&str>) -> Option<String> {
    match current {
        None => options.first().cloned(),
        Some(current) => match options.iter().position(|option| option == current) {
            Some(index) => options.get(index + 1).cloned(),
            // A device that disappeared falls back to the system default.
            None => None,
        },
    }
}

/// Camera device nodes.
pub fn cameras() -> Vec<String> {
    (0..10)
        .map(|index| format!("/dev/video{index}"))
        .filter(|path| std::path::Path::new(path).exists())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_with_timeout_bounds_hung_programs() {
        // Missing binary fails fast.
        assert_eq!(run_with_timeout("wcord-definitely-not-a-program", &[], Duration::from_secs(2)), None);
        // Non-zero exit is a failure.
        assert_eq!(run_with_timeout("false", &[], Duration::from_secs(2)), None);
        // A program that sleeps past the deadline is killed, not waited on.
        let started = Instant::now();
        assert_eq!(run_with_timeout("sleep", &["10"], Duration::from_millis(60)), None);
        assert!(started.elapsed() < Duration::from_secs(2), "killed promptly: {:?}", started.elapsed());
        // A quick success returns its stdout.
        assert_eq!(run_with_timeout("echo", &["hello"], Duration::from_secs(2)), Some("hello\n".to_string()));
    }

    #[test]
    fn pactl_output_lists_device_names() {
        let output = "\
48\talsa_output.pci-0000_00_1f.3.analog-stereo\tPipeWire\ts16le 2ch 48000Hz\tIDLE
50\talsa_output.usb-headset.analog-stereo\tPipeWire\ts16le 2ch 48000Hz\tSUSPENDED
";
        assert_eq!(
            parse_pactl_devices(output, false),
            vec!["alsa_output.pci-0000_00_1f.3.analog-stereo", "alsa_output.usb-headset.analog-stereo"]
        );
    }

    #[test]
    #[ignore = "reads the local sound server"]
    fn lists_the_local_audio_devices() {
        let outputs = audio_outputs();
        let inputs = audio_inputs();
        eprintln!("outputs: {outputs:?}");
        eprintln!("inputs: {inputs:?}");
        eprintln!("cameras: {:?}", cameras());
        assert!(!outputs.is_empty(), "no playback devices");
    }

    #[test]
    fn pactl_info_yields_default_devices() {
        let info = "Server Name: PulseAudio (on PipeWire 1.6.12)\nDefault Sink: alsa_output.speakers\nDefault Source: alsa_input.mic\n";
        assert_eq!(parse_pactl_default(info, "Default Sink"), Some("alsa_output.speakers".into()));
        assert_eq!(parse_pactl_default(info, "Default Source"), Some("alsa_input.mic".into()));
        assert_eq!(parse_pactl_default(info, "Default Video"), None);
        assert_eq!(parse_pactl_default("Default Source: \n", "Default Source"), None);
    }

    #[test]
    fn device_cycle_wraps_through_the_default() {
        let options = vec!["speakers".to_string(), "headset".to_string()];
        assert_eq!(next_device(&options, None), Some("speakers".into()));
        assert_eq!(next_device(&options, Some("speakers")), Some("headset".into()));
        assert_eq!(next_device(&options, Some("headset")), None);
        assert_eq!(next_device(&options, Some("gone")), None);
        assert_eq!(next_device(&[], None), None);
    }

    #[test]
    fn monitor_sources_are_skipped() {
        let output = "\
40\talsa_input.usb-mic.mono-fallback\tPipeWire\ts16le 1ch 48000Hz\tRUNNING
41\talsa_output.speakers.monitor\tPipeWire\ts16le 2ch 48000Hz\tIDLE
";
        assert_eq!(parse_pactl_devices(output, true), vec!["alsa_input.usb-mic.mono-fallback"]);
        assert_eq!(parse_pactl_devices("", true), Vec::<String>::new());
    }
}
