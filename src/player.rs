use crate::api::StreamSpec;
use crate::stream::StreamingAudioSource;
use anyhow::{anyhow, Result};
use rodio::source::SeekError;
use rodio::{OutputStream, Sink, Source};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use symphonia::core::audio::{AudioBufferRef, SampleBuffer, SignalSpec};
use symphonia::core::codecs::{Decoder as SymDecoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

struct SymphoniaSource {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymDecoder>,
    track_id: u32,
    sample_buf: Vec<f32>,
    conv_buf: Option<SampleBuffer<f32>>,
    buf_pos: usize,
    channels: u16,
    sample_rate: u32,
    total_duration: Option<Duration>,
}

impl SymphoniaSource {
    fn open_stream(rt: tokio::runtime::Handle, spec: &StreamSpec) -> Result<Self> {
        let stream_src = StreamingAudioSource::open(
            rt,
            spec.primary_url.clone(),
            spec.backup_url.clone(),
            spec.aes_key,
            &spec.file_ext,
        )?;
        let ext = stream_src.extension();
        let mss = MediaSourceStream::new(Box::new(stream_src), Default::default());

        let mut hint = Hint::new();
        if !ext.is_empty() {
            hint.with_extension(ext);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| anyhow!("音频容器探测失败 ({}): {}", ext, e))?;

        let format = probed.format;
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| anyhow!("未找到可解码的音频轨"))?;

        let track_id = track.id;
        let codec_params = track.codec_params.clone();
        let channels = codec_params
            .channels
            .map(|c| c.count() as u16)
            .unwrap_or(2);
        let sample_rate = codec_params.sample_rate.unwrap_or(44100);
        let total_duration = codec_params
            .n_frames
            .zip(codec_params.time_base)
            .map(|(n, tb)| {
                let t = tb.calc_time(n);
                Duration::from_secs_f64(t.seconds as f64 + t.frac)
            });

        let decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| anyhow!("创建音频解码器失败: {}", e))?;

        let mut src = Self {
            format,
            decoder,
            track_id,
            sample_buf: Vec::with_capacity(8192),
            conv_buf: None,
            buf_pos: 0,
            channels,
            sample_rate,
            total_duration,
        };

        // Decode first packet to confirm actual channels / sample_rate
        src.decode_next_packet();
        Ok(src)
    }
}

pub fn verify_stream(rt: tokio::runtime::Handle, spec: &StreamSpec) -> Result<(u16, u32, usize)> {
    let src = SymphoniaSource::open_stream(rt, spec)?;
    Ok((src.channels, src.sample_rate, src.sample_buf.len()))
}

impl SymphoniaSource {

    fn decode_next_packet(&mut self) -> bool {
        self.sample_buf.clear();
        self.buf_pos = 0;

        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(_) => return false,
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(audio_buf) => {
                    let spec: SignalSpec = *audio_buf.spec();
                    self.channels = spec.channels.count() as u16;
                    self.sample_rate = spec.rate;

                    let frames = audio_buf.frames();
                    if frames == 0 {
                        continue;
                    }
                    let needed_samples = frames * spec.channels.count();
                    let need_new = match &self.conv_buf {
                        Some(sb) => sb.capacity() < needed_samples,
                        None => true,
                    };
                    if need_new {
                        self.conv_buf = Some(SampleBuffer::<f32>::new(frames as u64, spec));
                    }
                    let sbuf = self.conv_buf.as_mut().unwrap();
                    copy_interleaved(audio_buf, sbuf);
                    self.sample_buf.extend_from_slice(sbuf.samples());
                    return true;
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(SymError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(_) => return false,
            }
        }
    }
}

fn copy_interleaved(buf: AudioBufferRef<'_>, dst: &mut SampleBuffer<f32>) {
    dst.copy_interleaved_ref(buf);
}

impl Iterator for SymphoniaSource {
    type Item = f32;

    fn next(&mut self) -> Option<Self::Item> {
        if self.buf_pos >= self.sample_buf.len() && !self.decode_next_packet() {
            return None;
        }
        let sample = self.sample_buf[self.buf_pos];
        self.buf_pos += 1;
        Some(sample)
    }
}

impl Source for SymphoniaSource {
    fn current_frame_len(&self) -> Option<usize> {
        let rem = self.sample_buf.len().saturating_sub(self.buf_pos);
        if rem > 0 { Some(rem) } else { None }
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total_duration
    }

