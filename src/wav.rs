//! Reading and writing RIFF/WAVE files.
//!
//! Reads integer PCM (8, 16, 24, 32 bit) and IEEE float (32, 64 bit), plain or
//! WAVE_FORMAT_EXTENSIBLE, any channel count. Channels are averaged to mono because the decoder
//! only needs one signal. Writes 16-bit mono PCM.

#[derive(Debug, Clone, PartialEq)]
pub struct Audio {
    pub rate: u32,
    pub samples: Vec<f32>,
}

const PCM: u16 = 1;
const FLOAT: u16 = 3;
const ALAW: u16 = 6;
const MULAW: u16 = 7;
const EXTENSIBLE: u16 = 0xFFFE;

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

struct Format {
    tag: u16,
    channels: usize,
    rate: u32,
    bits: usize,
}

fn parse_fmt(body: &[u8]) -> Result<Format, String> {
    if body.len() < 16 {
        return Err(format!(
            "fmt chunk is {} bytes, expected at least 16",
            body.len()
        ));
    }
    let mut tag = u16_at(body, 0);
    let channels = u16_at(body, 2) as usize;
    let rate = u32_at(body, 4);
    let bits = u16_at(body, 14) as usize;
    if tag == EXTENSIBLE {
        if body.len() < 26 {
            return Err("WAVE_FORMAT_EXTENSIBLE header is truncated".to_string());
        }
        // The first two bytes of the SubFormat GUID are the ordinary format tag.
        tag = u16_at(body, 24);
    }
    if channels == 0 {
        return Err("WAV header says it has 0 channels".to_string());
    }
    if rate == 0 {
        return Err("WAV header says its sample rate is 0".to_string());
    }
    match (tag, bits) {
        (PCM, 8 | 16 | 24 | 32) | (FLOAT, 32 | 64) => Ok(Format {
            tag,
            channels,
            rate,
            bits,
        }),
        (PCM, b) => Err(format!("{b}-bit integer PCM is not supported")),
        (FLOAT, b) => Err(format!("{b}-bit float is not supported")),
        (ALAW, _) => Err("A-law WAV files are not supported; convert to PCM first".to_string()),
        (MULAW, _) => Err("mu-law WAV files are not supported; convert to PCM first".to_string()),
        (t, _) => Err(format!("unsupported WAV encoding (format tag {t})")),
    }
}

fn sample(fmt: &Format, b: &[u8]) -> f32 {
    match (fmt.tag, fmt.bits) {
        (PCM, 8) => (b[0] as f32 - 128.0) / 128.0,
        (PCM, 16) => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
        (PCM, 24) => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
        (PCM, 32) => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
        (FLOAT, 32) => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        (FLOAT, 64) => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]) as f32,
        _ => unreachable!("format was validated in parse_fmt"),
    }
}

/// Parses a complete WAV file held in memory.
pub fn parse(bytes: &[u8]) -> Result<Audio, String> {
    if bytes.len() >= 4 && &bytes[0..4] == b"RF64" {
        return Err("RF64 (64-bit WAV) files are not supported".to_string());
    }
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a WAV file (no RIFF/WAVE header)".to_string());
    }
    let mut fmt: Option<Format> = None;
    let mut data: Option<&[u8]> = None;
    let mut pos = 12;
    while pos + 8 <= bytes.len() {
        let id = &bytes[pos..pos + 4];
        let size = u32_at(bytes, pos + 4) as usize;
        let start = pos + 8;
        // Recorders that stream to disk often leave the data size as 0 or 0xFFFFFFFF, and
        // truncated downloads end early. Take whatever bytes are really there.
        let end = start.saturating_add(size).min(bytes.len());
        match id {
            b"fmt " => fmt = Some(parse_fmt(&bytes[start..end])?),
            b"data" => {
                let end = if size == 0 { bytes.len() } else { end };
                data = Some(&bytes[start..end]);
            }
            _ => {}
        }
        if size == 0 && id == b"data" {
            break;
        }
        // Chunks are padded to an even length.
        pos = start.saturating_add(size).saturating_add(size & 1);
    }
    let fmt = fmt.ok_or("WAV file has no fmt chunk")?;
    let data = data.ok_or("WAV file has no data chunk")?;
    let width = fmt.bits / 8;
    let frame = width * fmt.channels;
    let frames = data.len() / frame;
    let mut samples = Vec::with_capacity(frames);
    for f in 0..frames {
        let base = f * frame;
        let mut sum = 0.0f32;
        for ch in 0..fmt.channels {
            let at = base + ch * width;
            sum += sample(&fmt, &data[at..at + width]);
        }
        samples.push(sum / fmt.channels as f32);
    }
    Ok(Audio {
        rate: fmt.rate,
        samples,
    })
}

