use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use anyhow::Result;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use tracing::{info, warn};

use super::pulse;

fn preferred_devices_store() -> &'static RwLock<(String, String)> {
    static STORE: OnceLock<RwLock<(String, String)>> = OnceLock::new();
    STORE.get_or_init(|| RwLock::new(("default".to_string(), "default".to_string())))
}

pub struct AudioDeviceManager {
    is_muted: Arc<AtomicBool>,
    codec_sample_rate: Arc<AtomicU32>,
    pulse_stop: Arc<AtomicBool>,
    _input_stream: Option<Stream>,
    _output_stream: Option<Stream>,
    output_buffer: Arc<Mutex<VecDeque<f32>>>,
    input_buffer: Arc<Mutex<VecDeque<i16>>>,
    input_primed: AtomicBool,
}

impl Drop for AudioDeviceManager {
    fn drop(&mut self) {
        self.pulse_stop.store(true, Ordering::SeqCst);
    }
}

impl std::fmt::Debug for AudioDeviceManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioDeviceManager")
            .field("is_muted", &self.is_muted)
            .finish()
    }
}

// Safety: cpal::Stream handles audio device callbacks. The stream handles can be safely held and dropped across threads.
unsafe impl Send for AudioDeviceManager {}
unsafe impl Sync for AudioDeviceManager {}


#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub description: String,
}

impl AudioDeviceManager {
    /// Updates the preferred call audio output and input device IDs (`"default"` uses the system default).
    pub fn set_preferred_devices(output_id: &str, input_id: &str) {
        let out = output_id.trim();
        let inp = input_id.trim();
        let out_norm = if out.is_empty() { "default" } else { out };
        let in_norm = if inp.is_empty() { "default" } else { inp };
        if let Ok(mut guard) = preferred_devices_store().write() {
            *guard = (out_norm.to_string(), in_norm.to_string());
        }
    }