    fn try_seek(&mut self, pos: Duration) -> std::result::Result<(), SeekError> {
        let secs = pos.as_secs();
        let frac = pos.subsec_nanos() as f64 / 1_000_000_000.0;
        let target = SeekTo::Time {
            time: Time::new(secs, frac),
            track_id: Some(self.track_id),
        };
        self.format
            .seek(SeekMode::Coarse, target)
            .map_err(|_| SeekError::NotSupported {
                underlying_source: "symphonia",
            })?;
        self.decoder.reset();
        self.sample_buf.clear();
        self.buf_pos = 0;
        Ok(())
    }
}

enum PlayerCmd {
    PlayStream(StreamSpec),
    TogglePause,
    SeekDelta(f64),
    SetVolume(f32),
    Stop,
}

#[derive(Debug, Clone)]
pub struct PlaybackSnapshot {
    pub is_playing: bool,
    pub is_paused: bool,
    pub elapsed_secs: f64,
    pub duration_secs: f64,
    pub volume: f32,
    pub finished: bool,
    pub last_error: Option<String>,
}

pub struct AudioPlayer {
    tx: mpsc::Sender<PlayerCmd>,
    state: Arc<Mutex<PlaybackSnapshot>>,
    _alive: Arc<AtomicBool>,
}

impl AudioPlayer {
    pub fn spawn(rt: tokio::runtime::Handle, initial_volume: f32) -> Self {
        let (tx, rx) = mpsc::channel::<PlayerCmd>();
        let state = Arc::new(Mutex::new(PlaybackSnapshot {
            is_playing: false,
            is_paused: false,
            elapsed_secs: 0.0,
            duration_secs: 0.0,
            volume: initial_volume.clamp(0.0, 1.5),
            finished: false,
            last_error: None,
        }));
        let alive = Arc::new(AtomicBool::new(true));

        let st = Arc::clone(&state);
        thread::spawn(move || {
            let stream = OutputStream::try_default();
            let (_stream, handle) = match stream {
                Ok(pair) => pair,
                Err(e) => {
                    if let Ok(mut s) = st.lock() {
                        s.last_error = Some(format!("音频输出初始化失败: {}", e));
                    }
                    return;
                }
            };

            let mut sink: Option<Sink> = None;
            let mut base_offset_secs = 0.0f64;
            let mut started_at: Option<Instant> = None;
            let mut paused_accum = Duration::ZERO;
            let mut pause_started: Option<Instant> = None;
            let mut volume = initial_volume.clamp(0.0, 1.5);
            let mut duration_secs = 0.0f64;

            let calc_elapsed = |base: f64,
                                st_at: Option<Instant>,
                                p_acc: Duration,
                                p_st: Option<Instant>,
                                dur: f64|
             -> f64 {
                let running = if let Some(s) = st_at {
                    let extra = p_st.map(|p| p.elapsed()).unwrap_or(Duration::ZERO);
                    s.elapsed().saturating_sub(p_acc + extra).as_secs_f64()
                } else {
                    0.0
                };
                let total = (base + running).max(0.0);
                if dur > 0.0 { total.min(dur) } else { total }
            };

            loop {
                match rx.recv_timeout(Duration::from_millis(80)) {
                    Ok(PlayerCmd::PlayStream(spec)) => {
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        let dur = spec.duration_secs;
                        let init_res = catch_unwind(AssertUnwindSafe(|| {
                            let new_sink = Sink::try_new(&handle)
                                .map_err(|e| anyhow!("创建音频 Sink 失败: {}", e))?;
                            let source = SymphoniaSource::open_stream(rt.clone(), &spec)?;
                            new_sink.set_volume(volume);
                            new_sink.append(source);
                            Ok::<Sink, anyhow::Error>(new_sink)
                        }));

                        match init_res {
                            Ok(Ok(new_sink)) => {
                                sink = Some(new_sink);
                                base_offset_secs = 0.0;
                                started_at = Some(Instant::now());
                                paused_accum = Duration::ZERO;
                                pause_started = None;
                                duration_secs = dur;
                                if let Ok(mut s) = st.lock() {
                                    s.is_playing = true;
                                    s.is_paused = false;
                                    s.elapsed_secs = 0.0;
                                    s.duration_secs = dur;
                                    s.finished = false;
                                    s.last_error = None;
                                }
                            }
                            Ok(Err(e)) => {
                                if let Ok(mut s) = st.lock() {
                                    s.is_playing = false;
                                    s.last_error = Some(e.to_string());
                                }
                            }
                            Err(_) => {
                                if let Ok(mut s) = st.lock() {
                                    s.is_playing = false;
                                    s.last_error = Some("音频解码器内部异常（已安全拦截）".into());
                                }
                            }
                        }
                    }
                    Ok(PlayerCmd::TogglePause) => {
                        if let Some(ref sk) = sink {
                            if sk.is_paused() {
                                sk.play();
                                if let Some(ps) = pause_started.take() {
                                    paused_accum += ps.elapsed();
                                }
                                if let Ok(mut s) = st.lock() {
                                    s.is_paused = false;
                                }
                            } else {
                                sk.pause();
                                pause_started = Some(Instant::now());
                                if let Ok(mut s) = st.lock() {
                                    s.is_paused = true;
                                }
                            }
                        }
                    }
                    Ok(PlayerCmd::SeekDelta(delta)) => {
                        if let Some(ref sk) = sink {
                            let cur = calc_elapsed(
                                base_offset_secs,
                                started_at,
                                paused_accum,
                                pause_started,
                                duration_secs,
                            );
                            let target = (cur + delta).clamp(0.0, (duration_secs - 0.5).max(0.0));
                            match sk.try_seek(Duration::from_secs_f64(target)) {
                                Ok(()) => {
                                    base_offset_secs = target;
                                    started_at = Some(Instant::now());
                                    paused_accum = Duration::ZERO;
                                    if sk.is_paused() {
                                        pause_started = Some(Instant::now());
                                    } else {
                                        pause_started = None;
                                    }
                                    if let Ok(mut s) = st.lock() {
                                        s.elapsed_secs = target;
                                        s.last_error = None;
                                    }
                                }
                                Err(e) => {
                                    if let Ok(mut s) = st.lock() {
                                        s.last_error = Some(format!("当前音频不支持 Seek: {:?}", e));
                                    }
                                }
                            }
                        }
                    }
                    Ok(PlayerCmd::SetVolume(v)) => {
                        volume = v.clamp(0.0, 1.5);
                        if let Some(ref sk) = sink {
                            sk.set_volume(volume);
                        }
                        if let Ok(mut s) = st.lock() {
                            s.volume = volume;
                        }
                    }
                    Ok(PlayerCmd::Stop) => {
                        if let Some(old) = sink.take() {
                            old.stop();
                        }
                        started_at = None;
                        base_offset_secs = 0.0;
                        if let Ok(mut s) = st.lock() {
                            s.is_playing = false;
                            s.is_paused = false;
                            s.elapsed_secs = 0.0;
                            s.finished = false;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                if let Some(ref sk) = sink {
                    let is_empty = sk.empty();
                    let elapsed = calc_elapsed(
                        base_offset_secs,
                        started_at,
                        paused_accum,
                        pause_started,
                        duration_secs,
                    );
                    if let Ok(mut s) = st.lock() {
                        s.elapsed_secs = elapsed;
                        if is_empty && s.is_playing {
                            s.is_playing = false;
                            s.finished = true;
                        }
                    }
                }
            }
        });

        Self {
            tx,
            state,
            _alive: alive,
        }
    }

    pub fn play_stream(&self, spec: StreamSpec) -> Result<()> {
        // Synchronously clear stale `finished` / `is_playing` before enqueuing the command,
        // preventing the main loop from observing the previous track's `finished == true`
        // while the audio thread is still fetching the new stream's first chunk.
        if let Ok(mut s) = self.state.lock() {
            s.finished = false;
            s.is_playing = false;
            s.is_paused = false;
            s.elapsed_secs = 0.0;
            s.duration_secs = spec.duration_secs;
            s.last_error = None;
        }
        self.tx
            .send(PlayerCmd::PlayStream(spec))
            .map_err(|_| anyhow!("音频线程已退出"))
    }

    pub fn toggle_pause(&self) {
        let _ = self.tx.send(PlayerCmd::TogglePause);
    }

    pub fn seek_delta(&self, delta_secs: f64) {
        let _ = self.tx.send(PlayerCmd::SeekDelta(delta_secs));
    }

    pub fn set_volume(&self, volume: f32) {
        let _ = self.tx.send(PlayerCmd::SetVolume(volume));
    }

    pub fn stop(&self) {
        if let Ok(mut s) = self.state.lock() {
            s.finished = false;
            s.is_playing = false;
            s.is_paused = false;
            s.elapsed_secs = 0.0;
        }
        let _ = self.tx.send(PlayerCmd::Stop);
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        self.state.lock().map(|s| s.clone()).unwrap_or(PlaybackSnapshot {
            is_playing: false,
            is_paused: false,
            elapsed_secs: 0.0,
            duration_secs: 0.0,
            volume: 0.8,
            finished: false,
            last_error: None,
        })
    }
}
