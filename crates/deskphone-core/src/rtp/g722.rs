//! Pure-Rust ITU-T G.722 (64 kbit/s, 16 kHz wideband HD-Voice) SB-ADPCM codec.
//!
//! Reference: ITU-T Recommendation G.722 (Mode 1, 64 kbit/s) and RFC 3551 §4.5.2.
//! - Audio sample rate: **16,000 Hz** (320 linear PCM `i16` samples = 20 ms -> 160 G.722 bytes).
//! - RTP payload type: **9** (`G722/8000` in SDP; RTP timestamp clock is 8,000 Hz = +160 per 20 ms).
//! - Input/output PCM uses standard signed 16-bit linear audio (`-32768..=32767`) with unity gain
//!   matching ITU-T G.722 / SpanDSP / FFmpeg `libavcodec` wire streams.

/// ITU-T G.722 Table 11: 24-tap QMF analysis/synthesis filter coefficients.
/// Stored as 12 symmetric pairs (`h[0..12]`, where `h[23 - i] == h[i]`).
const QMF_COEFFS: [i32; 12] = [
    3, -11, 12, 32, -210, 951, 3876, -805, 362, -156, 53, -11,
];

/// ITU-T G.722 Table 1: Lower sub-band 6-bit quantizer decision levels (Q6, 30 positive levels).
const Q6: [i32; 32] = [
    0, 35, 72, 110, 150, 190, 233, 276, 323, 370, 422, 473, 530, 587, 650, 714, 786, 858, 940,
    1023, 1121, 1219, 1339, 1458, 1612, 1765, 1980, 2195, 2557, 2919, 0, 0,
];

/// ITU-T G.722 Table 2: Lower sub-band 6-bit negative output codes (`mis` / `iln`).
const ILN: [i32; 32] = [
    0, 63, 62, 31, 30, 29, 28, 27, 26, 25, 24, 23, 22, 21, 20, 19, 18, 17, 16, 15, 14, 13, 12, 11,
    10, 9, 8, 7, 6, 5, 4, 0,
];

/// ITU-T G.722 Table 2: Lower sub-band 6-bit positive output codes (`ilp`).
const ILP: [i32; 32] = [
    0, 61, 60, 59, 58, 57, 56, 55, 54, 53, 52, 51, 50, 49, 48, 47, 46, 45, 44, 43, 42, 41, 40, 39,
    38, 37, 36, 35, 34, 33, 32, 0,
];

/// ITU-T G.722 Table 3: 6-bit lower code -> 4-bit core quantizer index (`rl42`).
const RL42: [usize; 16] = [0, 7, 6, 5, 4, 3, 2, 1, 7, 6, 5, 4, 3, 2, 1, 0];

/// ITU-T G.722 Table 4: 4-bit inverse quantizer magnitudes (`qq4_code4_table`).
const QQ4_CODE4_TABLE: [i32; 16] = [
    0, -20456, -12896, -8968, -6288, -4240, -2584, -1200, 20456, 12896, 8968, 6288, 4240, 2584,
    1200, 0,
];

/// ITU-T G.722 Table 6: 6-bit inverse quantizer magnitudes (`qq6_code6_table`, Mode 1 64 kbit/s).
const QQ6_CODE6_TABLE: [i32; 64] = [
    -136, -136, -136, -136, -24808, -21904, -19008, -16704, -14984, -13512, -12280, -11192, -10232,
    -9360, -8576, -7856, -7192, -6576, -6000, -5456, -4944, -4464, -4008, -3576, -3168, -2776,
    -2400, -2032, -1688, -1360, -1040, -728, 24808, 21904, 19008, 16704, 14984, 13512, 12280,
    11192, 10232, 9360, 8576, 7856, 7192, 6576, 6000, 5456, 4944, 4464, 4008, 3576, 3168, 2776,
    2400, 2032, 1688, 1360, 1040, 728, 432, 136, -432, -136,
];

