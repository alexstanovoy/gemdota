//! Compact pure-safe-Rust QOA-derived (Quite OK Audio) codec and versioned `GD2AUD\0\x01`
//! cooked sound container preserving exact frame counts, loop ranges, and Source 2
//! [`Lipsync`] metadata.
//!
//! Uses QOA's LMS + 3-bit residual slice coding inside a custom versioned header (not a
//! standalone `.qoa` file) to replace uncompressed PCM WAV `.vsnd_c` payloads (~3.2 bits/sample,
//! ~5x smaller than 16-bit PCM) while leaving MP3 `.vsnd_c` clips untouched for bounded streaming.
use crate::{AudioError, Clip};
use heatel::{
    Budget,
    sound::{Lipsync, MorphCurves, Phoneme, Sound, SoundFormat},
};
use std::sync::Arc;

pub(crate) const COOKED_PREFIX: &[u8; 7] = b"GD2AUD\0";
pub(crate) const COOKED_MAGIC: &[u8; 8] = b"GD2AUD\0\x01";

const HEADER_BYTES: usize = 32;
const FLAG_HAS_LOOP: u16 = 1 << 0;
const FLAG_HAS_LIPSYNC: u16 = 1 << 1;
const KNOWN_FLAGS: u16 = FLAG_HAS_LOOP | FLAG_HAS_LIPSYNC;

const QOA_SLICE_LEN: usize = 20;
const QOA_SLICES_PER_FRAME: usize = 256;
const QOA_FRAME_LEN: usize = QOA_SLICES_PER_FRAME * QOA_SLICE_LEN;
const QOA_LMS_BYTES_PER_CH: usize = 16;

const MAX_PCM_BYTES: usize = 96 << 20;
const MAX_PHONEMES: usize = 1 << 13;
const MAX_KEYS: usize = 1 << 14;
const MAX_CHANNELS: usize = 256;

const QUANT_TAB: [u8; 17] = [7, 7, 7, 5, 5, 3, 3, 1, 0, 0, 2, 2, 4, 4, 6, 6, 6];

const RECIPROCAL_TAB: [i32; 16] = [
    65536, 9363, 3121, 1457, 781, 475, 311, 216, 156, 117, 90, 71, 57, 47, 39, 32,
];

const DEQUANT_TAB: [[i32; 8]; 16] = [
    [1, -1, 3, -3, 5, -5, 7, -7],
    [5, -5, 18, -18, 32, -32, 49, -49],
    [16, -16, 53, -53, 95, -95, 147, -147],
    [34, -34, 113, -113, 203, -203, 315, -315],
    [63, -63, 210, -210, 378, -378, 588, -588],
    [104, -104, 345, -345, 621, -621, 966, -966],
    [158, -158, 528, -528, 950, -950, 1477, -1477],
    [228, -228, 760, -760, 1368, -1368, 2128, -2128],
    [316, -316, 1053, -1053, 1895, -1895, 2947, -2947],
    [422, -422, 1405, -1405, 2529, -2529, 3934, -3934],
    [548, -548, 1828, -1828, 3290, -3290, 5117, -5117],
    [696, -696, 2320, -2320, 4176, -4176, 6496, -6496],
    [868, -868, 2893, -2893, 5207, -5207, 8099, -8099],
    [1064, -1064, 3548, -3548, 6386, -6386, 9933, -9933],
    [1286, -1286, 4288, -4288, 7718, -7718, 12005, -12005],
    [1536, -1536, 5120, -5120, 9216, -9216, 14336, -14336],
];

#[derive(Clone, Copy)]
struct Lms {
    history: [i32; 4],
    weights: [i32; 4],
}

impl Lms {
    fn new() -> Self {
        Self {
            history: [0; 4],
            weights: [0, 0, -(1 << 13), 1 << 14],
        }
    }

    #[inline]
    fn predict(&self) -> i32 {
        let mut sum: i64 = 0;
        for i in 0..4 {
            sum += i64::from(self.weights[i]) * i64::from(self.history[i]);
        }
        (sum >> 13) as i32
    }

