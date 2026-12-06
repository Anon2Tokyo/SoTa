use crate::decrypt::{parse_mp4_cenc_meta, DecryptedFormat, Mp4CencMeta};
use aes::cipher::{KeyIvInit, StreamCipher, StreamCipherSeek};
use anyhow::{anyhow, Context, Result};
use std::collections::VecDeque;
use std::io::{self, Read, Seek, SeekFrom};
use std::time::Duration;
use symphonia::core::io::MediaSource;

type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

const CHUNK_SIZE: usize = 256 * 1024; // 256 KB per Range request
const MAX_CACHED_CHUNKS: usize = 8;   // 2 MB max RAM cache!

struct RangeReader {
    rt: tokio::runtime::Handle,
    http: reqwest::Client,
    primary_url: String,
    backup_url: Option<String>,
    total_len: u64,
    cache: VecDeque<(u64, Vec<u8>)>, // (chunk_index, bytes)
}

impl RangeReader {
    fn open(rt: tokio::runtime::Handle, primary_url: String, backup_url: Option<String>) -> Result<Self> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(12))
            .read_timeout(Duration::from_secs(20))
            .build()?;

        let (first_chunk, total_len) = rt.block_on(fetch_range_with_fallback(
            &http,
            &primary_url,
            backup_url.as_deref(),
            0,
            CHUNK_SIZE as u64 - 1,
        ))?;

        let mut cache = VecDeque::with_capacity(MAX_CACHED_CHUNKS);
        cache.push_back((0, first_chunk));

        Ok(Self {
            rt,
            http,
            primary_url,
            backup_url,
            total_len,
            cache,
        })
    }

    fn total_len(&self) -> u64 {
        self.total_len
    }

    fn get_chunk(&mut self, chunk_idx: u64) -> io::Result<&[u8]> {
        if let Some(pos) = self.cache.iter().position(|(idx, _)| *idx == chunk_idx) {
            if let Some(entry) = self.cache.remove(pos) {
                self.cache.push_back(entry);
            }
            return Ok(&self.cache.back().unwrap().1);
        }

        let start = chunk_idx * (CHUNK_SIZE as u64);
        if start >= self.total_len {
            return Ok(&[]);
        }
        let end = (start + (CHUNK_SIZE as u64) - 1).min(self.total_len.saturating_sub(1));

        let (bytes, _) = self
            .rt
            .block_on(fetch_range_with_fallback(
                &self.http,
                &self.primary_url,
                self.backup_url.as_deref(),
                start,
                end,
            ))
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e.to_string()))?;

        if self.cache.len() >= MAX_CACHED_CHUNKS {
            self.cache.pop_front();
        }
        self.cache.push_back((chunk_idx, bytes));
        Ok(&self.cache.back().unwrap().1)
    }

    fn read_at(&mut self, offset: u64, dst: &mut [u8]) -> io::Result<usize> {
        if offset >= self.total_len || dst.is_empty() {
            return Ok(0);
        }
        let max_readable = (self.total_len - offset).min(dst.len() as u64) as usize;
        let mut written = 0usize;

        while written < max_readable {
            let cur = offset + written as u64;
            let chunk_idx = cur / (CHUNK_SIZE as u64);
            let in_chunk = (cur % (CHUNK_SIZE as u64)) as usize;
            let chunk = self.get_chunk(chunk_idx)?;
            if in_chunk >= chunk.len() {
                break;
            }
            let avail = chunk.len() - in_chunk;
            let take = avail.min(max_readable - written);
            dst[written..written + take].copy_from_slice(&chunk[in_chunk..in_chunk + take]);
            written += take;
        }
        Ok(written)
    }

    fn read_exact_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        let mut filled = 0;
        while filled < len {
            let n = self.read_at(offset + filled as u64, &mut buf[filled..])?;
            if n == 0 {
                return Err(anyhow!("Range 读取提前到达 EOF (off={}, need={})", offset, len));
            }
            filled += n;
        }
        Ok(buf)
    }
}

async fn fetch_range_with_fallback(
    http: &reqwest::Client,
    primary: &str,
    backup: Option<&str>,
    start: u64,
    end: u64,
) -> Result<(Vec<u8>, u64)> {
    match fetch_range_once(http, primary, start, end).await {
        Ok(v) => Ok(v),
        Err(first_err) => {
            if let Some(bk) = backup.filter(|u| *u != primary) {
                fetch_range_once(http, bk, start, end)
                    .await
                    .with_context(|| format!("主链({})与备链 Range 均失败", first_err))
            } else {
                Err(first_err)
            }
        }
    }
}

async fn fetch_range_once(
    http: &reqwest::Client,
    url: &str,
    start: u64,
    end: u64,
) -> Result<(Vec<u8>, u64)> {
    let range_header = format!("bytes={}-{}", start, end);
    let resp = http
        .get(url)
        .header("Range", &range_header)
        .send()
        .await
        .context("Range 请求失败")?
        .error_for_status()
        .context("Range 响应错误")?;

    let total_len = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.rsplit('/').next())
        .and_then(|s| s.parse::<u64>().ok())
        .or_else(|| {
            resp.headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
        });

    let bytes = resp.bytes().await.context("读取 Range 数据失败")?.to_vec();
    let total = total_len.unwrap_or(start + bytes.len() as u64);
    Ok((bytes, total))
}