/// ITU-T G.722 Table 7: Lower sub-band log scale factor multiplier (`wl`).
const WL: [i32; 8] = [-60, -30, 58, 172, 334, 538, 1198, 3042];

/// ITU-T G.722 Table 8: Inverse log-to-linear table (`ilb`).
const ILB: [i32; 32] = [
    2048, 2093, 2139, 2186, 2233, 2282, 2332, 2383, 2435, 2489, 2543, 2599, 2656, 2714, 2774, 2834,
    2896, 2960, 3025, 3091, 3158, 3228, 3298, 3371, 3444, 3520, 3597, 3676, 3756, 3838, 3922, 4008,
];

/// ITU-T G.722 Table 9: Upper sub-band 2-bit quantizer codes (`ihm` / `ihp` / `ihn`).
const IHN: [i32; 3] = [0, 1, 0];
const IHP: [i32; 3] = [0, 3, 2];

/// ITU-T G.722 Table 10: Upper sub-band 2-bit inverse quantizer magnitudes (`qq2_code2_table`).
const QQ2_CODE2_TABLE: [i32; 4] = [-7408, -1616, 7408, 1616];

/// ITU-T G.722 Table 10: Upper sub-band log scale factor multiplier (`wh`).
const WH: [i32; 4] = [0, -214, 798, 0];

/// ITU-T G.722 Table 10: Upper sub-band 2-bit code -> `wh` index (`rh2`).
const RH2: [usize; 4] = [2, 1, 2, 1];

#[inline]
fn saturate(val: i32) -> i32 {
    val.clamp(-32768, 32767)
}

#[derive(Clone, Debug)]
struct BandState {
    s: i32,
    sp: i32,
    sz: i32,
    r: [i32; 3],
    a: [i32; 3],
    ap: [i32; 3],
    p: [i32; 3],
    d: [i32; 7],
    b: [i32; 7],
    bp: [i32; 7],
    sg: [i32; 7],
    nb: i32,
    det: i32,
}

impl BandState {
    fn new_low() -> Self {
        Self {
            s: 0,
            sp: 0,
            sz: 0,
            r: [0; 3],
            a: [0; 3],
            ap: [0; 3],
            p: [0; 3],
            d: [0; 7],
            b: [0; 7],
            bp: [0; 7],
            sg: [0; 7],
            nb: 0,
            det: 32,
        }
    }

    fn new_high() -> Self {
        Self {
            s: 0,
            sp: 0,
            sz: 0,
            r: [0; 3],
            a: [0; 3],
            ap: [0; 3],
            p: [0; 3],
            d: [0; 7],
            b: [0; 7],
            bp: [0; 7],
            sg: [0; 7],
            nb: 0,
            det: 8,
        }
    }