    #[inline]
    fn update(&mut self, sample: i32, residual: i32) {
        let delta = residual >> 4;
        for i in 0..4 {
            self.weights[i] += if self.history[i] < 0 { -delta } else { delta };
        }
        self.history[0] = self.history[1];
        self.history[1] = self.history[2];
        self.history[2] = self.history[3];
        self.history[3] = sample;
    }

    fn clamp_to_i16(&mut self) {
        for v in &mut self.history {
            *v = (*v).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        }
        for v in &mut self.weights {
            *v = (*v).clamp(i32::from(i16::MIN), i32::from(i16::MAX));
        }
    }
}

#[inline]
fn qoa_div(v: i32, sf_idx: usize) -> i32 {
    let reciprocal = i64::from(RECIPROCAL_TAB[sf_idx]);
    let n = ((i64::from(v) * reciprocal + (1 << 15)) >> 16) as i32;
    let n = n + i32::from(v > 0) - i32::from(v < 0) - i32::from(n > 0) + i32::from(n < 0);
    n.clamp(-8, 8)
}

#[inline]
fn clamp_i16(v: i32) -> i32 {
    v.clamp(i32::from(i16::MIN), i32::from(i16::MAX))
}

#[derive(Clone, Copy)]
struct Header {
    sample_rate: u32,
    channels: u16,
    flags: u16,
    frames: u32,
    loop_start: u32,
    loop_end: u32,
    lipsync_len: u32,
}

/// Bytes of a QOA frame that holds as many samples as one can.
const fn full_frame_bytes(channels: usize) -> usize {
    channels * (QOA_LMS_BYTES_PER_CH + QOA_SLICES_PER_FRAME * 8)
}

fn qoa_payload_bytes(frames: u32, channels: u16) -> Option<usize> {
    if frames == 0 || !matches!(channels, 1 | 2) {
        return None;
    }
    let ch = usize::from(channels);
    let total_frames = usize::try_from(frames).ok()?;
    let full = total_frames / QOA_FRAME_LEN;
    let rem = total_frames % QOA_FRAME_LEN;
    let mut total = full.checked_mul(full_frame_bytes(ch))?;
    if rem > 0 {
        let slices = rem.div_ceil(QOA_SLICE_LEN);
        let tail_bytes = ch.checked_mul(QOA_LMS_BYTES_PER_CH + slices * 8)?;
        total = total.checked_add(tail_bytes)?;
    }
    Some(total)
}

/// Bytes a cooked clip takes, told without encoding a sample of it.
fn cooked_len(frames: u32, channels: u16, lipsync_len: usize) -> Result<usize, AudioError> {
    let qoa_bytes = qoa_payload_bytes(frames, channels)
        .ok_or(AudioError::InvalidFormat("invalid QOA frame geometry"))?;
    HEADER_BYTES
        .checked_add(lipsync_len)
        .and_then(|n| n.checked_add(qoa_bytes))
        .ok_or(AudioError::InvalidFormat("cooked audio size overflow"))
}