enum StreamMode {
    Plain,
    EncryptedM4a {
        key: [u8; 16],
        moov_offset: u64,
        moov_patched: Vec<u8>,
        samples: Vec<(u64, usize, [u8; 16])>, // (file_offset, size, iv)
    },
    EncryptedFlac {
        key: [u8; 16],
        header: Vec<u8>, // "fLaC" + dfLa metadata
        // (virtual_offset, raw_file_offset, size, iv)
        samples: Vec<(u64, u64, usize, [u8; 16])>,
        virtual_len: u64,
    },
}

/// On-the-fly HTTP Range + CENC AES-128-CTR decrypting MediaSource for Symphonia.
/// Keeps RAM usage fixed at ~2 MB regardless of track size and starts playback in ~0.3-0.5s.
pub struct StreamingAudioSource {
    reader: RangeReader,
    mode: StreamMode,
    pos: u64,
    detected_ext: &'static str,
}

impl StreamingAudioSource {
    pub fn open(
        rt: tokio::runtime::Handle,
        primary_url: String,
        backup_url: Option<String>,
        key: Option<[u8; 16]>,
        fallback_ext: &str,
    ) -> Result<Self> {
        let mut reader = RangeReader::open(rt, primary_url, backup_url)?;

        let Some(aes_key) = key else {
            let ext = if fallback_ext.eq_ignore_ascii_case("flac") {
                "flac"
            } else {
                "m4a"
            };
            return Ok(Self {
                reader,
                mode: StreamMode::Plain,
                pos: 0,
                detected_ext: ext,
            });
        };

        // Locate top-level 'moov' box using minimal Range reads
        let (moov_offset, moov_size) = find_top_level_box(&mut reader, b"moov")?
            .ok_or_else(|| anyhow!("MP4 流中未找到 moov 盒"))?;
        if moov_size > 16 * 1024 * 1024 {
            return Err(anyhow!("moov 盒体积异常: {} bytes", moov_size));
        }

        let mut moov_bytes = reader.read_exact_at(moov_offset, moov_size as usize)?;
        let meta: Mp4CencMeta = parse_mp4_cenc_meta(&moov_bytes, moov_offset)?;

        let count = meta.sample_positions.len().min(meta.ivs.len());
        if count == 0 {
            return Err(anyhow!("CENC 样本索引为空"));
        }

        match meta.format {
            DecryptedFormat::Flac => {
                let mut header = Vec::with_capacity(4 + meta.flac_meta.len());
                header.extend_from_slice(b"fLaC");
                header.extend_from_slice(&meta.flac_meta);

                let mut v_off = header.len() as u64;
                let mut samples = Vec::with_capacity(count);
                for i in 0..count {
                    let (raw_off, sz) = meta.sample_positions[i];
                    samples.push((v_off, raw_off, sz, meta.ivs[i]));
                    v_off += sz as u64;
                }

                Ok(Self {
                    reader,
                    mode: StreamMode::EncryptedFlac {
                        key: aes_key,
                        header,
                        samples,
                        virtual_len: v_off,
                    },
                    pos: 0,
                    detected_ext: "flac",
                })
            }
            DecryptedFormat::M4a => {
                // Patch 'enca' -> 'mp4a' inside our cached moov_bytes
                if let Some((rel_s, rel_e)) = meta.stsd_rel_range {
                    if rel_e <= moov_bytes.len() {
                        if let Some(idx) = moov_bytes[rel_s..rel_e].windows(4).position(|w| w == b"enca") {
                            moov_bytes[rel_s + idx..rel_s + idx + 4].copy_from_slice(b"mp4a");
                        }
                    }
                }
                let mut samples = Vec::with_capacity(count);
                for i in 0..count {
                    let (raw_off, sz) = meta.sample_positions[i];
                    samples.push((raw_off, sz, meta.ivs[i]));
                }
                Ok(Self {
                    reader,
                    mode: StreamMode::EncryptedM4a {
                        key: aes_key,
                        moov_offset,
                        moov_patched: moov_bytes,
                        samples,
                    },
                    pos: 0,
                    detected_ext: "m4a",
                })
            }
        }
    }

    pub fn extension(&self) -> &'static str {
        self.detected_ext
    }

    fn virtual_len(&self) -> u64 {
        match &self.mode {
            StreamMode::Plain | StreamMode::EncryptedM4a { .. } => self.reader.total_len(),
            StreamMode::EncryptedFlac { virtual_len, .. } => *virtual_len,
        }
    }
}

