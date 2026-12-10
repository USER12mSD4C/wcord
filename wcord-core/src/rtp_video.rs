//! RTP depacketizers for Discord's video codecs.
//!
//! Discord sends video as standard RTP: VP8 (RFC 7741) or H264 (RFC 6184).
//! These reassemble payloads into complete frames/NAL units before decoding.
//! The RTP marker bit ends a video frame; callers pass it in.

/// VP8 payload descriptor reassembly.
#[derive(Default)]
pub struct Vp8Depacketizer {
    frame: Vec<u8>,
}

impl Vp8Depacketizer {
    /// Feed one RTP payload. Returns the complete frame when `marker` is set.
    pub fn push(&mut self, payload: &[u8], marker: bool) -> Option<Vec<u8>> {
        let first = *payload.first()?;
        let extended = first & 0x80 != 0;
        let start = first & 0x10 != 0;
        let mut offset = 1;
        if extended {
            let extension = *payload.get(1)?;
            offset = 2;
            if extension & 0x80 != 0 {
                // PictureID: 1 byte, or 2 when its high bit is set.
                let two = *payload.get(offset)? & 0x80 != 0;
                offset += if two { 2 } else { 1 };
            }
            if extension & 0x40 != 0 {
                offset += 1; // TL0PICIDX
            }
            if extension & 0x30 != 0 {
                offset += 1; // TID/KEYIDX
            }
        }
        if offset > payload.len() {
            return None;
        }
        if start && !self.frame.is_empty() {
            // A new frame started before the previous one ended: drop it.
            self.frame.clear();
        }
        self.frame.extend_from_slice(&payload[offset..]);
        if marker {
            return Some(std::mem::take(&mut self.frame));
        }
        None
    }
}

/// H264 depacketizer producing Annex-B NAL units.
#[derive(Default)]
pub struct H264Depacketizer {
    nal: Vec<u8>,
    fragmented: bool,
}

const START_CODE: [u8; 4] = [0, 0, 0, 1];

impl H264Depacketizer {
    /// Feed one RTP payload. Returns a complete Annex-B NAL unit when one
    /// finishes; aggregation packets (STAP-A) return all contained NALs.
    pub fn push(&mut self, payload: &[u8], marker: bool) -> Option<Vec<u8>> {
        let header = *payload.first()?;
        let nal_type = header & 0x1F;
        match nal_type {
            // Single NAL unit.
            1..=23 => {
                let mut out = START_CODE.to_vec();
                out.extend_from_slice(payload);
                Some(out)
            }
            // STAP-A: several NAL units with 16-bit lengths.
            24 => {
                let mut out = Vec::new();
                let mut offset = 1;
                while offset + 2 <= payload.len() {
                    let size = u16::from_be_bytes([payload[offset], payload[offset + 1]]) as usize;
                    offset += 2;
                    let end = offset + size;
                    if end > payload.len() {
                        break;
                    }
                    out.extend_from_slice(&START_CODE);
                    out.extend_from_slice(&payload[offset..end]);
                    offset = end;
                }
                (!out.is_empty()).then_some(out)
            }
            // FU-A fragmentation.
            28 => {
                let fragment = *payload.get(1)?;
                let start = fragment & 0x80 != 0;
                let end = fragment & 0x40 != 0;
                let reconstructed = (header & 0xE0) | (fragment & 0x1F);
                if start {
                    self.nal.clear();
                    self.nal.push(reconstructed);
                    self.fragmented = true;
                } else if !self.fragmented {
                    return None;
                }
                self.nal.extend_from_slice(payload.get(2..).unwrap_or_default());
                if end || marker {
                    self.fragmented = false;
                    let mut out = START_CODE.to_vec();
                    out.extend_from_slice(&self.nal);
                    self.nal.clear();
                    return Some(out);
                }
                None
            }
            _ => None,
        }
    }
}

/// VP8 packetizer: splits an encoded frame into RTP payloads with the
/// minimal payload descriptor (S on the first packet, no extensions).
#[derive(Default)]
pub struct Vp8Payloader;

impl Vp8Payloader {
    /// Packetize one VP8 frame. `max` is the largest RTP payload to emit.
    pub fn push(&mut self, frame: &[u8], max: usize) -> Vec<Vec<u8>> {
        let chunk = max.saturating_sub(1).max(1);
        let mut out = Vec::new();
        for (index, part) in frame.chunks(chunk).enumerate() {
            let mut payload = Vec::with_capacity(part.len() + 1);
            payload.push(if index == 0 { 0x10 } else { 0x00 });
            payload.extend_from_slice(part);
            out.push(payload);
        }
        out
    }
}

/// H264 packetizer: single NAL units when they fit, FU-A fragments otherwise
/// (RFC 6184). Input may be Annex-B (a start code is stripped).
#[derive(Default)]
pub struct H264Payloader;