    /// ITU-T G.722 Block 4: Adaptive predictor update (shared by lower & upper sub-bands).
    fn block4(&mut self, d: i32) {
        self.d[0] = d;
        self.r[0] = saturate(self.s + d);
        self.p[0] = saturate(self.sz + d);

        for i in 0..7 {
            self.sg[i] = self.d[i] >> 15;
        }

        // Update 6th-order zero predictor coefficients b[1..=6]
        for i in 1..=6 {
            let wd1 = if d == 0 {
                0
            } else if self.sg[i] == self.sg[0] {
                128
            } else {
                -128
            };
            let wd2 = (self.b[i] * 255) >> 8;
            self.bp[i] = wd1 + wd2;
        }

        // Update 2nd-order pole predictor coefficients a[1..=2]
        let sg0 = self.p[0] >> 15;
        let sg1 = self.p[1] >> 15;
        let sg2 = self.p[2] >> 15;

        let wd1 = if sg0 == sg1 { 192 } else { -192 };
        let wd2 = (self.a[1] * 255) >> 8;
        self.ap[1] = wd1 + wd2;

        let wd1 = if sg0 == sg2 { 128 } else { -128 };
        let wd2 = if sg0 == sg1 {
            -(self.a[1] * 4)
        } else {
            self.a[1] * 4
        };
        let wd2 = wd2.clamp(-32768, 32767) >> 7;
        let wd3 = (self.a[2] * 127) >> 7;
        let mut ap2 = wd1 + wd2 + wd3;
        ap2 = ap2.clamp(-12288, 12288);
        self.ap[2] = ap2;

        // Stability constraint on a[1] (ITU-T G.722 LIMD: |a[1]| <= 15360 - a[2])
        let lim = 15360 - self.ap[2];
        self.ap[1] = self.ap[1].clamp(-lim, lim);

        // Shift delay lines and commit coefficients
        for i in (1..=6).rev() {
            self.d[i] = self.d[i - 1];
            self.b[i] = self.bp[i];
        }
        for i in (1..=2).rev() {
            self.r[i] = self.r[i - 1];
            self.p[i] = self.p[i - 1];
            self.a[i] = self.ap[i];
        }

        // Compute new predicted value s = sp + sz
        let mut sz = 0i32;
        for i in 1..=6 {
            sz += (self.b[i] * self.d[i]) >> 14;
        }
        self.sz = saturate(sz);

        let sp = ((self.a[1] * self.r[1]) >> 14) + ((self.a[2] * self.r[2]) >> 14);
        self.sp = saturate(sp);
        self.s = saturate(self.sp + self.sz);
    }
}

/// Stateful ITU-T G.722 wideband (16 kHz) encoder (64 kbit/s Mode 1).
#[derive(Clone, Debug)]
pub struct G722Encoder {
    x: [i32; 24],
    low: BandState,
    high: BandState,
}

impl Default for G722Encoder {
    fn default() -> Self {
        Self::new()
    }
}

impl G722Encoder {
    pub fn new() -> Self {
        Self {
            x: [0; 24],
            low: BandState::new_low(),
            high: BandState::new_high(),
        }
    }

    /// Encodes `samples` (16 kHz linear PCM `i16`, even count — e.g. 320 samples = 20 ms)
    /// into `samples.len() / 2` G.722 bytes (e.g. 160 bytes = 20 ms).
    pub fn encode(&mut self, samples: &[i16]) -> Vec<u8> {
        let pairs = samples.len() / 2;
        let mut out = Vec::with_capacity(pairs);
        for chunk in samples.chunks_exact(2) {
            out.push(self.encode_pair(chunk[0], chunk[1]));
        }
        out
    }