    /// Returns the currently configured `(output_device_id, input_device_id)`.
    pub fn preferred_devices() -> (String, String) {
        preferred_devices_store()
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| ("default".to_string(), "default".to_string()))
    }

    /// Lists available local audio output devices (native `libpulse`, `pactl` fallback, then CPAL).
    /// Excludes network AirPlay (`raop_sink.`) devices to keep the list focused on local hardware.
    pub fn list_output_devices() -> Vec<AudioDeviceInfo> {
        let mut devices = vec![AudioDeviceInfo {
            id: "default".to_string(),
            description: "System Default".to_string(),
        }];

        if let Some(pa_devs) = pulse::list_sinks() {
            devices.extend(pa_devs);
        } else if let Ok(output) = std::process::Command::new("pactl")
            .args(["list", "sinks"])
            .env("LC_ALL", "C")
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let mut current_name: Option<String> = None;
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("Name:") {
                        current_name = Some(rest.trim().to_string());
                    } else if let Some(rest) = trimmed.strip_prefix("Description:") {
                        if let Some(name) = current_name.take() {
                            if !name.starts_with("raop_sink.") {
                                devices.push(AudioDeviceInfo {
                                    id: name,
                                    description: rest.trim().to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        if devices.len() == 1 {
            let host = cpal::default_host();
            if let Ok(out_devs) = host.output_devices() {
                for d in out_devs {
                    if let Ok(name) = d.name() {
                        if name != "default" && !name.starts_with("null") {
                            devices.push(AudioDeviceInfo {
                                id: name.clone(),
                                description: name,
                            });
                        }
                    }
                }
            }
        }

        devices
    }

    /// Lists available local microphone input devices (native `libpulse`, `pactl` fallback, then CPAL).
    /// Excludes `.monitor` loopback sources and network AirPlay (`raop_sink.`) devices.
    pub fn list_input_devices() -> Vec<AudioDeviceInfo> {
        let mut devices = vec![AudioDeviceInfo {
            id: "default".to_string(),
            description: "System Default".to_string(),
        }];

        if let Some(pa_devs) = pulse::list_sources() {
            devices.extend(pa_devs);
        } else if let Ok(output) = std::process::Command::new("pactl")
            .args(["list", "sources"])
            .env("LC_ALL", "C")
            .output()
        {
            if output.status.success() {
                let text = String::from_utf8_lossy(&output.stdout);
                let mut current_name: Option<String> = None;
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("Name:") {
                        current_name = Some(rest.trim().to_string());
                    } else if let Some(rest) = trimmed.strip_prefix("Description:") {
                        if let Some(name) = current_name.take() {
                            if !name.ends_with(".monitor") && !name.starts_with("raop_sink.") {
                                devices.push(AudioDeviceInfo {
                                    id: name,
                                    description: rest.trim().to_string(),
                                });
                            }
                        }
                    }
                }
            }
        }

        if devices.len() == 1 {
            let host = cpal::default_host();
            if let Ok(in_devs) = host.input_devices() {
                for d in in_devs {
                    if let Ok(name) = d.name() {
                        if name != "default" && !name.starts_with("null") {
                            devices.push(AudioDeviceInfo {
                                id: name.clone(),
                                description: name,
                            });
                        }
                    }
                }
            }
        }

        devices
    }

    /// Attempts to initialize the configured audio input and output devices (default 8 kHz codec rate).
    /// Returns None if no audio hardware is available (e.g. headless container).
    pub fn try_init() -> Option<Self> {
        Self::try_init_with_rate(DEFAULT_TELEPHONY_RATE)
    }

    /// Attempts to initialize the configured audio input and output devices for the given codec sample rate
    /// (8,000 Hz for G.711, 16,000 Hz for G.722 HD-Voice, 48,000 Hz for Opus Fullband).
    pub fn try_init_with_rate(sample_rate: u32) -> Option<Self> {
        let host = cpal::default_host();
        let in_dev = host.default_input_device();
        let out_dev = host.default_output_device();

        if in_dev.is_none() && out_dev.is_none() {
            warn!("No audio hardware devices found (headless mode)");
            return None;
        }

        let (pref_out, pref_in) = Self::preferred_devices();
        let rate = sample_rate.max(8_000);
        info!(
            "Audio hardware detected: preferred output='{}', input='{}' (default in={:?}, out={:?}, codec rate: {} Hz)",
            pref_out,
            pref_in,
            in_dev.as_ref().and_then(|d| d.name().ok()),
            out_dev.as_ref().and_then(|d| d.name().ok()),
            rate
        );

        let mut mgr = Self {
            is_muted: Arc::new(AtomicBool::new(false)),
            codec_sample_rate: Arc::new(AtomicU32::new(rate)),
            pulse_stop: Arc::new(AtomicBool::new(false)),
            _input_stream: None,
            _output_stream: None,
            output_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(48_000))),
            input_buffer: Arc::new(Mutex::new(VecDeque::with_capacity(48_000))),
            input_primed: AtomicBool::new(false),
        };

        // Try starting playback and recording streams
        if let Err(e) = mgr.start_playback() {
            warn!("Could not start audio playback stream: {}", e);
        }
        if let Err(e) = mgr.start_recording() {
            warn!("Could not start microphone recording stream: {}", e);
        }

        Some(mgr)
    }

    /// Dynamically switches the codec PCM sample rate (e.g. 8 kHz <-> 16 kHz <-> 48 kHz)
    /// without reopening audio hardware streams. Flushes stale buffers only when the rate changes.
    pub fn set_codec_sample_rate(&self, sample_rate: u32) {
        let rate = sample_rate.max(8_000);
        let prev = self.codec_sample_rate.swap(rate, Ordering::SeqCst);
        if prev != rate {
            info!("Audio pipeline codec rate switched: {} Hz -> {} Hz", prev, rate);
            if let Ok(mut buf) = self.output_buffer.lock() {
                buf.clear();
            }
            if let Ok(mut buf) = self.input_buffer.lock() {
                buf.clear();
            }
            self.input_primed.store(false, Ordering::SeqCst);
        }
    }

    pub fn codec_sample_rate(&self) -> u32 {
        self.codec_sample_rate.load(Ordering::Relaxed)
    }

    /// Sets microphone mute state
    pub fn set_muted(&self, muted: bool) {
        self.is_muted.store(muted, Ordering::SeqCst);
    }

    pub fn is_muted(&self) -> bool {
        self.is_muted.load(Ordering::SeqCst)
    }

    /// Feeds incoming decoded PCM audio (at the active codec sample rate) into the speaker playback buffer
    pub fn play_pcm_samples(&self, samples: &[i16]) {
        let rate = self.codec_sample_rate.load(Ordering::Relaxed).max(8_000) as usize;
        let max_samples = (rate * MAX_BUFFER_MS) / 1000;
        let trim_target = (rate * TRIM_TARGET_MS) / 1000;
        if let Ok(mut buf) = self.output_buffer.lock() {
            // Cap playback latency: if buffered audio exceeds 200 ms, trim down to 100 ms
            if buf.len() > max_samples {
                let excess = buf.len() - trim_target;
                buf.drain(..excess);
            }
            for &s in samples {
                buf.push_back(s as f32 / 32768.0);
            }
        }
    }

    /// Drains `count` samples (8 kHz) of recorded microphone audio for transmission via RTP.
    /// Returns `None` while the jitter buffer is still filling (caller sends silence).
    pub fn read_mic_samples(&self, count: usize) -> Option<Vec<i16>> {
        if self.is_muted.load(Ordering::SeqCst) {
            return Some(vec![0i16; count]);
        }

        let mut buf = self.input_buffer.lock().ok()?;
        if !self.input_primed.load(Ordering::SeqCst) {
            if buf.len() < count * 2 {
                return None;
            }
            self.input_primed.store(true, Ordering::SeqCst);
        }
        if buf.len() >= count {
            return Some(buf.drain(..count).collect());
        }
        // Buffer underrun: pad the remainder with silence and re-prime the buffer
        let mut samples: Vec<i16> = buf.drain(..).collect();
        samples.resize(count, 0);
        self.input_primed.store(false, Ordering::SeqCst);
        Some(samples)
    }

    /// Starts speaker playback stream targeting the configured output device
    /// (matched CPAL device, PulseAudio/PipeWire `libpulse-simple` sink, or CPAL system default).
    pub fn start_playback(&mut self) -> Result<()> {
        let (pref_out, _) = Self::preferred_devices();
        let host = cpal::default_host();

        let matched_cpal = if pref_out != "default" {
            host.output_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(pref_out.as_str())))
        } else {
            None
        };

        if pref_out != "default" && matched_cpal.is_none() {
            if let Some(pa) = pulse::PulseSimpleStream::open_playback(
                Some(&pref_out),
                "Phone Call",
                48_000,
                true,
            ) {
                info!("Speaker (libpulse-simple): '{}' 48000 Hz mono", pref_out);
                spawn_pulse_playback_thread(
                    pa,
                    self.output_buffer.clone(),
                    self.codec_sample_rate.clone(),
                    self.pulse_stop.clone(),
                );
                return Ok(());
            }
            warn!(
                "Configured output device '{}' unavailable via PulseAudio; falling back to system default",
                pref_out
            );
        }

        let device = match matched_cpal.or_else(|| host.default_output_device()) {
            Some(d) => d,
            None => return Ok(()),
        };

        let supported = device.default_output_config()?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        info!(
            "Speaker: {:?} {} Hz, {} channel(s), {:?}",
            device.name().ok(),
            config.sample_rate.0,
            config.channels,
            format
        );

        let rate = self.codec_sample_rate.clone();
        let stream = match format {
            SampleFormat::F32 => build_output::<f32>(&device, &config, self.output_buffer.clone(), rate)?,
            SampleFormat::I16 => build_output::<i16>(&device, &config, self.output_buffer.clone(), rate)?,
            SampleFormat::U16 => build_output::<u16>(&device, &config, self.output_buffer.clone(), rate)?,
            SampleFormat::I32 => build_output::<i32>(&device, &config, self.output_buffer.clone(), rate)?,
            SampleFormat::F64 => build_output::<f64>(&device, &config, self.output_buffer.clone(), rate)?,
            other => {
                warn!("Unsupported output sample format {:?}", other);
                return Ok(());
            }
        };

        stream.play()?;
        self._output_stream = Some(stream);
        info!("Speaker playback stream started");
        Ok(())
    }

    /// Starts microphone recording stream targeting the configured input device
    /// (matched CPAL device, PulseAudio/PipeWire `libpulse-simple` source, or CPAL system default).
    pub fn start_recording(&mut self) -> Result<()> {
        let (_, pref_in) = Self::preferred_devices();
        let host = cpal::default_host();

        let matched_cpal = if pref_in != "default" {
            host.input_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(pref_in.as_str())))
        } else {
            None
        };

        if pref_in != "default" && matched_cpal.is_none() {
            if let Some(pa) = pulse::PulseSimpleStream::open_record(
                Some(&pref_in),
                "Phone Call",
                48_000,
            ) {
                info!("Microphone (libpulse-simple): '{}' 48000 Hz mono", pref_in);
                spawn_pulse_record_thread(
                    pa,
                    self.input_buffer.clone(),
                    self.is_muted.clone(),
                    self.codec_sample_rate.clone(),
                    self.pulse_stop.clone(),
                );
                return Ok(());
            }
            warn!(
                "Configured input device '{}' unavailable via PulseAudio; falling back to system default",
                pref_in
            );
        }

        let device = match matched_cpal.or_else(|| host.default_input_device()) {
            Some(d) => d,
            None => return Ok(()),
        };

        let supported = device.default_input_config()?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        info!(
            "Microphone: {:?} {} Hz, {} channel(s), {:?}",
            device.name().ok(),
            config.sample_rate.0,
            config.channels,
            format
        );

        let buffer = self.input_buffer.clone();
        let muted = self.is_muted.clone();
        let rate = self.codec_sample_rate.clone();
        let stream = match format {
            SampleFormat::F32 => build_input::<f32>(&device, &config, buffer, muted, rate)?,
            SampleFormat::I16 => build_input::<i16>(&device, &config, buffer, muted, rate)?,
            SampleFormat::U16 => build_input::<u16>(&device, &config, buffer, muted, rate)?,
            SampleFormat::I32 => build_input::<i32>(&device, &config, buffer, muted, rate)?,
            SampleFormat::F64 => build_input::<f64>(&device, &config, buffer, muted, rate)?,
            other => {
                warn!("Unsupported input sample format {:?}", other);
                return Ok(());
            }
        };

        stream.play()?;
        self._input_stream = Some(stream);
        info!("Microphone recording stream started");
        Ok(())
    }
}