impl H264Payloader {
    /// Packetize one NAL unit. `max` is the largest RTP payload to emit.
    pub fn push(&mut self, nal: &[u8], max: usize) -> Vec<Vec<u8>> {
        let nal = nal.strip_prefix(&START_CODE[..]).unwrap_or(nal);
        let nal = nal.strip_prefix(&START_CODE[1..]).unwrap_or(nal);
        if nal.is_empty() {
            return Vec::new();
        }
        if nal.len() <= max {
            return vec![nal.to_vec()];
        }
        let header = nal[0];
        let indicator = (header & 0xE0) | 28;
        let body = &nal[1..];
        let chunk = max.saturating_sub(2).max(1);
        let parts: Vec<&[u8]> = body.chunks(chunk).collect();
        let count = parts.len();
        parts
            .into_iter()
            .enumerate()
            .map(|(index, part)| {
                let mut fragment = (header & 0x1F) as u8;
                if index == 0 {
                    fragment |= 0x80;
                }
                if index + 1 == count {
                    fragment |= 0x40;
                }
                let mut payload = Vec::with_capacity(part.len() + 2);
                payload.push(indicator);
                payload.push(fragment);
                payload.extend_from_slice(part);
                payload
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vp8_reassembles_a_frame() {
        let mut depacketizer = Vp8Depacketizer::default();
        // Start-of-partition descriptor (S), then a continuation.
        assert!(depacketizer.push(&[0x10, b'h', b'e'], false).is_none());
        assert!(depacketizer.push(&[0x00, b'l', b'l', b'o'], false).is_none());
        assert_eq!(depacketizer.push(&[0x00, b'!'], true), Some(b"hello!".to_vec()));
    }

    #[test]
    fn vp8_skips_the_extended_descriptor() {
        let mut depacketizer = Vp8Depacketizer::default();
        // X=1, S=1, I=1, picture id with the two-byte flag.
        let packet = [0x90, 0x80, 0x80, 0x01, b'o', b'k'];
        assert_eq!(depacketizer.push(&packet, true), Some(b"ok".to_vec()));
    }

    #[test]
    fn h264_reassembles_fu_a() {
        let mut depacketizer = H264Depacketizer::default();
        // FU-A start: indicator type 28, fragment header S=1, original type 5.
        assert!(depacketizer.push(&[0x7c, 0x85, 1, 2], false).is_none());
        // FU-A end.
        let out = depacketizer.push(&[0x7c, 0x45, 3, 4], true).unwrap();
        assert_eq!(out, vec![0, 0, 0, 1, 0x65, 1, 2, 3, 4]);
    }

    #[test]
    fn h264_single_nal_gets_a_start_code() {
        let mut depacketizer = H264Depacketizer::default();
        let out = depacketizer.push(&[0x41, 9, 9], true).unwrap();
        assert_eq!(out, vec![0, 0, 0, 1, 0x41, 9, 9]);
    }

    #[test]
    fn vp8_payloader_round_trips_a_frame() {
        // Big enough to need several packets.
        let frame: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
        let payloads = Vp8Payloader.push(&frame, 1200);
        assert_eq!(payloads.len(), 3);
        assert!(payloads.iter().all(|payload| payload.len() <= 1200));
        let mut depacketizer = Vp8Depacketizer::default();
        let last = payloads.len() - 1;
        let mut out = None;
        for (index, payload) in payloads.iter().enumerate() {
            out = depacketizer.push(payload, index == last);
        }
        assert_eq!(out, Some(frame));
    }

    #[test]
    fn h264_small_nal_stays_single() {
        let nal = [0x41, 1, 2, 3];
        let payloads = H264Payloader.push(&nal, 1200);
        assert_eq!(payloads, vec![nal.to_vec()]);
    }

    #[test]
    fn h264_fu_a_round_trips_a_large_nal() {
        // IDR slice header (type 5) plus 3000 bytes of body.
        let mut nal = vec![0x65];
        nal.extend((0..3000).map(|i| (i % 253) as u8));
        let payloads = H264Payloader.push(&nal, 1200);
        assert!(payloads.len() >= 3);
        assert!(payloads.iter().all(|payload| payload.len() <= 1200));
        let mut depacketizer = H264Depacketizer::default();
        let last = payloads.len() - 1;
        let mut out = None;
        for (index, payload) in payloads.iter().enumerate() {
            out = depacketizer.push(payload, index == last);
        }
        let mut expected = START_CODE.to_vec();
        expected.extend_from_slice(&nal);
        assert_eq!(out, Some(expected));
    }

    #[test]
    fn h264_payloader_accepts_annex_b() {
        let payloads = H264Payloader.push(&[0, 0, 0, 1, 0x41, 7], 1200);
        assert_eq!(payloads, vec![vec![0x41, 7]]);
    }
}