    fn encode_pair(&mut self, s0: i16, s1: i16) -> u8 {
        // Scale 16-bit PCM to 14-bit ITU-T G.722 input range
        let x0 = (s0 as i32) >> 1;
        let x1 = (s1 as i32) >> 1;

        // Shift QMF delay line by 2 samples
        for i in (2..24).rev() {
            self.x[i] = self.x[i - 2];
        }
        self.x[1] = x0;
        self.x[0] = x1;

        // 24-tap QMF analysis filter bank -> even (sumeven) & odd (sumodd)
        let mut sumodd = 0i32;
        let mut sumeven = 0i32;
        for i in 0..12 {
            sumodd += self.x[2 * i] * QMF_COEFFS[i];
            sumeven += self.x[2 * i + 1] * QMF_COEFFS[11 - i];
        }

        let xlow = ((sumeven + sumodd) >> 13).clamp(-16384, 16383);
        let xhigh = ((sumodd - sumeven) >> 13).clamp(-16384, 16383);

        // --- Lower sub-band (6-bit ADPCM) ---
        let el = saturate(xlow - self.low.s);
        let wd = if el >= 0 { el } else { -(el + 1) };

        let mut il = 1usize;
        while il < 30 {
            let wd1 = (Q6[il] * self.low.det) >> 12;
            if wd < wd1 {
                break;
            }
            il += 1;
        }
        let il_code = if el >= 0 { ILP[il] } else { ILN[il] };

        // 4-bit core feedback for predictor & scale factor adaptation
        let il4 = (il_code >> 2) as usize;
        let dlow = (self.low.det * QQ4_CODE4_TABLE[il4]) >> 15;
        let rl = RL42[il4];
        let mut nbl = ((self.low.nb * 127) >> 7) + WL[rl];
        nbl = nbl.clamp(0, 18432);
        self.low.nb = nbl;
        let wd1 = (nbl >> 6) & 31;
        let wd2 = nbl >> 11;
        let wd3 = if wd2 < 8 {
            ILB[wd1 as usize] >> (8 - wd2)
        } else {
            ILB[wd1 as usize] << (wd2 - 8)
        };
        self.low.det = wd3 << 2;
        self.low.block4(dlow);

        // --- Upper sub-band (2-bit ADPCM) ---
        let eh = saturate(xhigh - self.high.s);
        let wd = if eh >= 0 { eh } else { -(eh + 1) };
        let wd1 = (564 * self.high.det) >> 12;
        let mih = if wd >= wd1 { 2usize } else { 1usize };
        let ih_code = if eh >= 0 { IHP[mih] } else { IHN[mih] };

        let dhigh = (self.high.det * QQ2_CODE2_TABLE[ih_code as usize]) >> 15;
        let rh = RH2[ih_code as usize];
        let mut nbh = ((self.high.nb * 127) >> 7) + WH[rh];
        nbh = nbh.clamp(0, 22528);
        self.high.nb = nbh;
        let wd1 = (nbh >> 6) & 31;
        let wd2 = nbh >> 11;
        let wd3 = if wd2 < 10 {
            ILB[wd1 as usize] >> (10 - wd2)
        } else {
            ILB[wd1 as usize] << (wd2 - 10)
        };
        self.high.det = wd3 << 2;
        self.high.block4(dhigh);

        // Pack 2-bit upper code (bits 7..6) + 6-bit lower code (bits 5..0)
        (((ih_code & 0x03) << 6) | (il_code & 0x3F)) as u8
    }
}

/// Stateful ITU-T G.722 wideband (16 kHz) decoder (64 kbit/s Mode 1).
#[derive(Clone, Debug)]
pub struct G722Decoder {
    x: [i32; 24],
    low: BandState,
    high: BandState,
}

impl Default for G722Decoder {
    fn default() -> Self {
        Self::new()
    }
}

impl G722Decoder {
    pub fn new() -> Self {
        Self {
            x: [0; 24],
            low: BandState::new_low(),
            high: BandState::new_high(),
        }
    }

    /// Decodes G.722 bytes (e.g. 160 bytes = 20 ms) into `payload.len() * 2`
    /// 16 kHz linear PCM `i16` samples (e.g. 320 samples = 20 ms).
    pub fn decode(&mut self, payload: &[u8]) -> Vec<i16> {
        let mut out = Vec::with_capacity(payload.len() * 2);
        for &code in payload {
            let (s0, s1) = self.decode_byte(code);
            out.push(s0);
            out.push(s1);
        }
        out
    }