/// Default telephony sample rate (G.711)
const DEFAULT_TELEPHONY_RATE: u32 = 8_000;
/// Jitter buffer pre-fill duration before playback starts (60 ms)
const PLAYBACK_PREFILL_MS: usize = 60;
/// Upper bound of buffered audio (200 ms)
const MAX_BUFFER_MS: usize = 200;
/// Buffer level after trimming (100 ms)
const TRIM_TARGET_MS: usize = 100;

fn build_output<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    buffer: Arc<Mutex<VecDeque<f32>>>,
    codec_sample_rate: Arc<AtomicU32>,
) -> Result<Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let dev_rate = config.sample_rate.0.max(1) as f64;

    // Linear interpolation resampler (8/16/48 kHz -> device rate; 1:1 when rates match)
    let mut primed = false;
    let mut pos = 0.0f64;
    let mut cur = 0.0f32;
    let mut next = 0.0f32;

    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let codec_rate = codec_sample_rate.load(Ordering::Relaxed).max(8_000) as f64;
            let step = codec_rate / dev_rate;
            let prefill_samples = ((codec_rate as usize) * PLAYBACK_PREFILL_MS) / 1000;

            let mut buf = match buffer.lock() {
                Ok(g) => g,
                Err(_) => {
                    for s in data.iter_mut() {
                        *s = T::from_sample(0.0f32);
                    }
                    return;
                }
            };
            for frame in data.chunks_mut(channels) {
                let value = if primed {
                    let v = cur + (next - cur) * pos as f32;
                    pos += step;
                    while pos >= 1.0 {
                        pos -= 1.0;
                        cur = next;
                        next = match buf.pop_front() {
                            Some(s) => s,
                            None => {
                                primed = false;
                                0.0
                            }
                        };
                    }
                    v
                } else {
                    if buf.len() >= prefill_samples {
                        primed = true;
                        pos = 0.0;
                        cur = buf.pop_front().unwrap_or(0.0);
                        next = buf.pop_front().unwrap_or(cur);
                    }
                    0.0
                };
                let out = T::from_sample(value.clamp(-1.0, 1.0));
                for s in frame.iter_mut() {
                    *s = out;
                }
            }
        },
        |err| warn!("Playback stream error: {}", err),
        None,
    )?;
    Ok(stream)
}

