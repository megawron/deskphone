//! Runtime-loaded `libopus` (48 kHz Fullband VoIP) codec wrapper.
//!
//! Uses POSIX `dlopen` (`libopus.so.0`, guaranteed present in `org.gnome.Platform` and standard
//! Linux desktops) so Deskphone requires no C compiler, CMake, or `opus-devel` headers at build
//! time and degrades gracefully to pure-Rust G.722 / G.711 if `libopus.so.0` is absent.
//!
//! Reference: RFC 7587 (RTP Payload Format for the Opus Speech and Audio Codec).
//! - Audio sample rate: **48,000 Hz** mono VoIP (`960` PCM `i16` samples = 20 ms).
//! - RTP timestamp clock: **48,000 Hz** (`+960` per 20 ms frame).

use std::ffi::{c_int, c_void, CStr};
use std::ptr;
use std::sync::OnceLock;
use anyhow::{anyhow, Result};
use tracing::{debug, info};

/// Opus sample rate for RTP (RFC 7587 mandates 48 kHz RTP clock)
pub const OPUS_SAMPLE_RATE: u32 = 48_000;
/// 20 ms Opus frame size at 48 kHz (960 mono samples)
pub const OPUS_FRAME_SAMPLES: usize = 960;
/// Default dynamic payload type advertised in Deskphone SDP offers
pub const DEFAULT_OPUS_PT: u8 = 111;

const OPUS_OK: c_int = 0;
const OPUS_APPLICATION_VOIP: c_int = 2048;
const OPUS_SET_BITRATE_REQUEST: c_int = 4002;
const OPUS_SET_INBAND_FEC_REQUEST: c_int = 4012;
const OPUS_SET_PACKET_LOSS_PERC_REQUEST: c_int = 4014;
const OPUS_SET_SIGNAL_REQUEST: c_int = 4024;
const OPUS_SIGNAL_VOICE: c_int = 3001;

type OpusEncoderRaw = c_void;
type OpusDecoderRaw = c_void;

type FnEncoderCreate = unsafe extern "C" fn(fs: i32, channels: c_int, application: c_int, error: *mut c_int) -> *mut OpusEncoderRaw;
type FnEncoderDestroy = unsafe extern "C" fn(st: *mut OpusEncoderRaw);
type FnEncode = unsafe extern "C" fn(st: *mut OpusEncoderRaw, pcm: *const i16, frame_size: c_int, data: *mut u8, max_data_bytes: i32) -> i32;
type FnEncoderCtlInt = unsafe extern "C" fn(st: *mut OpusEncoderRaw, request: c_int, ...) -> c_int;
type FnDecoderCreate = unsafe extern "C" fn(fs: i32, channels: c_int, error: *mut c_int) -> *mut OpusDecoderRaw;
type FnDecoderDestroy = unsafe extern "C" fn(st: *mut OpusDecoderRaw);
type FnDecode = unsafe extern "C" fn(st: *mut OpusDecoderRaw, data: *const u8, len: i32, pcm: *mut i16, frame_size: c_int, decode_fec: c_int) -> c_int;

struct OpusApi {
    _handle: usize,
    encoder_create: FnEncoderCreate,
    encoder_destroy: FnEncoderDestroy,
    encode: FnEncode,
    encoder_ctl: FnEncoderCtlInt,
    decoder_create: FnDecoderCreate,
    decoder_destroy: FnDecoderDestroy,
    decode: FnDecode,
}

#[cfg(unix)]
mod dl {
    use std::ffi::{c_char, c_int, c_void};

    pub const RTLD_LAZY: c_int = 1;
    #[cfg(target_os = "linux")]
    pub const RTLD_LOCAL: c_int = 0;
    #[cfg(not(target_os = "linux"))]
    pub const RTLD_LOCAL: c_int = 4;

    extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }
}

static OPUS_API: OnceLock<Option<OpusApi>> = OnceLock::new();