    fn decode_byte(&mut self, code: u8) -> (i16, i16) {
        let il_code = (code & 0x3F) as usize;
        let ih_code = ((code >> 6) & 0x03) as usize;

        // --- Lower sub-band (6-bit Mode 1 reconstruction + 4-bit core adaptation) ---
        let dlow_out = (self.low.det * QQ6_CODE6_TABLE[il_code]) >> 15;
        let rlow = saturate(self.low.s + dlow_out);

        let il4 = il_code >> 2;
        let dlow_core = (self.low.det * QQ4_CODE4_TABLE[il4]) >> 15;
        let rl = RL42[il4];
        let mut nbl = ((self.low.nb * 127) >> 7) + WL[rl];
        nbl = nbl.clamp(0, 18432);
        self.low.nb = nbl;
        let wd1 = (nbl >> 6) & 31;
        let wd2 = nbl >> 11;
        let wd3 = if wd2 < 8 {
            ILB[wd1 as usize] >> (8 - wd2)
        } else {
            ILB[wd1 as usize] << (wd2 - 8)
        };
        self.low.det = wd3 << 2;
        self.low.block4(dlow_core);

        // --- Upper sub-band (2-bit reconstruction + adaptation) ---
        let dhigh = (self.high.det * QQ2_CODE2_TABLE[ih_code]) >> 15;
        let rhigh = saturate(self.high.s + dhigh);

        let rh = RH2[ih_code];
        let mut nbh = ((self.high.nb * 127) >> 7) + WH[rh];
        nbh = nbh.clamp(0, 22528);
        self.high.nb = nbh;
        let wd1 = (nbh >> 6) & 31;
        let wd2 = nbh >> 11;
        let wd3 = if wd2 < 10 {
            ILB[wd1 as usize] >> (10 - wd2)
        } else {
            ILB[wd1 as usize] << (wd2 - 10)
        };
        self.high.det = wd3 << 2;
        self.high.block4(dhigh);

        // --- 24-tap QMF synthesis filter bank -> 2 output samples at 16 kHz ---
        let xd = rlow - rhigh;
        let xs = rlow + rhigh;
        for i in (2..24).rev() {
            self.x[i] = self.x[i - 2];
        }
        self.x[1] = xs;
        self.x[0] = xd;

        let mut xout1 = 0i32;
        let mut xout2 = 0i32;
        for i in 0..12 {
            xout1 += self.x[2 * i] * QMF_COEFFS[i];
            xout2 += self.x[2 * i + 1] * QMF_COEFFS[11 - i];
        }

        // Convert QMF output back to standard 16-bit signed linear PCM (unity gain with ITU-T G.722)
        let out0 = saturate(xout1 >> 11) as i16;
        let out1 = saturate(xout2 >> 11) as i16;
        (out0, out1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn measure_snr_db(freq_hz: f64) -> f64 {
        let mut enc = G722Encoder::new();
        let mut dec = G722Decoder::new();

        // Generate 200 ms (3200 samples @ 16 kHz) of a clean sine wave
        let total = 3200usize;
        let input: Vec<i16> = (0..total)
            .map(|i| {
                let t = i as f64 / 16000.0;
                ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * 14000.0) as i16
            })
            .collect();

        let mut decoded = Vec::with_capacity(total);
        for frame in input.chunks_exact(320) {
            let bytes = enc.encode(frame);
            assert_eq!(bytes.len(), 160);
            let pcm = dec.decode(&bytes);
            assert_eq!(pcm.len(), 320);
            decoded.extend_from_slice(&pcm);
        }

        // ITU-T G.722 QMF analysis+synthesis has a 22-sample group delay; find best alignment
        let mut best_snr = f64::NEG_INFINITY;
        for delay in 18usize..=28 {
            let mut sig_pow = 0.0f64;
            let mut err_pow = 0.0f64;
            // Skip initial 640-sample startup transient
            for i in 640..(total - delay) {
                let s = input[i] as f64;
                let d = decoded[i + delay] as f64;
                sig_pow += s * s;
                err_pow += (s - d) * (s - d);
            }
            let snr = 10.0 * (sig_pow / err_pow.max(1.0)).log10();
            if snr > best_snr {
                best_snr = snr;
            }
        }
        best_snr
    }

    #[test]
    fn g722_roundtrip_1khz_narrowband_high_snr() {
        let snr = measure_snr_db(1000.0);
        assert!(snr > 28.0, "Expected G.722 1 kHz SNR > 28 dB, got {snr:.2} dB");
    }

    #[test]
    fn g722_roundtrip_5khz_wideband_hd_voice() {
        // 5 kHz is completely above G.711's 3.4 kHz cutoff; G.722 upper sub-band preserves it cleanly
        let snr = measure_snr_db(5000.0);
        assert!(snr > 14.0, "Expected G.722 5 kHz wideband SNR > 14 dB, got {snr:.2} dB");
    }

    #[test]
    fn g722_silence_stays_silent() {
        let mut enc = G722Encoder::new();
        let mut dec = G722Decoder::new();
        let silence = vec![0i16; 320];
        for _ in 0..5 {
            let bytes = enc.encode(&silence);
            assert_eq!(bytes.len(), 160);
            let pcm = dec.decode(&bytes);
            let max_abs = pcm.iter().map(|&s| (s as i32).abs()).max().unwrap_or(0);
            assert!(max_abs < 32, "Silence decoded with excessive noise: {max_abs}");
        }
    }

    #[test]
    fn g722_wire_interop_with_ffmpeg_reference() {
        use std::io::Write;
        use std::process::{Command, Stdio};

        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return;
        }

        let total = 3200usize;
        let gen_sine = |freq_hz: f64| -> Vec<i16> {
            (0..total)
                .map(|i| {
                    let t = i as f64 / 16000.0;
                    ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * 14000.0) as i16
                })
                .collect()
        };