fn spawn_pulse_playback_thread(
    stream: pulse::PulseSimpleStream,
    buffer: Arc<Mutex<VecDeque<f32>>>,
    codec_sample_rate: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        const DEV_RATE: f64 = 48_000.0;
        const CHUNK_FRAMES: usize = 960; // 20 ms @ 48 kHz
        let mut primed = false;
        let mut pos = 0.0f64;
        let mut cur = 0.0f32;
        let mut next = 0.0f32;
        let mut pcm = vec![0i16; CHUNK_FRAMES];

        while !stop.load(Ordering::SeqCst) {
            let codec_rate = codec_sample_rate.load(Ordering::Relaxed).max(8_000) as f64;
            let step = codec_rate / DEV_RATE;
            let prefill_samples = ((codec_rate as usize) * PLAYBACK_PREFILL_MS) / 1000;

            if let Ok(mut buf) = buffer.lock() {
                for slot in pcm.iter_mut() {
                    let value = if primed {
                        let v = cur + (next - cur) * pos as f32;
                        pos += step;
                        while pos >= 1.0 {
                            pos -= 1.0;
                            cur = next;
                            next = match buf.pop_front() {
                                Some(s) => s,
                                None => {
                                    primed = false;
                                    0.0
                                }
                            };
                        }
                        v
                    } else {
                        if buf.len() >= prefill_samples {
                            primed = true;
                            pos = 0.0;
                            cur = buf.pop_front().unwrap_or(0.0);
                            next = buf.pop_front().unwrap_or(cur);
                        }
                        0.0
                    };
                    *slot = (value.clamp(-1.0, 1.0) * 32767.0) as i16;
                }
            } else {
                pcm.fill(0);
            }

            if !stream.write_i16(&pcm) {
                warn!("PulseAudio playback stream stopped");
                break;
            }
        }
    });
}