fn parse_header(bytes: &[u8]) -> Result<Header, AudioError> {
    if bytes.len() < HEADER_BYTES {
        return Err(AudioError::InvalidFormat("truncated cooked audio header"));
    }
    if &bytes[..8] != COOKED_MAGIC {
        return Err(AudioError::UnsupportedFormat(
            "unsupported cooked audio version",
        ));
    }
    let u32_at = |off: usize| u32::from_le_bytes(bytes[off..off + 4].try_into().expect("4 bytes"));
    let u16_at = |off: usize| u16::from_le_bytes(bytes[off..off + 2].try_into().expect("2 bytes"));
    let sample_rate = u32_at(8);
    let channels = u16_at(12);
    let flags = u16_at(14);
    let frames = u32_at(16);
    let loop_start = u32_at(20);
    let loop_end = u32_at(24);
    let lipsync_len = u32_at(28);

    if sample_rate == 0 || sample_rate > 384_000 || !matches!(channels, 1 | 2) {
        return Err(AudioError::InvalidFormat("unsupported cooked audio format"));
    }
    if flags & !KNOWN_FLAGS != 0 {
        return Err(AudioError::InvalidFormat("unknown cooked audio flags"));
    }
    if frames == 0 {
        return Err(AudioError::InvalidFormat("empty cooked audio clip"));
    }
    let pcm_bytes = u64::from(frames)
        .checked_mul(u64::from(channels))
        .and_then(|n| n.checked_mul(size_of::<f32>() as u64))
        .filter(|&n| n <= MAX_PCM_BYTES as u64)
        .ok_or(AudioError::LimitExceeded("decoded clip too large"))?;
    let _ = pcm_bytes;
    if flags & FLAG_HAS_LOOP != 0 {
        if loop_start >= loop_end || loop_end > frames {
            return Err(AudioError::InvalidFormat("invalid cooked loop bounds"));
        }
    } else if loop_start != 0 || loop_end != 0 {
        return Err(AudioError::InvalidFormat("unexpected loop bounds"));
    }
    if flags & FLAG_HAS_LIPSYNC == 0 && lipsync_len != 0 {
        return Err(AudioError::InvalidFormat("unexpected lipsync length"));
    }
    if bytes.len() != cooked_len(frames, channels, lipsync_len as usize)? {
        return Err(AudioError::InvalidFormat("cooked audio length mismatch"));
    }
    Ok(Header {
        sample_rate,
        channels,
        flags,
        frames,
        loop_start,
        loop_end,
        lipsync_len,
    })
}

/// Returns whether `bytes` carries the `GD2AUD\0` cooked audio container prefix.
#[must_use]
pub fn is_cooked_audio(bytes: &[u8]) -> bool {
    bytes.starts_with(COOKED_PREFIX)
}

/// A cooked clip as its header describes it, without its samples and the movements of lips.
pub(crate) fn outline(bytes: &[u8]) -> Result<Clip, AudioError> {
    let hdr = parse_header(bytes)?;
    with_loop(
        Clip::streaming(hdr.sample_rate, hdr.channels, hdr.frames),
        hdr,
    )
}

/// Encode interleaved 16-bit PCM samples into raw QOA frames (no container header).
pub fn encode_qoa_pcm16(samples: &[i16], channels: u16) -> Result<Vec<u8>, AudioError> {
    let ch = usize::from(channels);
    if !matches!(channels, 1 | 2) || samples.is_empty() || !samples.len().is_multiple_of(ch) {
        return Err(AudioError::InvalidFormat("invalid PCM16 input for QOA"));
    }
    let total_frames = samples.len() / ch;
    let total_frames_u32 = u32::try_from(total_frames)
        .map_err(|_| AudioError::LimitExceeded("too many PCM frames"))?;
    let expected = qoa_payload_bytes(total_frames_u32, channels)
        .ok_or(AudioError::InvalidFormat("invalid QOA frame geometry"))?;
    let mut out = Vec::with_capacity(expected);
    let mut lms = [Lms::new(); 2];
    let mut prev_sf = [0usize; 2];

    let mut frame_start = 0usize;
    while frame_start < total_frames {
        let frame_len = (total_frames - frame_start).min(QOA_FRAME_LEN);
        for state in &mut lms[..ch] {
            state.clamp_to_i16();
            for &h in &state.history {
                out.extend_from_slice(&(h as i16).to_le_bytes());
            }
            for &w in &state.weights {
                out.extend_from_slice(&(w as i16).to_le_bytes());
            }
        }
        let mut slice_start = 0usize;
        while slice_start < frame_len {
            let slice_len = (frame_len - slice_start).min(QOA_SLICE_LEN);
            for c in 0..ch {
                let mut best_rank = u64::MAX;
                let mut best_slice = 0u64;
                let mut best_lms = lms[c];
                let mut best_sf = prev_sf[c];

                for offset in 0..16 {
                    let sfi = (prev_sf[c] + offset) & 15;
                    let mut cand_lms = lms[c];
                    let mut slice = sfi as u64;
                    let mut current_rank = 0u64;
                    for si in 0..slice_len {
                        let sample = i32::from(samples[(frame_start + slice_start + si) * ch + c]);
                        let predicted = cand_lms.predict();
                        let residual = sample - predicted;
                        let scaled = qoa_div(residual, sfi);
                        let q = QUANT_TAB[(scaled + 8) as usize];
                        let dequantized = DEQUANT_TAB[sfi][usize::from(q)];
                        let reconstructed = clamp_i16(predicted + dequantized);

                        let w_sq: i64 = cand_lms
                            .weights
                            .iter()
                            .map(|&w| i64::from(w) * i64::from(w))
                            .sum();
                        let penalty = ((w_sq >> 18) - 0x8ff).max(0);
                        let err = i64::from(sample - reconstructed);
                        let err_sq = (err * err) as u64;
                        let pen_sq = (penalty * penalty) as u64;
                        current_rank = current_rank.saturating_add(err_sq).saturating_add(pen_sq);
                        if current_rank >= best_rank {
                            break;
                        }
                        cand_lms.update(reconstructed, dequantized);
                        slice = (slice << 3) | u64::from(q);
                    }
                    if current_rank < best_rank {
                        best_rank = current_rank;
                        best_slice = slice << ((QOA_SLICE_LEN - slice_len) * 3);
                        best_lms = cand_lms;
                        best_sf = sfi;
                    }
                }
                prev_sf[c] = best_sf;
                lms[c] = best_lms;
                out.extend_from_slice(&best_slice.to_le_bytes());
            }
            slice_start += QOA_SLICE_LEN;
        }
        frame_start += frame_len;
    }
    debug_assert_eq!(out.len(), expected);
    Ok(out)
}

