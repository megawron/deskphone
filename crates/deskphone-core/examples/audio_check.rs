//! Opens speaker + microphone exactly like a call would (plays silence only, discards mic data)
//! and reports formats and whether microphone samples arrive at 8 kHz.
use std::time::Duration;
fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::new("info")).init();
    let Some(dev) = deskphone_core::rtp::AudioDeviceManager::try_init() else {
        println!("No audio hardware found");
        return;
    };
    // Like the RTP sender: fetch one 160-sample frame every 20 ms for 2 seconds
    let start = std::time::Instant::now();
    let (mut ok, mut empty) = (0, 0);
    for i in 1..=100u32 {
        if dev.read_mic_samples(160).is_some() { ok += 1 } else { empty += 1 }
        let target = start + Duration::from_millis(20 * i as u64);
        if let Some(d) = target.checked_duration_since(std::time::Instant::now()) { std::thread::sleep(d); }
    }
    println!("Microphone: {} frames with audio, {} empty (pre-buffer) out of 100 x 20 ms", ok, empty);
}
