//! Built-in UI sounds, synthesized as small WAVs so the client ships
//! without audio assets. Per-event user overrides replace these in
//! the UI layer (see `Config::sound_overrides`).

/// (key, display label) for every sound event the client plays.
pub const SOUND_EVENTS: &[(&str, &str)] = &[
    ("ringtone", "Incoming call ringtone"),
    ("notification", "Message notification"),
    ("mention", "Mention notification"),
    ("sent", "Message sent"),
    ("join", "Someone joins voice"),
    ("leave", "Someone leaves voice"),
    ("connect", "You connect to voice"),
    ("disconnect", "You disconnect from voice"),
];

const RATE: u32 = 48_000;

/// One note: (frequency Hz, duration ms). `0.0` frequency is silence.
type Note = (f32, u32);

fn sequence(notes: &[Note], peak: f32) -> Vec<u8> {
    let total_ms: u32 = notes.iter().map(|n| n.1).sum();
    let total = (RATE as usize) * (total_ms as usize) / 1000;
    let mut samples = vec![0i16; total];
    let mut at = 0usize;
    for &(freq, ms) in notes {
        let n = (RATE as usize) * (ms as usize) / 1000;
        for i in 0..n {
            if at + i >= total {
                break;
            }
            let t = i as f32 / RATE as f32;
            let pos = i as f32 / n.max(1) as f32;
            // Soft attack, exponential-ish decay, gentle release so
            // looped ringtones don't click at the seam.
            let attack = (pos / 0.02).min(1.0);
            let decay = 0.25 + 0.75 * (1.0 - pos).powi(2);
            let release = if pos > 0.9 { (1.0 - pos) / 0.1 } else { 1.0 };
            let env = attack * decay * release;
            let tone = if freq <= 0.0 {
                0.0
            } else {
                let phase = 2.0 * std::f32::consts::PI * freq * t;
                phase.sin() + 0.3 * (2.0 * phase).sin()
            };
            let v = (tone * env * peak * 0.77).clamp(-1.0, 1.0);
            samples[at + i] = (v * i16::MAX as f32) as i16;
        }
        at += n;
    }
    wav_bytes(&samples)
}

fn wav_bytes(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&RATE.to_le_bytes());
    out.extend_from_slice(&(RATE * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// The built-in WAV for a sound event key (empty for unknown keys).
pub fn synth_wav(event: &str) -> Vec<u8> {
    match event {
        // Two-tone ding.
        "notification" => sequence(&[(1318.0, 90), (1760.0, 160)], 0.5),
        // Lower pop for mentions.
        "mention" => sequence(&[(740.0, 70), (1108.0, 110)], 0.5),
        "sent" => sequence(&[(1180.0, 45)], 0.35),
        "join" => sequence(&[(659.0, 80), (880.0, 120)], 0.45),
        "leave" => sequence(&[(880.0, 80), (659.0, 120)], 0.45),
        "connect" => sequence(&[(523.0, 70), (659.0, 70), (784.0, 130)], 0.45),
        "disconnect" => sequence(&[(784.0, 90), (659.0, 90), (523.0, 160)], 0.45),
        // Looping melodic ring phrase (seamless-ish decay per note).
        "ringtone" => sequence(
            &[
                (1046.0, 180), (1046.0, 180), (1046.0, 180), (784.0, 240),
                (0.0, 120),
                (1046.0, 180), (1046.0, 180), (1046.0, 180), (784.0, 240),
                (0.0, 160),
                (880.0, 180), (880.0, 180), (880.0, 180), (1046.0, 240),
                (0.0, 320),
            ],
            0.5,
        ),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_len(wav: &[u8]) -> usize {
        u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize
    }

    #[test]
    fn synthesized_sounds_are_valid_wavs() {
        for (key, _) in SOUND_EVENTS {
            let wav = synth_wav(key);
            assert!(wav.len() > 44, "{key} produced no samples");
            assert_eq!(&wav[0..4], b"RIFF", "{key}");
            assert_eq!(&wav[8..12], b"WAVE", "{key}");
            assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1, "{key} mono");
            assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), RATE, "{key} rate");
            assert_eq!(data_len(&wav) % 2, 0, "{key} even data");
            assert_eq!(data_len(&wav) + 44, wav.len(), "{key} sizes agree");
            // Not silence.
            let peak = wav[44..]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
                .max()
                .unwrap_or(0);
            assert!(peak > 1000, "{key} is audible (peak {peak})");
        }
        assert!(synth_wav("bogus").is_empty());
    }

    #[test]
    fn ringtone_loops_at_a_sane_length() {
        let wav = synth_wav("ringtone");
        let seconds = data_len(&wav) as f32 / 2.0 / RATE as f32;
        assert!((1.5..4.0).contains(&seconds), "ringtone is {seconds}s");
    }
}