/// Decode raw QOA frames into interleaved `f32` PCM samples (`[-1.0, 1.0)`).
pub fn decode_qoa_f32(payload: &[u8], frames: u32, channels: u16) -> Result<Vec<f32>, AudioError> {
    let ch = usize::from(channels);
    let total_frames = frames as usize;
    let expected = qoa_payload_bytes(frames, channels)
        .ok_or(AudioError::InvalidFormat("invalid QOA frame geometry"))?;
    if payload.len() != expected {
        return Err(AudioError::InvalidFormat("QOA payload length mismatch"));
    }
    let total_samples = total_frames
        .checked_mul(ch)
        .filter(|&n| n <= MAX_PCM_BYTES / size_of::<f32>())
        .ok_or(AudioError::LimitExceeded("decoded clip too large"))?;
    let mut pcm = vec![0.0f32; total_samples];
    let frames = pcm.chunks_mut(QOA_FRAME_LEN * ch);
    for (pcm, payload) in frames.zip(payload.chunks(full_frame_bytes(ch))) {
        decode_frame(payload, ch, pcm);
    }
    Ok(pcm)
}

/// Decode one QOA frame, which needs nothing of those before it. `payload` holds as many samples
/// as `pcm` has room for.
fn decode_frame(payload: &[u8], channels: usize, pcm: &mut [f32]) {
    let mut lms = [Lms::new(); 2];
    let mut pos = 0;
    let mut word = || {
        let bytes = payload[pos..pos + 8].try_into().expect("8 bytes");
        pos += 8;
        u64::from_le_bytes(bytes)
    };
    for state in &mut lms[..channels] {
        for table in [&mut state.history, &mut state.weights] {
            let packed = word();
            for (at, value) in table.iter_mut().enumerate() {
                *value = i32::from((packed >> (16 * at)) as i16);
            }
        }
    }
    for slices in pcm.chunks_mut(QOA_SLICE_LEN * channels) {
        for (channel, state) in lms[..channels].iter_mut().enumerate() {
            let slice = word();
            let dequant = &DEQUANT_TAB[(slice >> 60) as usize];
            let samples = slices[channel..].iter_mut().step_by(channels);
            for (at, sample) in samples.enumerate() {
                let dequantized = dequant[(slice >> (57 - at * 3)) as usize & 0x7];
                let reconstructed = clamp_i16(state.predict() + dequantized);
                state.update(reconstructed, dequantized);
                *sample = reconstructed as f32 / 32768.0;
            }
        }
    }
    debug_assert_eq!(pos, payload.len());
}

/// The samples of a long cooked clip, still compressed.
pub(crate) struct Frames {
    payload: Box<[u8]>,
    channels: usize,
}