fn load_opus_api() -> Option<&'static OpusApi> {
    OPUS_API
        .get_or_init(|| {
            #[cfg(unix)]
            {
                let candidates: &[&CStr] = &[
                    c"libopus.so.0",
                    c"libopus.so",
                    c"libopus.0.dylib",
                    c"libopus.dylib",
                ];
                let mut handle: *mut c_void = ptr::null_mut();
                let mut loaded_name = "";
                for name in candidates {
                    // SAFETY: `name` is a valid NUL-terminated static C string.
                    let h = unsafe { dl::dlopen(name.as_ptr(), dl::RTLD_LAZY | dl::RTLD_LOCAL) };
                    if !h.is_null() {
                        handle = h;
                        loaded_name = name.to_str().unwrap_or("libopus");
                        break;
                    }
                }
                if handle.is_null() {
                    debug!("libopus not found at runtime; Opus codec disabled (using G.722 / G.711)");
                    return None;
                }

                unsafe fn sym<T>(handle: *mut c_void, name: &CStr) -> Option<T> {
                    let p = dl::dlsym(handle, name.as_ptr());
                    if p.is_null() {
                        None
                    } else {
                        Some(std::mem::transmute_copy(&p))
                    }
                }

                // SAFETY: All symbol signatures match the stable Xiph libopus 1.x C ABI.
                unsafe {
                    let api = OpusApi {
                        _handle: handle as usize,
                        encoder_create: sym(handle, c"opus_encoder_create")?,
                        encoder_destroy: sym(handle, c"opus_encoder_destroy")?,
                        encode: sym(handle, c"opus_encode")?,
                        encoder_ctl: sym(handle, c"opus_encoder_ctl")?,
                        decoder_create: sym(handle, c"opus_decoder_create")?,
                        decoder_destroy: sym(handle, c"opus_decoder_destroy")?,
                        decode: sym(handle, c"opus_decode")?,
                    };
                    info!("Loaded {} for 48 kHz Fullband HD Opus VoIP", loaded_name);
                    Some(api)
                }
            }
            #[cfg(not(unix))]
            {
                None
            }
        })
        .as_ref()
}

/// Returns `true` if `libopus` was loaded successfully at runtime and Opus can be negotiated in SDP.
pub fn is_opus_available() -> bool {
    load_opus_api().is_some()
}

/// Stateful 48 kHz mono VoIP Opus encoder backed by `libopus`.
pub struct OpusEncoder {
    api: &'static OpusApi,
    raw: *mut OpusEncoderRaw,
}