fn spawn_pulse_record_thread(
    stream: pulse::PulseSimpleStream,
    buffer: Arc<Mutex<VecDeque<i16>>>,
    is_muted: Arc<AtomicBool>,
    codec_sample_rate: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        const DEV_RATE: f64 = 48_000.0;
        const CHUNK_FRAMES: usize = 960; // 20 ms @ 48 kHz
        let mut raw = vec![0i16; CHUNK_FRAMES];
        let mut phase = 0.0f64;
        let mut acc = 0.0f32;
        let mut n = 0u32;

        while !stop.load(Ordering::SeqCst) {
            if !stream.read_i16(&mut raw) {
                warn!("PulseAudio recording stream stopped");
                break;
            }
            if is_muted.load(Ordering::SeqCst) {
                continue;
            }

            let codec_rate = codec_sample_rate.load(Ordering::Relaxed).max(8_000) as f64;
            let ratio = codec_rate / DEV_RATE;
            let max_buf = ((codec_rate as usize) * MAX_BUFFER_MS) / 1000;
            let trim_target = ((codec_rate as usize) * TRIM_TARGET_MS) / 1000;

            let mut out: Vec<i16> = Vec::with_capacity(CHUNK_FRAMES);
            for &s in &raw {
                let mono = s as f32 / 32768.0;
                acc += mono;
                n += 1;
                phase += ratio;
                if phase >= 1.0 {
                    phase -= 1.0;
                    let avg = acc / n as f32;
                    out.push((avg.clamp(-1.0, 1.0) * 32767.0) as i16);
                    acc = 0.0;
                    n = 0;
                }
            }

            if let Ok(mut buf) = buffer.lock() {
                buf.extend(out);
                if buf.len() > max_buf {
                    let excess = buf.len() - trim_target;
                    buf.drain(..excess);
                }
            }
        }
    });
}