impl Frames {
    /// Samples of each channel in one frame but the last.
    pub const LEN: u32 = QOA_FRAME_LEN as u32;

    pub fn bytes(&self) -> usize {
        self.payload.len()
    }

    /// Decode the frame of this number into room for exactly what it holds.
    pub fn read(&self, frame: u32, pcm: &mut [f32]) {
        let size = full_frame_bytes(self.channels);
        let start = frame as usize * size;
        let end = self.payload.len().min(start + size);
        decode_frame(&self.payload[start..end], self.channels, pcm);
    }
}

fn encode_lipsync(lips: &Lipsync) -> Result<Vec<u8>, AudioError> {
    if lips.phonemes.len() > MAX_PHONEMES || lips.emphasis.len() > MAX_KEYS {
        return Err(AudioError::LimitExceeded("lipsync table too large"));
    }
    let mut out = Vec::new();
    out.extend_from_slice(&(lips.phonemes.len() as u32).to_le_bytes());
    for p in &lips.phonemes {
        out.extend_from_slice(&p.start.to_le_bytes());
        out.extend_from_slice(&p.end.to_le_bytes());
        out.extend_from_slice(&p.code.to_le_bytes());
    }
    out.extend_from_slice(&(lips.emphasis.len() as u32).to_le_bytes());
    for &(t, v) in &lips.emphasis {
        out.extend_from_slice(&t.to_le_bytes());
        out.extend_from_slice(&v.to_le_bytes());
    }
    if let Some(m) = &lips.morph {
        if m.names.len() > MAX_CHANNELS
            || m.times.len() > MAX_KEYS
            || m.values.len() != m.times.len()
            || m.values.iter().any(|row| row.len() != m.names.len())
        {
            return Err(AudioError::InvalidFormat("malformed morph curves"));
        }
        out.push(1);
        out.extend_from_slice(&(m.names.len() as u32).to_le_bytes());
        out.extend_from_slice(&(m.times.len() as u32).to_le_bytes());
        out.extend_from_slice(&m.ease_in.to_le_bytes());
        out.extend_from_slice(&m.ease_out.to_le_bytes());
        for &name in &m.names {
            out.extend_from_slice(&name.to_le_bytes());
        }
        for &time in &m.times {
            out.extend_from_slice(&time.to_le_bytes());
        }
        for row in &m.values {
            for &val in row {
                out.extend_from_slice(&val.to_le_bytes());
            }
        }
    } else {
        out.push(0);
    }
    Ok(out)
}

fn decode_lipsync(bytes: &[u8]) -> Result<Lipsync, AudioError> {
    let mut pos = 0usize;
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], AudioError> {
        let end = pos
            .checked_add(n)
            .ok_or(AudioError::InvalidFormat("lipsync offset overflow"))?;
        let slice = bytes
            .get(*pos..end)
            .ok_or(AudioError::InvalidFormat("truncated lipsync payload"))?;
        *pos = end;
        Ok(slice)
    };
    let read_u32 = |pos: &mut usize| -> Result<u32, AudioError> {
        Ok(u32::from_le_bytes(
            take(pos, 4)?.try_into().expect("4 bytes"),
        ))
    };
    let read_f32 = |pos: &mut usize| -> Result<f32, AudioError> {
        let v = f32::from_le_bytes(take(pos, 4)?.try_into().expect("4 bytes"));
        if !v.is_finite() {
            return Err(AudioError::InvalidFormat("non-finite lipsync float"));
        }
        Ok(v)
    };

    let p_count = read_u32(&mut pos)? as usize;
    if p_count > MAX_PHONEMES {
        return Err(AudioError::LimitExceeded("too many lipsync phonemes"));
    }
    let mut phonemes = Vec::with_capacity(p_count);
    for _ in 0..p_count {
        let start = read_f32(&mut pos)?;
        let end = read_f32(&mut pos)?;
        let code = read_u32(&mut pos)?;
        phonemes.push(Phoneme { start, end, code });
    }
    let e_count = read_u32(&mut pos)? as usize;
    if e_count > MAX_KEYS {
        return Err(AudioError::LimitExceeded("too many emphasis samples"));
    }
    let mut emphasis = Vec::with_capacity(e_count);
    for _ in 0..e_count {
        let t = read_f32(&mut pos)?;
        let v = read_f32(&mut pos)?;
        emphasis.push((t, v));
    }
    let has_morph = take(&mut pos, 1)?[0];
    let morph = match has_morph {
        0 => None,
        1 => {
            let ch = read_u32(&mut pos)? as usize;
            let keys = read_u32(&mut pos)? as usize;
            if ch > MAX_CHANNELS || keys > MAX_KEYS {
                return Err(AudioError::LimitExceeded("morph curves exceed limits"));
            }
            let ease_in = read_f32(&mut pos)?;
            let ease_out = read_f32(&mut pos)?;
            let mut names = Vec::with_capacity(ch);
            for _ in 0..ch {
                names.push(read_u32(&mut pos)?);
            }
            let mut times = Vec::with_capacity(keys);
            for _ in 0..keys {
                times.push(read_f32(&mut pos)?);
            }
            let mut values = Vec::with_capacity(keys);
            for _ in 0..keys {
                let mut row = Vec::with_capacity(ch);
                for _ in 0..ch {
                    row.push(read_f32(&mut pos)?);
                }
                values.push(row);
            }
            Some(MorphCurves {
                names,
                times,
                values,
                ease_in,
                ease_out,
            })
        }
        _ => return Err(AudioError::InvalidFormat("invalid lipsync morph flag")),
    };
    if pos != bytes.len() {
        return Err(AudioError::InvalidFormat("trailing lipsync bytes"));
    }
    Ok(Lipsync {
        phonemes,
        emphasis,
        morph,
    })
}

