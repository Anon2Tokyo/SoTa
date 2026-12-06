use aes::cipher::{KeyIvInit, StreamCipher};
use anyhow::{anyhow, Context, Result};
use base64::Engine;

type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecryptedFormat {
    M4a,
    Flac,
}

fn decode_base36(ch: u8) -> usize {
    match ch {
        b'0'..=b'9' => (ch - b'0') as usize,
        b'a'..=b'z' => (ch - b'a' + 10) as usize,
        _ => 0xff,
    }
}

fn decrypt_spade_inner(spade_key: &[u8]) -> Vec<u8> {
    let mut working = Vec::with_capacity(spade_key.len() + 2);
    working.push(0xfa);
    working.push(0x55);
    working.extend_from_slice(spade_key);

    let mut result = vec![0u8; spade_key.len()];
    for i in 0..spade_key.len() {
        let mut value = (spade_key[i] ^ working[i]) as i32 - (i.count_ones() as i32) - 21;
        while value < 0 {
            value += 0xff;
        }
        result[i] = (value & 0xff) as u8;
    }
    result
}

/// Decodes SodaMusic's PlayAuth (`spade_a`) base64 string into a 16-byte AES-128 key.
pub fn decrypt_spade_a(spade_a: &str) -> Result<[u8; 16]> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(spade_a.trim())
        .context("PlayAuth base64 解码失败")?;

    if bytes.len() < 3 {
        return Err(anyhow!("PlayAuth 长度不足"));
    }

    let padding_len = ((bytes[0] ^ bytes[1] ^ bytes[2]) as i32) - 48;
    if padding_len < 0 || bytes.len() < (padding_len as usize) + 2 {
        return Err(anyhow!("PlayAuth padding 异常: {}", padding_len));
    }
    let padding_len = padding_len as usize;

    let inner_input = &bytes[1..bytes.len() - padding_len];
    let temp = decrypt_spade_inner(inner_input);
    if temp.is_empty() {
        return Err(anyhow!("PlayAuth 解密结果为空"));
    }

    let skip_bytes = decode_base36(temp[0]);
    let decoded_msg_len = bytes.len() - padding_len - 2;
    if skip_bytes > decoded_msg_len {
        return Err(anyhow!("PlayAuth skip_bytes 越界"));
    }
    let end_index = 1 + decoded_msg_len - skip_bytes;
    if end_index > temp.len() {
        return Err(anyhow!("PlayAuth 结束偏移越界"));
    }

    let hex_str = std::str::from_utf8(&temp[1..end_index]).context("PlayAuth 非法 UTF-8")?;
    let key_bytes = hex::decode(hex_str.trim()).context("PlayAuth Hex 解码失败")?;
    if key_bytes.len() != 16 {
        return Err(anyhow!("AES 密钥长度非 16 字节: {}", key_bytes.len()));
    }

    let mut key = [0u8; 16];
    key.copy_from_slice(&key_bytes);
    Ok(key)
}

#[derive(Debug)]
struct StscEntry {
    first_chunk: u32,
    samples_per_chunk: u32,
}

#[derive(Default)]
struct Mp4TrackMeta {
    sample_sizes: Vec<u32>,
    stsc: Vec<StscEntry>,
    chunk_offsets: Vec<u64>,
    ivs: Vec<[u8; 16]>,
    flac_meta: Vec<u8>,
    stsd_range: Option<(usize, usize)>,
}

fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_u64_be(buf: &[u8], off: usize) -> Option<u64> {
    let slice = buf.get(off..off + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn parse_boxes(data: &[u8], start: usize, end: usize, meta: &mut Mp4TrackMeta) -> Result<()> {
    let mut pos = start;
    while pos + 8 <= end {
        let raw_size = read_u32_be(data, pos).ok_or_else(|| anyhow!("MP4 盒头越界"))? as usize;
        let box_type = &data[pos + 4..pos + 8];

        let (box_size, header_len) = if raw_size == 1 {
            let ext = read_u64_be(data, pos + 8).ok_or_else(|| anyhow!("MP4 64位盒头越界"))? as usize;
            (ext, 16)
        } else if raw_size == 0 {
            (end - pos, 8)
        } else {
            (raw_size, 8)
        };

        if box_size < header_len || pos + box_size > end {
            break;
        }

        let content_start = pos + header_len;
        let content_end = pos + box_size;
        let content = &data[content_start..content_end];

        match box_type {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => {
                parse_boxes(data, content_start, content_end, meta)?;
            }
            b"stsz" => {
                if content.len() >= 12 {
                    let fixed_size = read_u32_be(content, 4).unwrap_or(0);
                    let count = read_u32_be(content, 8).unwrap_or(0) as usize;
                    // Guard against malformed huge counts (OOM protection)
                    if count <= 2_000_000 {
                        if fixed_size != 0 {
                            meta.sample_sizes = vec![fixed_size; count];
                        } else {
                            let mut sizes = Vec::with_capacity(count.min(content.len() / 4));
                            for i in 0..count {
                                if let Some(sz) = read_u32_be(content, 12 + i * 4) {
                                    sizes.push(sz);
                                } else {
                                    break;
                                }
                            }
                            meta.sample_sizes = sizes;
                        }
                    }
                }
            }
            b"stsc" => {
                if content.len() >= 8 {
                    let count = read_u32_be(content, 4).unwrap_or(0) as usize;
                    if count <= 500_000 {
                        let mut entries = Vec::with_capacity(count.min(content.len() / 12));
                        for i in 0..count {
                            let base = 8 + i * 12;
                            if base + 12 > content.len() {
                                break;
                            }
                            entries.push(StscEntry {
                                first_chunk: read_u32_be(content, base).unwrap_or(1),
                                samples_per_chunk: read_u32_be(content, base + 4).unwrap_or(0),
                            });
                        }
                        meta.stsc = entries;
                    }
                }
            }
            b"stco" => {
                if content.len() >= 8 {
                    let count = read_u32_be(content, 4).unwrap_or(0) as usize;
                    if count <= 500_000 {
                        let mut offsets = Vec::with_capacity(count.min(content.len() / 4));
                        for i in 0..count {
                            if let Some(off) = read_u32_be(content, 8 + i * 4) {
                                offsets.push(off as u64);
                            } else {
                                break;
                            }
                        }
                        meta.chunk_offsets = offsets;
                    }
                }
            }
            b"co64" => {
                if content.len() >= 8 {
                    let count = read_u32_be(content, 4).unwrap_or(0) as usize;
                    if count <= 500_000 {
                        let mut offsets = Vec::with_capacity(count.min(content.len() / 8));
                        for i in 0..count {
                            if let Some(off) = read_u64_be(content, 8 + i * 8) {
                                offsets.push(off);
                            } else {
                                break;
                            }
                        }
                        meta.chunk_offsets = offsets;
                    }
                }
            }
            b"senc" => {
                if content.len() >= 8 {
                    let flags = read_u32_be(content, 0).unwrap_or(0) & 0x00ff_ffff;
                    let count = read_u32_be(content, 4).unwrap_or(0) as usize;
                    if count <= 2_000_000 {
                        let mut ivs = Vec::with_capacity(count.min(content.len() / 8));
                        let mut p = 8;
                        let use_subsamples = (flags & 0x02) != 0;
                        for _ in 0..count {
                            if p + 8 > content.len() {
                                break;
                            }
                            let mut iv = [0u8; 16];
                            iv[..8].copy_from_slice(&content[p..p + 8]);
                            ivs.push(iv);
                            p += 8;
                            if use_subsamples {
                                if p + 2 > content.len() {
                                    break;
                                }
                                let sub_count = u16::from_be_bytes([content[p], content[p + 1]]) as usize;
                                p += 2 + sub_count * 6;
                            }
                        }
                        meta.ivs = ivs;
                    }
                }
            }
            b"stsd" => {
                meta.stsd_range = Some((content_start, content_end));
                // Check for dfLa box (flac-in-mp4)
                if let Some(idx) = content.windows(4).position(|w| w == b"dfLa") {
                    if idx >= 4 {
                        let dfla_size = read_u32_be(content, idx - 4).unwrap_or(0) as usize;
                        // dfLa is a FullBox: 4 bytes size + 4 bytes 'dfLa' + 4 bytes version/flags + metadata blocks
                        let start_meta = idx + 8;
                        let end_meta = (idx - 4 + dfla_size).min(content.len());
                        if end_meta > start_meta {
                            meta.flac_meta = content[start_meta..end_meta].to_vec();
                        }
                    }
                }
            }
            _ => {}
        }

        pos += box_size;
    }
    Ok(())
}

pub struct Mp4CencMeta {
    pub sample_positions: Vec<(u64, usize)>,
    pub ivs: Vec<[u8; 16]>,
    pub flac_meta: Vec<u8>,
    pub stsd_rel_range: Option<(usize, usize)>,
    pub format: DecryptedFormat,
}

/// Parses CENC sample offsets, IVs, and codec metadata from a `moov` box slice.
pub fn parse_mp4_cenc_meta(moov_bytes: &[u8], _moov_file_offset: u64) -> Result<Mp4CencMeta> {
    let mut meta = Mp4TrackMeta::default();
    parse_boxes(moov_bytes, 0, moov_bytes.len(), &mut meta)?;

    if meta.sample_sizes.is_empty() || meta.ivs.is_empty() || meta.chunk_offsets.is_empty() {
        return Err(anyhow!(
            "MP4 CENC 元数据不完整 (samples={}, ivs={}, chunks={})",
            meta.sample_sizes.len(),
            meta.ivs.len(),
            meta.chunk_offsets.len()
        ));
    }

    let mut sample_positions: Vec<(u64, usize)> = Vec::with_capacity(meta.sample_sizes.len());
    let mut sample_idx = 0usize;

    for chunk_idx in 0..meta.chunk_offsets.len() {
        let chunk_num = (chunk_idx + 1) as u32;
        let samples_in_chunk = meta
            .stsc
            .iter()
            .rev()
            .find(|e| e.first_chunk <= chunk_num)
            .map(|e| e.samples_per_chunk as usize)
            .unwrap_or(1);

        let mut offset = meta.chunk_offsets[chunk_idx];
        for _ in 0..samples_in_chunk {
            if sample_idx >= meta.sample_sizes.len() {
                break;
            }
            let sz = meta.sample_sizes[sample_idx] as usize;
            sample_positions.push((offset, sz));
            offset = offset.saturating_add(sz as u64);
            sample_idx += 1;
        }
    }

    let format = if !meta.flac_meta.is_empty() {
        DecryptedFormat::Flac
    } else {
        DecryptedFormat::M4a
    };

    Ok(Mp4CencMeta {
        sample_positions,
        ivs: meta.ivs,
        flac_meta: meta.flac_meta,
        stsd_rel_range: meta.stsd_range,
        format,
    })
}

/// Decrypts a CENC-AES-128-CTR encrypted MP4 (M4A or FLAC-in-MP4) using the 16-byte key.
pub fn decrypt_cenc_mp4(raw: &[u8], key: &[u8; 16]) -> Result<(Vec<u8>, DecryptedFormat)> {
    let mut meta = Mp4TrackMeta::default();
    parse_boxes(raw, 0, raw.len(), &mut meta)?;

    if meta.sample_sizes.is_empty() || meta.ivs.is_empty() || meta.chunk_offsets.is_empty() {
        return Err(anyhow!(
            "MP4 CENC 元数据不完整 (samples={}, ivs={}, chunks={})",
            meta.sample_sizes.len(),
            meta.ivs.len(),
            meta.chunk_offsets.len()
        ));
    }

    // Build per-sample byte offsets from stsc + stco/co64 + stsz
    let mut sample_positions: Vec<(usize, usize)> = Vec::with_capacity(meta.sample_sizes.len());
    let mut sample_idx = 0usize;
    let total_chunks = meta.chunk_offsets.len();

    for chunk_idx in 0..total_chunks {
        let chunk_num = (chunk_idx + 1) as u32;
        let samples_in_chunk = meta
            .stsc
            .iter()
            .rev()
            .find(|e| e.first_chunk <= chunk_num)
            .map(|e| e.samples_per_chunk as usize)
            .unwrap_or(1);

        let mut offset = meta.chunk_offsets[chunk_idx] as usize;
        for _ in 0..samples_in_chunk {
            if sample_idx >= meta.sample_sizes.len() {
                break;
            }
            let sz = meta.sample_sizes[sample_idx] as usize;
            sample_positions.push((offset, sz));
            offset = offset.saturating_add(sz);
            sample_idx += 1;
        }
    }

    let count = sample_positions.len().min(meta.ivs.len());

    if !meta.flac_meta.is_empty() {
        // FLAC-in-MP4 -> standalone FLAC stream
        let total_audio: usize = sample_positions[..count].iter().map(|(_, s)| *s).sum();
        let mut out = Vec::with_capacity(4 + meta.flac_meta.len() + total_audio);
        out.extend_from_slice(b"fLaC");
        out.extend_from_slice(&meta.flac_meta);

        for i in 0..count {
            let (off, sz) = sample_positions[i];
            if off + sz > raw.len() {
                break;
            }
            let mut buf = raw[off..off + sz].to_vec();
            let mut cipher = Aes128Ctr::new(key.into(), (&meta.ivs[i]).into());
            cipher.apply_keystream(&mut buf);
            out.extend_from_slice(&buf);
        }
        Ok((out, DecryptedFormat::Flac))
    } else {
        // M4A -> decrypt mdat samples in place and rename 'enca' -> 'mp4a'
        let mut out = raw.to_vec();
        for i in 0..count {
            let (off, sz) = sample_positions[i];
            if off + sz > out.len() {
                break;
            }
            let mut cipher = Aes128Ctr::new(key.into(), (&meta.ivs[i]).into());
            cipher.apply_keystream(&mut out[off..off + sz]);
        }
        if let Some((s, e)) = meta.stsd_range {
            if let Some(rel) = out[s..e].windows(4).position(|w| w == b"enca") {
                out[s + rel..s + rel + 4].copy_from_slice(b"mp4a");
            }
        }
        Ok((out, DecryptedFormat::M4a))
    }
}