/// Encodes mono samples in [-1, 1] as a 16-bit PCM WAV file. Values outside the range are clipped.
/// The scale is 32768, the same as the reader's, so a round trip changes nothing but rounding.
pub fn write_pcm16(rate: u32, samples: &[f32]) -> Vec<u8> {
    let data_len = samples.len() * 2;
    let mut out = Vec::with_capacity(44 + data_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + data_len as u32).to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&PCM.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_len as u32).to_le_bytes());
    for &s in samples {
        let v = (s as f64 * 32768.0).round().clamp(-32768.0, 32767.0) as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Builds a WAV file by hand so the reader is tested against bytes it did not write.
    fn wav(
        tag: u16,
        channels: u16,
        bits: u16,
        extra_chunks: &[(&[u8; 4], Vec<u8>)],
        data: &[u8],
    ) -> Vec<u8> {
        let mut fmt = Vec::new();
        let block = channels * bits / 8;
        let rate = 8000u32;
        fmt.extend_from_slice(&tag.to_le_bytes());
        fmt.extend_from_slice(&channels.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        fmt.extend_from_slice(&(rate * block as u32).to_le_bytes());
        fmt.extend_from_slice(&block.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");
        let mut chunk = |id: &[u8; 4], content: &[u8]| {
            body.extend_from_slice(id);
            body.extend_from_slice(&(content.len() as u32).to_le_bytes());
            body.extend_from_slice(content);
            if content.len() % 2 == 1 {
                body.push(0);
            }
        };
        chunk(b"fmt ", &fmt);
        for (id, content) in extra_chunks {
            chunk(id, content);
        }
        chunk(b"data", data);
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn pcm16_round_trip() {
        let samples: Vec<f32> = (0..100).map(|i| ((i as f32) * 0.1).sin() * 0.9).collect();
        let audio = parse(&write_pcm16(11025, &samples)).unwrap();
        assert_eq!(audio.rate, 11025);
        assert_eq!(audio.samples.len(), samples.len());
        for (a, b) in audio.samples.iter().zip(&samples) {
            assert!((a - b).abs() <= 0.5 / 32768.0 + 1e-9, "{a} vs {b}");
        }
        // Full scale clips to the largest 16-bit value instead of wrapping round.
        let loud = parse(&write_pcm16(8000, &[1.0, -1.0, 2.0])).unwrap();
        assert_eq!(
            loud.samples,
            vec![32767.0 / 32768.0, -1.0, 32767.0 / 32768.0]
        );
    }

    #[test]
    fn reads_8_bit_unsigned() {
        let audio = parse(&wav(PCM, 1, 8, &[], &[0, 128, 255])).unwrap();
        assert_eq!(audio.samples, vec![-1.0, 0.0, 127.0 / 128.0]);
    }

    #[test]
    fn reads_24_bit_with_sign_extension() {
        // -2 and +1 as little-endian 24-bit values.
        let audio = parse(&wav(PCM, 1, 24, &[], &[0xFE, 0xFF, 0xFF, 0x01, 0x00, 0x00])).unwrap();
        assert_eq!(audio.samples, vec![-2.0 / 8_388_608.0, 1.0 / 8_388_608.0]);
    }

    #[test]
    fn reads_float32_and_float64() {
        let mut data = Vec::new();
        data.extend_from_slice(&0.25f32.to_le_bytes());
        data.extend_from_slice(&(-0.5f32).to_le_bytes());
        assert_eq!(
            parse(&wav(FLOAT, 1, 32, &[], &data)).unwrap().samples,
            vec![0.25, -0.5]
        );
        let data = 0.125f64.to_le_bytes();
        assert_eq!(
            parse(&wav(FLOAT, 1, 64, &[], &data)).unwrap().samples,
            vec![0.125]
        );
    }

    #[test]
    fn averages_stereo_to_mono() {
        let mut data = Vec::new();
        for v in [16384i16, 0, -16384, -16384] {
            data.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(
            parse(&wav(PCM, 2, 16, &[], &data)).unwrap().samples,
            vec![0.25, -0.5]
        );
    }

    #[test]
    fn skips_unknown_chunks_including_odd_sized_ones() {
        let list = (b"LIST", b"odd".to_vec());
        let data = 1000i16.to_le_bytes();
        let audio = parse(&wav(PCM, 1, 16, &[list], &data)).unwrap();
        assert_eq!(audio.samples, vec![1000.0 / 32768.0]);
    }

    #[test]
    fn reads_extensible_float() {
        let mut bytes = wav(FLOAT, 1, 32, &[], &0.75f32.to_le_bytes());
        // Rewrite the fmt chunk as WAVE_FORMAT_EXTENSIBLE: tag 0xFFFE, then cbSize, valid bits,
        // channel mask and a SubFormat GUID that starts with the real tag.
        let mut ext = Vec::new();
        ext.extend_from_slice(&bytes[20..34]);
        ext.extend_from_slice(&32u16.to_le_bytes());
        ext[0..2].copy_from_slice(&EXTENSIBLE.to_le_bytes());
        ext.extend_from_slice(&22u16.to_le_bytes());
        ext.extend_from_slice(&32u16.to_le_bytes());
        ext.extend_from_slice(&4u32.to_le_bytes());
        ext.extend_from_slice(&FLOAT.to_le_bytes());
        ext.extend_from_slice(&[0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        let data_chunk = bytes.split_off(36);
        let mut out = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        out.extend_from_slice(&(ext.len() as u32).to_le_bytes());
        out.extend_from_slice(&ext);
        out.extend_from_slice(&data_chunk);
        assert_eq!(parse(&out).unwrap().samples, vec![0.75]);
    }

    #[test]
    fn tolerates_streamed_and_truncated_data_sizes() {
        let original = write_pcm16(8000, &[0.5, -0.5, 0.25]);
        // A download cut off in the middle of a sample: the header promises 6 bytes, 5 arrive.
        let cut = &original[..original.len() - 1];
        assert_eq!(parse(cut).unwrap().samples.len(), 2);
        // A streaming recorder that never went back to fill in the size.
        let mut bytes = original.clone();
        bytes[40..44].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        assert_eq!(parse(&bytes).unwrap().samples.len(), 3);
        bytes[40..44].copy_from_slice(&0u32.to_le_bytes());
        assert_eq!(parse(&bytes).unwrap().samples.len(), 3);
    }

    #[test]
    fn rejects_what_it_cannot_read() {
        assert!(parse(b"hello").unwrap_err().contains("not a WAV"));
        assert!(parse(b"RF64\0\0\0\0WAVE").unwrap_err().contains("RF64"));
        assert!(parse(&wav(MULAW, 1, 8, &[], &[0]))
            .unwrap_err()
            .contains("mu-law"));
        assert!(parse(&wav(PCM, 1, 12, &[], &[0, 0]))
            .unwrap_err()
            .contains("12-bit"));
        assert!(parse(&wav(2, 1, 4, &[], &[0]))
            .unwrap_err()
            .contains("format tag 2"));
        let no_data = &write_pcm16(8000, &[])[..36];
        assert!(parse(no_data).unwrap_err().contains("no data chunk"));
    }
}
