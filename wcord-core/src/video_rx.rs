//! Video receive pipeline: SSRC attribution, RTP depacketization and decode.
//!
//! The voice loop decrypts each RTP payload with DAVE (per sender), then
//! hands it here. Frames come back as RGBA ready for yhandi's image atlas.

use crate::rtp_video::{H264Depacketizer, Vp8Depacketizer};
use crate::video::{RawVideoDecoder, VideoFrame};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoCodec {
    Vp8,
    H264,
}

/// Maps the SSRCs of a voice session's video tracks to user ids. DAVE keys
/// are per sender, so decryption and attribution both need this.
#[derive(Default)]
pub struct VideoSsrcMap {
    users: HashMap<u32, u64>,
}

impl VideoSsrcMap {
    pub fn assign(&mut self, ssrc: u32, user_id: u64) {
        self.users.insert(ssrc, user_id);
    }

    pub fn user(&self, ssrc: u32) -> Option<u64> {
        self.users.get(&ssrc).copied()
    }

    /// Drop every track of a user who left.
    pub fn remove_user(&mut self, user_id: u64) {
        self.users.retain(|_, user| *user != user_id);
    }
}

pub struct VideoReceiver {
    codec: VideoCodec,
    vp8: Vp8Depacketizer,
    h264: H264Depacketizer,
    decoder: Option<RawVideoDecoder>,
    /// NAL units of the access unit currently being assembled.
    access_unit: Vec<u8>,
}

impl VideoReceiver {
    pub fn new(codec: VideoCodec) -> Self {
        Self {
            codec,
            vp8: Vp8Depacketizer::default(),
            h264: H264Depacketizer::default(),
            decoder: None,
            access_unit: Vec::new(),
        }
    }

    fn decoder(&mut self) -> Result<&mut RawVideoDecoder, String> {
        if self.decoder.is_none() {
            let name = match self.codec {
                VideoCodec::Vp8 => "vp8",
                VideoCodec::H264 => "h264",
            };
            self.decoder = Some(RawVideoDecoder::new(name)?);
        }
        Ok(self.decoder.as_mut().expect("decoder was just created"))
    }

    /// Feed one decrypted RTP payload. Returns a frame when one completes.
    pub fn push(&mut self, payload: &[u8], marker: bool) -> Result<Option<VideoFrame>, String> {
        let codec = self.codec;
        let complete = match codec {
            VideoCodec::Vp8 => self.vp8.push(payload, marker),
            VideoCodec::H264 => self.h264.push(payload, marker),
        };
        let Some(data) = complete else { return Ok(None) };
        // The H264 decoder wants a whole access unit, not one NAL at a time.
        self.access_unit.extend_from_slice(&data);
        if !marker {
            return Ok(None);
        }
        let access_unit = std::mem::take(&mut self.access_unit);
        self.decoder()?.push(&access_unit)
    }

    /// Flush at the end of a stream (or after the last packet of an AU).
    pub fn flush(&mut self) -> Result<Vec<VideoFrame>, String> {
        if !self.access_unit.is_empty() {
            let access_unit = std::mem::take(&mut self.access_unit);
            let _ = self.decoder()?.push(&access_unit)?;
        }
        match &mut self.decoder {
            Some(decoder) => decoder.flush(),
            None => Ok(Vec::new()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssrc_map_tracks_users() {
        let mut map = VideoSsrcMap::default();
        map.assign(10, 1);
        map.assign(11, 1);
        map.assign(12, 2);
        assert_eq!(map.user(11), Some(1));
        map.remove_user(1);
        assert_eq!(map.user(10), None);
        assert_eq!(map.user(12), Some(2));
    }

    /// Split an Annex-B stream into NAL units.
    fn annex_b_nals(bytes: &[u8]) -> Vec<&[u8]> {
        let mut starts = Vec::new();
        let mut index = 0;
        while index + 3 <= bytes.len() {
            if bytes[index] == 0 && bytes[index + 1] == 0 && bytes[index + 2] == 1 {
                starts.push(index + 3);
                index += 3;
            } else {
                index += 1;
            }
        }
        let mut nals = Vec::new();
        for (position, start) in starts.iter().enumerate() {
            let end = match starts.get(position + 1) {
                // A four-byte start code has one more leading zero.
                Some(next) if *next >= 4 && bytes[next - 4] == 0 => next - 4,
                Some(next) => next - 3,
                None => bytes.len(),
            };
            if end > *start {
                nals.push(&bytes[*start..end]);
            }
        }
        nals
    }

    /// Fragment a NAL into FU-A RTP payloads.
    fn fu_a_packets(nal: &[u8], chunk: usize) -> Vec<Vec<u8>> {
        assert!(nal.len() > 1);
        let indicator = (nal[0] & 0xE0) | 28;
        let kind = nal[0] & 0x1F;
        let body = &nal[1..];
        let mut packets = Vec::new();
        let mut offset = 0;
        while offset < body.len() {
            let end = (offset + chunk).min(body.len());
            let start = offset == 0;
            let last = end == body.len();
            let mut packet = vec![indicator, kind | if start { 0x80 } else { 0 } | if last { 0x40 } else { 0 }];
            packet.extend_from_slice(&body[offset..end]);
            packets.push(packet);
            offset = end;
        }
        packets
    }

    /// `WCORD_H264_FILE=frame.h264 cargo test -p wcord-core h264_rtp_decodes -- --ignored`
    #[test]
    #[ignore = "needs WCORD_H264_FILE with a raw Annex-B H264 access unit"]
    fn h264_rtp_reassembles_and_decodes() {
        let path = std::env::var("WCORD_H264_FILE").expect("WCORD_H264_FILE");
        let bytes = std::fs::read(&path).expect("read h264");
        let nals = annex_b_nals(&bytes);
        assert!(!nals.is_empty());
        let mut receiver = VideoReceiver::new(VideoCodec::H264);
        let mut frames = Vec::new();
        let packet_total: usize = nals.iter().map(|nal| fu_a_packets(nal, 24).len()).sum();
        let mut packet_index = 0;
        for nal in nals {
            for packet in fu_a_packets(nal, 24) {
                packet_index += 1;
                let marker = packet_index == packet_total;
                if let Some(frame) = receiver.push(&packet, marker).expect("push") {
                    frames.push(frame);
                }
            }
        }
        frames.extend(receiver.flush().expect("flush"));
        let frame = frames.first().expect("a decoded frame");
        assert!(frame.width > 0 && frame.height > 0);
        assert_eq!(frame.rgba.len(), frame.width as usize * frame.height as usize * 4);
    }
}