fn find_top_level_box(reader: &mut RangeReader, target: &[u8; 4]) -> Result<Option<(u64, u64)>> {
    let total = reader.total_len();
    let mut pos = 0u64;
    let mut hdr = [0u8; 16];

    while pos + 8 <= total {
        let n = reader.read_at(pos, &mut hdr[..8])?;
        if n < 8 {
            break;
        }
        let raw_size = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
        let box_type = [hdr[4], hdr[5], hdr[6], hdr[7]];

        let box_size = if raw_size == 1 {
            if reader.read_at(pos + 8, &mut hdr[8..16])? < 8 {
                break;
            }
            u64::from_be_bytes([
                hdr[8], hdr[9], hdr[10], hdr[11], hdr[12], hdr[13], hdr[14], hdr[15],
            ])
        } else if raw_size == 0 {
            total - pos
        } else {
            raw_size
        };

        if box_size < 8 || pos + box_size > total {
            break;
        }
        if &box_type == target {
            return Ok(Some((pos, box_size)));
        }
        pos += box_size;
    }
    Ok(None)
}

impl Read for StreamingAudioSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let total = self.virtual_len();
        if self.pos >= total || buf.is_empty() {
            return Ok(0);
        }

        let read_len = (total - self.pos).min(buf.len() as u64) as usize;
        let out = &mut buf[..read_len];
        let start = self.pos;

        match &self.mode {
            StreamMode::Plain => {
                let n = self.reader.read_at(start, out)?;
                self.pos += n as u64;
                Ok(n)
            }
            StreamMode::EncryptedM4a {
                key,
                moov_offset,
                moov_patched,
                samples,
            } => {
                let n = self.reader.read_at(start, out)?;
                let end = start + n as u64;

                // Overlay patched moov bytes if [start..end) intersects moov
                let moov_end = *moov_offset + moov_patched.len() as u64;
                if start < moov_end && end > *moov_offset {
                    let ov_s = start.max(*moov_offset);
                    let ov_e = end.min(moov_end);
                    let dst_s = (ov_s - start) as usize;
                    let src_s = (ov_s - *moov_offset) as usize;
                    let len = (ov_e - ov_s) as usize;
                    out[dst_s..dst_s + len].copy_from_slice(&moov_patched[src_s..src_s + len]);
                }

                // Decrypt any CENC samples intersecting [start..end)
                let first_idx = samples.partition_point(|(off, sz, _)| off + (*sz as u64) <= start);
                for &(s_off, s_sz, ref iv) in &samples[first_idx..] {
                    if s_off >= end {
                        break;
                    }
                    let s_end = s_off + s_sz as u64;
                    let ov_s = start.max(s_off);
                    let ov_e = end.min(s_end);
                    if ov_e > ov_s {
                        let dst_s = (ov_s - start) as usize;
                        let len = (ov_e - ov_s) as usize;
                        let in_sample_off = ov_s - s_off;
                        let mut cipher = Aes128Ctr::new(key.into(), iv.into());
                        cipher.seek(in_sample_off);
                        cipher.apply_keystream(&mut out[dst_s..dst_s + len]);
                    }
                }

                self.pos += n as u64;
                Ok(n)
            }
            StreamMode::EncryptedFlac {
                key,
                header,
                samples,
                ..
            } => {
                let mut written = 0usize;
                let hdr_len = header.len() as u64;

                // Serve FLAC header bytes first
                if start < hdr_len {
                    let h_s = start as usize;
                    let take = ((hdr_len - start) as usize).min(read_len);
                    out[..take].copy_from_slice(&header[h_s..h_s + take]);
                    written += take;
                }

                // Serve decrypted FLAC sample frames
                if written < read_len {
                    let mut cur_v = start + written as u64;
                    let target_end = start + read_len as u64;
                    let first_idx =
                        samples.partition_point(|(v_off, _, sz, _)| v_off + (*sz as u64) <= cur_v);

                    for &(v_off, raw_off, sz, ref iv) in &samples[first_idx..] {
                        if cur_v >= target_end || v_off >= target_end {
                            break;
                        }
                        let v_end = v_off + sz as u64;
                        let ov_s = cur_v.max(v_off);
                        let ov_e = target_end.min(v_end);
                        if ov_e > ov_s {
                            let in_sample = ov_s - v_off;
                            let len = (ov_e - ov_s) as usize;
                            let dst_slice = &mut out[written..written + len];
                            let n = self.reader.read_at(raw_off + in_sample, dst_slice)?;
                            let mut cipher = Aes128Ctr::new(key.into(), iv.into());
                            cipher.seek(in_sample);
                            cipher.apply_keystream(&mut dst_slice[..n]);
                            written += n;
                            cur_v += n as u64;
                            if n < len {
                                break;
                            }
                        }
                    }
                }

                self.pos += written as u64;
                Ok(written)
            }
        }
    }
}

impl Seek for StreamingAudioSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let total = self.virtual_len() as i64;
        let next = match style {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::End(delta) => total + delta,
            SeekFrom::Current(delta) => (self.pos as i64) + delta,
        };
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before 0"));
        }
        self.pos = (next as u64).min(self.virtual_len());
        Ok(self.pos)
    }
}

impl MediaSource for StreamingAudioSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        Some(self.virtual_len())
    }
}