impl AudioDeviceManager {
    /// Plays a gentle, pleasant built-in dual-tone phone chime on the system default output.
    pub fn play_ringtone_burst(
        keep_playing: Option<&Arc<AtomicBool>>,
        volume: f32,
    ) -> bool {
        Self::play_ringtone_burst_on_device("default", keep_playing, volume)
    }

    /// Plays a gentle, pleasant built-in dual-tone phone chime on a specific output device
    /// (via `libpulse-simple` when available, with CPAL fallback). Works inside Flatpak
    /// sandboxes and across all Linux desktops without external sound files or CLI tools.
    pub fn play_ringtone_burst_on_device(
        device_id: &str,
        keep_playing: Option<&Arc<AtomicBool>>,
        volume: f32,
    ) -> bool {
        // Two gentle rising chimes (C5 + E5, then E5 + G5) with soft exponential decay
        let segments: &[(f64, f64, u64, f32)] = &[
            (523.25, 659.25, 220, 1.0),
            (0.0, 0.0, 70, 0.0),
            (659.25, 783.99, 280, 1.0),
            (0.0, 0.0, 120, 0.0),
            (523.25, 659.25, 220, 1.0),
            (0.0, 0.0, 70, 0.0),
            (659.25, 783.99, 320, 1.0),
        ];
        play_synthesized_tone_sequence_on_device(
            device_id,
            segments,
            volume.clamp(0.02, 0.45),
            keep_playing,
        )
    }

    /// Plays a short, quiet call-waiting double beep on the system default output.
    pub fn play_call_waiting_tone(volume: f32) -> bool {
        Self::play_call_waiting_tone_on_device("default", volume)
    }

    /// Plays a short, quiet call-waiting double beep on a specific output device.
    pub fn play_call_waiting_tone_on_device(device_id: &str, volume: f32) -> bool {
        let segments: &[(f64, f64, u64, f32)] = &[
            (425.0, 0.0, 120, 1.0),
            (0.0, 0.0, 90, 0.0),
            (425.0, 0.0, 120, 1.0),
        ];
        play_synthesized_tone_sequence_on_device(
            device_id,
            segments,
            volume.clamp(0.02, 0.25),
            None,
        )
    }
}