/// Decode a `GD2AUD\0\x01` QOA container directly into a playable [`Clip`].
pub(crate) fn decode_cooked(bytes: &[u8]) -> Result<Clip, AudioError> {
    let hdr = parse_header(bytes)?;
    let payload = &bytes[HEADER_BYTES + hdr.lipsync_len as usize..];
    let pcm = decode_qoa_f32(payload, hdr.frames, hdr.channels)?;
    let clip = Clip::pcm(hdr.sample_rate, hdr.channels, pcm).map_err(AudioError::InvalidFormat)?;
    with_metadata(clip, hdr, bytes)
}

/// The same clip without its samples, and those as they are stored.
pub(crate) fn stream_cooked(bytes: &[u8]) -> Result<(Clip, Frames), AudioError> {
    let hdr = parse_header(bytes)?;
    let frames = Frames {
        payload: bytes[HEADER_BYTES + hdr.lipsync_len as usize..].into(),
        channels: usize::from(hdr.channels),
    };
    let clip = Clip::streaming(hdr.sample_rate, hdr.channels, hdr.frames);
    Ok((with_metadata(clip, hdr, bytes)?, frames))
}

/// Give a clip the loop of the container it came in.
fn with_loop(clip: Clip, hdr: Header) -> Result<Clip, AudioError> {
    if hdr.flags & FLAG_HAS_LOOP == 0 {
        return Ok(clip);
    }
    clip.with_loop(hdr.loop_start..hdr.loop_end)
        .map_err(AudioError::InvalidFormat)
}

/// Give a clip the loop and the lip movements of the container it came in.
fn with_metadata(clip: Clip, hdr: Header, bytes: &[u8]) -> Result<Clip, AudioError> {
    let mut clip = with_loop(clip, hdr)?;
    if hdr.flags & FLAG_HAS_LIPSYNC != 0 {
        let lips = &bytes[HEADER_BYTES..HEADER_BYTES + hdr.lipsync_len as usize];
        let lips = decode_lipsync(lips)?;
        if !lips.is_empty() {
            clip = clip.with_lips(Arc::new(lips));
        }
    }
    Ok(clip)
}