        let best_snr = |input: &[i16], decoded: &[i16]| -> f64 {
            let mut best = f64::NEG_INFINITY;
            for delay in 0usize..=40 {
                let mut sig_pow = 0.0f64;
                let mut err_pow = 0.0f64;
                for i in 640..(input.len().min(decoded.len()) - delay) {
                    let s = input[i] as f64;
                    let d = decoded[i + delay] as f64;
                    sig_pow += s * s;
                    err_pow += (s - d) * (s - d);
                }
                let snr = 10.0 * (sig_pow / err_pow.max(1.0)).log10();
                if snr > best {
                    best = snr;
                }
            }
            best
        };

        for (freq, min_snr) in [(1000.0, 40.0), (5000.0, 20.0)] {
            let input = gen_sine(freq);

            // Direction A: Deskphone G722Encoder -> FFmpeg G.722 decoder
            let mut enc = G722Encoder::new();
            let encoded = enc.encode(&input);
            let mut child = Command::new("ffmpeg")
                .args(["-loglevel", "error", "-f", "g722", "-i", "pipe:0", "-f", "s16le", "-ar", "16000", "-ac", "1", "pipe:1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn ffmpeg decode");
            child.stdin.take().unwrap().write_all(&encoded).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "ffmpeg decode failed");
            let ff_decoded: Vec<i16> = out
                .stdout
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]))
                .collect();
            let snr_a = best_snr(&input, &ff_decoded);

            // Direction B: FFmpeg G.722 encoder -> Deskphone G722Decoder
            let mut raw_pcm = Vec::with_capacity(input.len() * 2);
            for &s in &input {
                raw_pcm.extend_from_slice(&s.to_le_bytes());
            }
            let mut child = Command::new("ffmpeg")
                .args(["-loglevel", "error", "-f", "s16le", "-ar", "16000", "-ac", "1", "-i", "pipe:0", "-c:a", "g722", "-f", "g722", "pipe:1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .expect("spawn ffmpeg encode");
            child.stdin.take().unwrap().write_all(&raw_pcm).unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(out.status.success(), "ffmpeg encode failed");
            let mut dec = G722Decoder::new();
            let our_decoded = dec.decode(&out.stdout);
            let snr_b = best_snr(&input, &our_decoded);

            assert!(
                snr_a > min_snr,
                "Deskphone->FFmpeg G.722 {freq} Hz SNR too low: {snr_a:.2} dB (min {min_snr})"
            );
            assert!(
                snr_b > min_snr,
                "FFmpeg->Deskphone G.722 {freq} Hz SNR too low: {snr_b:.2} dB (min {min_snr})"
            );
        }
    }
}