fn synthesize_mono_samples(
    segments: &[(f64, f64, u64, f32)],
    sample_rate: f64,
    master_volume: f32,
) -> Vec<f32> {
    let mut mono_samples: Vec<f32> = Vec::new();
    let fade_samples = (sample_rate * 0.015) as usize;
    for &(f1, f2, ms, gain) in segments {
        let count = ((sample_rate * (ms as f64 / 1000.0)) as usize).max(1);
        for i in 0..count {
            let s = if gain <= 0.0 || f1 <= 0.0 {
                0.0
            } else {
                let t = i as f64 / sample_rate;
                let wave = if f2 > 0.0 {
                    0.5 * (2.0 * std::f64::consts::PI * f1 * t).sin()
                        + 0.5 * (2.0 * std::f64::consts::PI * f2 * t).sin()
                } else {
                    (2.0 * std::f64::consts::PI * f1 * t).sin()
                };
                let env_in = if i < fade_samples {
                    i as f32 / fade_samples.max(1) as f32
                } else {
                    1.0
                };
                let env_out = if i + fade_samples > count {
                    (count - i) as f32 / fade_samples.max(1) as f32
                } else {
                    1.0
                };
                let decay = (-2.2 * t).exp() as f32;
                (wave as f32) * gain * master_volume * env_in * env_out * decay
            };
            mono_samples.push(s);
        }
    }
    mono_samples
}

fn play_synthesized_tone_sequence_on_device(
    device_id: &str,
    segments: &[(f64, f64, u64, f32)],
    master_volume: f32,
    keep_playing: Option<&Arc<AtomicBool>>,
) -> bool {
    let dev_trimmed = device_id.trim();
    let dev_opt = (!dev_trimmed.is_empty() && dev_trimmed != "default").then_some(dev_trimmed);

    // 1. Prefer direct PulseAudio / PipeWire-Pulse playback so selected output devices
    //    always work reliably inside Flatpak sandboxes and across all Linux desktops.
    if let Some(pa) = pulse::PulseSimpleStream::open_playback(dev_opt, "Ringtone", 48_000, true) {
        let mono_f32 = synthesize_mono_samples(segments, 48_000.0, master_volume);
        let mono_i16: Vec<i16> = mono_f32
            .into_iter()
            .map(|s| (s.clamp(-1.0, 1.0) * 32767.0) as i16)
            .collect();
        for chunk in mono_i16.chunks(960) {
            if let Some(flag) = keep_playing {
                if !flag.load(Ordering::SeqCst) {
                    return true;
                }
            }
            if !pa.write_i16(chunk) {
                return false;
            }
        }
        if keep_playing.map_or(true, |f| f.load(Ordering::SeqCst)) {
            pa.drain();
        }
        return true;
    }

    // 2. CPAL fallback (honoring exact CPAL device name when present, else system default)
    let host = cpal::default_host();
    let device = dev_opt
        .and_then(|id| {
            host.output_devices()
                .ok()
                .and_then(|mut it| it.find(|d| d.name().ok().as_deref() == Some(id)))
        })
        .or_else(|| host.default_output_device());
    let Some(device) = device else {
        return false;
    };
    let Ok(supported) = device.default_output_config() else {
        return false;
    };
    let format = supported.sample_format();
    let config: cpal::StreamConfig = supported.into();
    let sample_rate = config.sample_rate.0.max(8000) as f64;

    let mono_samples = synthesize_mono_samples(segments, sample_rate, master_volume);

    let total_frames = mono_samples.len();
    let total_ms = ((total_frames as f64 / sample_rate) * 1000.0).ceil() as u64;
    let cursor = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let samples_arc = Arc::new(mono_samples);

    let stream = match format {
        SampleFormat::F32 => build_tone_stream::<f32>(&device, &config, samples_arc, cursor.clone()),
        SampleFormat::I16 => build_tone_stream::<i16>(&device, &config, samples_arc, cursor.clone()),
        SampleFormat::U16 => build_tone_stream::<u16>(&device, &config, samples_arc, cursor.clone()),
        _ => return false,
    };

    let Ok(stream) = stream else {
        return false;
    };
    if stream.play().is_err() {
        return false;
    }

    let mut elapsed = 0u64;
    while elapsed < total_ms + 80 {
        if let Some(flag) = keep_playing {
            if !flag.load(Ordering::SeqCst) {
                break;
            }
        }
        if cursor.load(Ordering::Relaxed) >= total_frames {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
        elapsed += 25;
    }
    drop(stream);
    true
}

fn build_tone_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    samples: Arc<Vec<f32>>,
    cursor: Arc<std::sync::atomic::AtomicUsize>,
) -> Result<Stream>
where
    T: cpal::SizedSample + cpal::FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let stream = device.build_output_stream(
        config,
        move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
            let mut pos = cursor.load(Ordering::Relaxed);
            for frame in data.chunks_mut(channels) {
                let val = if pos < samples.len() {
                    let s = samples[pos];
                    pos += 1;
                    T::from_sample(s)
                } else {
                    T::from_sample(0.0f32)
                };
                for ch in frame.iter_mut() {
                    *ch = val;
                }
            }
            cursor.store(pos, Ordering::Relaxed);
        },
        |err| warn!("Ringtone stream error: {}", err),
        None,
    )?;
    Ok(stream)
}