// SAFETY: `OpusEncoder` owns its `libopus` state exclusively and is never aliased across threads.
unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    pub fn new() -> Result<Self> {
        let api = load_opus_api().ok_or_else(|| anyhow!("libopus not available"))?;
        let mut err: c_int = 0;
        // SAFETY: `api.encoder_create` is a validated `opus_encoder_create` pointer.
        let raw = unsafe {
            (api.encoder_create)(OPUS_SAMPLE_RATE as i32, 1, OPUS_APPLICATION_VOIP, &mut err)
        };
        if raw.is_null() || err != OPUS_OK {
            return Err(anyhow!("opus_encoder_create failed with code {}", err));
        }

        // Configure crisp VoIP speech encoding with in-band FEC against packet loss
        // SAFETY: Validated `OpusEncoder*` and documented variadic `opus_encoder_ctl` int args.
        unsafe {
            let _ = (api.encoder_ctl)(raw, OPUS_SET_BITRATE_REQUEST, 32_000 as i32);
            let _ = (api.encoder_ctl)(raw, OPUS_SET_SIGNAL_REQUEST, OPUS_SIGNAL_VOICE);
            let _ = (api.encoder_ctl)(raw, OPUS_SET_INBAND_FEC_REQUEST, 1 as c_int);
            let _ = (api.encoder_ctl)(raw, OPUS_SET_PACKET_LOSS_PERC_REQUEST, 5 as c_int);
        }

        Ok(Self { api, raw })
    }

    /// Encodes one 20 ms mono 48 kHz PCM frame (`960` samples) into an Opus RTP payload.
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        if pcm.len() != OPUS_FRAME_SAMPLES {
            return Err(anyhow!(
                "Opus encode expects {} samples (20 ms @ 48 kHz), got {}",
                OPUS_FRAME_SAMPLES,
                pcm.len()
            ));
        }
        let mut out = vec![0u8; 1275];
        // SAFETY: `pcm` has `OPUS_FRAME_SAMPLES` valid `i16` values and `out` has 1275 bytes.
        let written = unsafe {
            (self.api.encode)(
                self.raw,
                pcm.as_ptr(),
                OPUS_FRAME_SAMPLES as c_int,
                out.as_mut_ptr(),
                out.len() as i32,
            )
        };
        if written < 0 {
            return Err(anyhow!("opus_encode failed with code {}", written));
        }
        out.truncate(written as usize);
        Ok(out)
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was allocated by `opus_encoder_create` and is destroyed once.
            unsafe { (self.api.encoder_destroy)(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// Stateful 48 kHz mono Opus decoder backed by `libopus`.
pub struct OpusDecoder {
    api: &'static OpusApi,
    raw: *mut OpusDecoderRaw,
}

// SAFETY: `OpusDecoder` owns its `libopus` state exclusively and is never aliased across threads.
unsafe impl Send for OpusDecoder {}

impl OpusDecoder {
    pub fn new() -> Result<Self> {
        let api = load_opus_api().ok_or_else(|| anyhow!("libopus not available"))?;
        let mut err: c_int = 0;
        // SAFETY: `api.decoder_create` is a validated `opus_decoder_create` pointer.
        let raw = unsafe { (api.decoder_create)(OPUS_SAMPLE_RATE as i32, 1, &mut err) };
        if raw.is_null() || err != OPUS_OK {
            return Err(anyhow!("opus_decoder_create failed with code {}", err));
        }
        Ok(Self { api, raw })
    }

    /// Decodes an Opus RTP payload into mono 48 kHz linear PCM `i16` samples (up to 60 ms).
    pub fn decode(&mut self, payload: &[u8]) -> Result<Vec<i16>> {
        // Support up to 60 ms Opus frames (2880 samples @ 48 kHz)
        let mut pcm = vec![0i16; OPUS_FRAME_SAMPLES * 3];
        let (ptr_data, len_data) = if payload.is_empty() {
            (ptr::null(), 0)
        } else {
            (payload.as_ptr(), payload.len() as i32)
        };
        // SAFETY: `pcm` holds `2880` valid `i16` slots; `ptr_data` is valid for `len_data` bytes.
        let decoded = unsafe {
            (self.api.decode)(
                self.raw,
                ptr_data,
                len_data,
                pcm.as_mut_ptr(),
                pcm.len() as c_int,
                0,
            )
        };
        if decoded < 0 {
            return Err(anyhow!("opus_decode failed with code {}", decoded));
        }
        pcm.truncate(decoded as usize);
        Ok(pcm)
    }
}

impl Drop for OpusDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: `self.raw` was allocated by `opus_decoder_create` and is destroyed once.
            unsafe { (self.api.decoder_destroy)(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_dynamic_roundtrip_if_available() {
        if !is_opus_available() {
            return;
        }
        let mut enc = OpusEncoder::new().expect("OpusEncoder init");
        let mut dec = OpusDecoder::new().expect("OpusDecoder init");

        // Feed 10 frames (200 ms) of a 440 Hz tone at 48 kHz
        let mut total_decoded = 0usize;
        let mut max_amp = 0i32;
        for f in 0..10 {
            let pcm: Vec<i16> = (0..OPUS_FRAME_SAMPLES)
                .map(|i| {
                    let t = (f * OPUS_FRAME_SAMPLES + i) as f64 / OPUS_SAMPLE_RATE as f64;
                    ((2.0 * std::f64::consts::PI * 440.0 * t).sin() * 14000.0) as i16
                })
                .collect();
            let packet = enc.encode(&pcm).expect("opus encode");
            assert!(!packet.is_empty());
            let out = dec.decode(&packet).expect("opus decode");
            assert_eq!(out.len(), OPUS_FRAME_SAMPLES);
            total_decoded += out.len();
            if f >= 2 {
                for &s in &out {
                    max_amp = max_amp.max((s as i32).abs());
                }
            }
        }
        assert_eq!(total_decoded, OPUS_FRAME_SAMPLES * 10);
        assert!(max_amp > 5000, "Decoded Opus signal amplitude too low: {max_amp}");
    }
}