/// Transcode an uncompressed PCM WAV `.vsnd_c` resource into a compact `GD2AUD\0\x01`
/// QOA container, preserving sample rate, channels, loop bounds, and [`Lipsync`] metadata.
///
/// Returns `Ok(None)` for MP3 clips, graph containers, tiny clips, or if QOA would not
/// shrink the payload.
pub fn transcode_vsnd_wav(vsnd_bytes: &[u8]) -> Result<Option<Vec<u8>>, AudioError> {
    if vsnd_bytes.len() > crate::clip::MAX_ENCODED_BYTES {
        return Ok(None);
    }
    let mut budget = Budget::new(64 << 20);
    let Ok(sound) = Sound::parse(vsnd_bytes, &mut budget) else {
        return Ok(None);
    };
    if sound.format() != SoundFormat::Wav {
        return Ok(None);
    }
    let channels = sound.channels();
    let rate = sound.sample_rate();
    if rate == 0 || rate > 384_000 || !matches!(channels, 1 | 2) {
        return Ok(None);
    }
    let Ok(pcm16) = crate::clip::wav_pcm16(&sound.file(), sound.bits_per_sample()) else {
        return Ok(None);
    };
    if pcm16.is_empty() || !pcm16.len().is_multiple_of(usize::from(channels)) {
        return Ok(None);
    }
    let frames_usize = pcm16.len() / usize::from(channels);
    if frames_usize < 64 {
        return Ok(None);
    }
    let Ok(frames) = u32::try_from(frames_usize) else {
        return Ok(None);
    };

    let mut flags = 0u16;
    let (loop_start, loop_end) = if let Some(start) = sound.loop_start() {
        let end = match sound.loop_end() {
            Some(end) => end
                .checked_add(1)
                .ok_or(AudioError::InvalidFormat("loop end overflow"))?,
            None => frames,
        };
        if start >= end || end > frames {
            return Err(AudioError::InvalidFormat("invalid loop bounds"));
        }
        flags |= FLAG_HAS_LOOP;
        (start, end)
    } else {
        (0, 0)
    };

    let lips =
        Lipsync::parse(vsnd_bytes, &mut budget).map_err(|e| AudioError::Resource(e.to_string()))?;
    let lips_bytes = if !lips.is_empty() {
        flags |= FLAG_HAS_LIPSYNC;
        encode_lipsync(&lips)?
    } else {
        Vec::new()
    };
    let total_len = cooked_len(frames, channels, lips_bytes.len())?;
    if total_len >= vsnd_bytes.len() {
        return Ok(None);
    }
    let qoa = encode_qoa_pcm16(&pcm16, channels)?;
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(COOKED_MAGIC);
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&channels.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&frames.to_le_bytes());
    out.extend_from_slice(&loop_start.to_le_bytes());
    out.extend_from_slice(&loop_end.to_le_bytes());
    out.extend_from_slice(&(lips_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&lips_bytes);
    out.extend_from_slice(&qoa);
    debug_assert_eq!(out.len(), total_len);
    Ok(Some(out))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn pack_test_container(
        rate: u32,
        channels: u16,
        pcm16: &[i16],
        looping: Option<(u32, u32)>,
        lips: Option<&Lipsync>,
    ) -> Vec<u8> {
        let frames = (pcm16.len() / usize::from(channels)) as u32;
        let mut flags = 0u16;
        let (ls, le) = match looping {
            Some((a, b)) => {
                flags |= FLAG_HAS_LOOP;
                (a, b)
            }
            None => (0, 0),
        };
        let lips_bytes = match lips {
            Some(l) if !l.is_empty() => {
                flags |= FLAG_HAS_LIPSYNC;
                encode_lipsync(l).unwrap()
            }
            _ => Vec::new(),
        };
        let qoa = encode_qoa_pcm16(pcm16, channels).unwrap();
        let mut out = Vec::new();
        out.extend_from_slice(COOKED_MAGIC);
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&frames.to_le_bytes());
        out.extend_from_slice(&ls.to_le_bytes());
        out.extend_from_slice(&le.to_le_bytes());
        out.extend_from_slice(&(lips_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&lips_bytes);
        out.extend_from_slice(&qoa);
        out
    }

    #[test]
    fn qoa_roundtrip_achieves_high_snr_5x_compression_and_preserves_loop_and_lipsync() {
        // Multi-frame stereo sine + harmonic wave (12,000 frames > 2 QOA frames).
        let frames = 12_000usize;
        let mut pcm16 = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f64 / 44_100.0;
            let l = (libm::sin(t * 440.0 * std::f64::consts::TAU) * 0.65
                + libm::sin(t * 880.0 * std::f64::consts::TAU) * 0.2)
                * 30_000.0;
            let r = (libm::sin(t * 330.0 * std::f64::consts::TAU) * 0.7) * 30_000.0;
            pcm16.push(l.round() as i16);
            pcm16.push(r.round() as i16);
        }
        let lips = Lipsync {
            phonemes: vec![
                Phoneme {
                    start: 0.0,
                    end: 0.12,
                    code: 0x0061,
                },
                Phoneme {
                    start: 0.12,
                    end: 0.25,
                    code: 0x006F,
                },
            ],
            emphasis: vec![(0.0, 0.5), (0.15, 0.9)],
            morph: Some(MorphCurves {
                names: vec![0x1122_3344, 0x5566_7788],
                times: vec![0.0, 0.1, 0.25],
                values: vec![vec![0.0, 0.2], vec![0.8, 0.5], vec![0.1, 0.0]],
                ease_in: 0.04,
                ease_out: 0.06,
            }),
        };
        let container = pack_test_container(44_100, 2, &pcm16, Some((100, 11_500)), Some(&lips));
        let raw_pcm_bytes = pcm16.len() * 2;
        assert!(
            container.len() * 4 < raw_pcm_bytes,
            "QOA must achieve >4x compression (got {} vs {raw_pcm_bytes})",
            container.len()
        );

        let clip = Clip::decode(&container).expect("decode cooked QOA container");
        assert_eq!(clip.rate(), 44_100);
        assert_eq!(clip.channels(), 2);
        assert_eq!(clip.frames(), frames as u32);
        assert_eq!(clip.loop_range(), Some(100..11_500));
        assert_eq!(clip.lips(), Some(&lips));

        // Verify SNR >= 32 dB across decoded waveform.
        let mut sig_pow = 0.0f64;
        let mut err_pow = 0.0f64;
        for (&orig, &dec) in pcm16.iter().zip(clip.samples()) {
            let s = f64::from(orig) / 32768.0;
            let e = s - f64::from(dec);
            sig_pow += s * s;
            err_pow += e * e;
        }
        let snr_db = 10.0 * libm::log10(sig_pow / err_pow.max(1e-12));
        assert!(snr_db >= 32.0, "QOA SNR too low: {snr_db:.2} dB");
    }

    #[test]
    fn the_size_of_a_cooked_clip_is_known_before_it_is_encoded() {
        let lips = Lipsync {
            phonemes: vec![Phoneme {
                start: 0.,
                end: 0.1,
                code: 97,
            }],
            ..Lipsync::default()
        };
        let spoken = encode_lipsync(&lips).unwrap().len();
        // Around the end of a slice, of a frame and of a second frame.
        for frames in [1, 19, 20, 21, 5119, 5120, 5121, 10_240, 12_000] {
            for channels in [1, 2] {
                for (lips, lipsync_len) in [(None, 0), (Some(&lips), spoken)] {
                    let pcm16 = vec![1000; frames as usize * usize::from(channels)];
                    let clip = pack_test_container(48_000, channels, &pcm16, None, lips);
                    let told = cooked_len(frames, channels, lipsync_len);
                    assert_eq!(told, Ok(clip.len()), "{frames} frames of {channels}");
                }
            }
        }
    }

    #[test]
    fn cooked_audio_rejects_bad_version_truncation_and_trailing_bytes() {
        let pcm16 = vec![1000i16; 128];
        let valid = pack_test_container(48_000, 1, &pcm16, None, None);

        let mut bad_ver = valid.clone();
        bad_ver[7] = 2;
        assert!(matches!(
            Clip::decode(&bad_ver),
            Err(AudioError::UnsupportedFormat(_))
        ));

        let truncated = &valid[..valid.len() - 1];
        assert!(matches!(
            Clip::decode(truncated),
            Err(AudioError::InvalidFormat(_))
        ));

        let mut trailing = valid.clone();
        trailing.push(0);
        assert!(matches!(
            Clip::decode(&trailing),
            Err(AudioError::InvalidFormat(_))
        ));
    }
}