fn build_input<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    buffer: Arc<Mutex<VecDeque<i16>>>,
    is_muted: Arc<AtomicBool>,
    codec_sample_rate: Arc<AtomicU32>,
) -> Result<Stream>
where
    T: cpal::SizedSample,
    f32: cpal::FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    let dev_rate = config.sample_rate.0.max(1) as f64;

    // Resampler device rate -> codec rate (8/16/48 kHz):
    // - Downsampling / 1:1 (ratio <= 1.0): box-car average decimation (1:1 at 48->48 kHz)
    // - Upsampling (ratio > 1.0, e.g. 44.1 kHz -> 48 kHz): linear interpolation
    let mut phase = 0.0f64;
    let mut acc = 0.0f32;
    let mut n = 0u32;
    let mut prev_mono = 0.0f32;

    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            if is_muted.load(Ordering::SeqCst) {
                return;
            }
            let codec_rate = codec_sample_rate.load(Ordering::Relaxed).max(8_000) as f64;
            let ratio = codec_rate / dev_rate;
            let max_buf = ((codec_rate as usize) * MAX_BUFFER_MS) / 1000;
            let trim_target = ((codec_rate as usize) * TRIM_TARGET_MS) / 1000;

            let est_out = ((data.len() / channels) as f64 * ratio).ceil() as usize + 4;
            let mut out: Vec<i16> = Vec::with_capacity(est_out);

            if ratio <= 1.0 {
                for frame in data.chunks(channels) {
                    let mono: f32 =
                        frame.iter().map(|&s| <f32 as cpal::Sample>::from_sample(s)).sum::<f32>() / frame.len() as f32;
                    acc += mono;
                    n += 1;
                    phase += ratio;
                    if phase >= 1.0 {
                        phase -= 1.0;
                        let avg = acc / n as f32;
                        out.push((avg.clamp(-1.0, 1.0) * 32767.0) as i16);
                        acc = 0.0;
                        n = 0;
                    }
                    prev_mono = mono;
                }
            } else {
                // Upsampling (e.g. 44.1 kHz hardware -> 48 kHz Opus)
                let inv_ratio = 1.0 / ratio;
                for frame in data.chunks(channels) {
                    let mono: f32 =
                        frame.iter().map(|&s| <f32 as cpal::Sample>::from_sample(s)).sum::<f32>() / frame.len() as f32;
                    while phase < 1.0 {
                        let sample = prev_mono + (mono - prev_mono) * phase as f32;
                        out.push((sample.clamp(-1.0, 1.0) * 32767.0) as i16);
                        phase += inv_ratio;
                    }
                    phase -= 1.0;
                    prev_mono = mono;
                }
            }

            if let Ok(mut buf) = buffer.lock() {
                buf.extend(out);
                if buf.len() > max_buf {
                    let excess = buf.len() - trim_target;
                    buf.drain(..excess);
                }
            }
        },
        |err| warn!("Recording stream error: {}", err),
        None,
    )?;
    Ok(stream)
}
