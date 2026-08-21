//! Audio-reactive modes.
//!
//! Two pieces: getting samples off the machine, and turning them into a colour.
//!
//! ## Capture
//!
//! On Windows, "react to what I am listening to" means capturing the *render*
//! endpoint. `cpal` cannot do that — it only opens capture endpoints, so asking
//! it for loopback silently lands on a microphone unless the user has enabled
//! the legacy "Stereo Mix" device, which is off by default on Windows 11. Built
//! with the `loopback` feature we go to WASAPI directly and capture the real
//! output; the vendor Android app's habit of hijacking the earpiece has no
//! equivalent here because nothing is routed, only observed.
//!
//! ## Analysis
//!
//! A real FFT (`realfft`) over a Hann-windowed 2048-sample frame. The previous
//! implementation summed a hand-rolled DFT per frequency bin, which cost
//! O(bins × samples) every frame and could not keep up.
//!
//! Levels are normalised by a decaying per-band peak follower, so the effect
//! looks the same whether the system volume is at 10% or 90% — a fixed scale
//! factor is the usual reason these modes "stop working" after a volume change.
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};

use anyhow::{anyhow, Result};

use crate::config::AudioSource;
use crate::device::BLEDOMDevice;
use crate::protocol::{hsv_to_rgb, lerp_color, scale_color};

const FFT_SIZE: usize = 2048;

// ── Capture ───────────────────────────────────────────────────────────────────

/// A running capture, feeding the most recent samples into a shared buffer.
///
/// Capture lives on its own OS thread: `cpal::Stream` is `!Send`, and WASAPI
/// wants its own COM apartment. Dropping the struct stops the thread.
pub struct AudioStream {
    buffer: Arc<Mutex<Vec<f32>>>,
    sample_rate: f32,
    stop: Arc<AtomicBool>,
    /// What we actually ended up listening to, for reporting to the user.
    pub source_name: String,
}

impl AudioStream {
    /// Most recent mono samples, oldest first. Empty until audio arrives.
    pub fn take_samples(&self) -> Vec<f32> {
        self.buffer.lock().map(|b| b.clone()).unwrap_or_default()
    }

    pub fn sample_rate(&self) -> f32 {
        self.sample_rate
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        self.stop.store(false, Ordering::Relaxed);
    }
}

fn push_samples(buffer: &Arc<Mutex<Vec<f32>>>, incoming: &[f32], channels: usize) {
    let Ok(mut buf) = buffer.lock() else { return };
    if channels <= 1 {
        buf.extend_from_slice(incoming);
    } else {
        // Downmix; a stereo image tells us nothing a single strip can show.
        buf.extend(
            incoming
                .chunks_exact(channels)
                .map(|f| f.iter().sum::<f32>() / channels as f32),
        );
    }
    let len = buf.len();
    if len > FFT_SIZE * 2 {
        buf.drain(..len - FFT_SIZE);
    }
}

/// Start capturing. Falls back to a microphone if loopback is unavailable,
/// and says so, rather than pretending it captured the system output.
pub fn start_capture(source: AudioSource) -> Result<AudioStream> {
    #[cfg(all(target_os = "windows", feature = "loopback"))]
    if source == AudioSource::Loopback {
        match start_wasapi_loopback() {
            Ok(stream) => return Ok(stream),
            Err(e) => eprintln!("[audio] WASAPI loopback unavailable ({e}); trying an input device"),
        }
    }
    start_cpal(source)
}

#[cfg(all(target_os = "windows", feature = "loopback"))]
fn start_wasapi_loopback() -> Result<AudioStream> {
    use std::collections::VecDeque;
    use wasapi::{Direction, SampleType, ShareMode, WaveFormat};

    let sample_rate = 48000usize;
    let channels = 2usize;
    let buffer = Arc::new(Mutex::new(Vec::<f32>::new()));
    let stop = Arc::new(AtomicBool::new(true));
    let (buf_t, stop_t) = (buffer.clone(), stop.clone());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<String, String>>();

    std::thread::Builder::new()
        .name("lotus-wasapi".into())
        .spawn(move || {
            // WASAPI needs COM on this thread; MTA matches what btleplug uses.
            let _ = wasapi::initialize_mta();

            let setup = (|| -> Result<_, String> {
                let device = wasapi::get_default_device(&Direction::Render)
                    .map_err(|e| format!("no default output device: {e}"))?;
                let name = device.get_friendlyname().unwrap_or_else(|_| "output".into());
                let mut client = device
                    .get_iaudioclient()
                    .map_err(|e| format!("cannot open audio client: {e}"))?;
                let format = WaveFormat::new(32, 32, &SampleType::Float, sample_rate, channels, None);
                let (default_period, _) = client.get_periods().map_err(|e| e.to_string())?;
                // Render device + Capture direction = loopback stream flags.
                client
                    .initialize_client(&format, default_period, &Direction::Capture, &ShareMode::Shared, true)
                    .map_err(|e| format!("cannot start loopback: {e}"))?;
                let event = client.set_get_eventhandle().map_err(|e| e.to_string())?;
                let capture = client.get_audiocaptureclient().map_err(|e| e.to_string())?;
                client.start_stream().map_err(|e| e.to_string())?;
                Ok((client, event, capture, name))
            })();

            let (client, event, capture, name) = match setup {
                Ok(v) => v,
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let _ = ready_tx.send(Ok(name));

            let block_align = 4 * channels; // f32 per channel
            let mut queue: VecDeque<u8> = VecDeque::with_capacity(block_align * FFT_SIZE * 4);
            while stop_t.load(Ordering::Relaxed) {
                if capture.read_from_device_to_deque(&mut queue).is_err() {
                    break;
                }
                if queue.len() >= block_align {
                    let usable = queue.len() - (queue.len() % 4);
                    let bytes: Vec<u8> = queue.drain(..usable).collect();
                    let samples: Vec<f32> = bytes
                        .chunks_exact(4)
                        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                    push_samples(&buf_t, &samples, channels);
                }
                // A silent output endpoint never signals, so do not block forever.
                if event.wait_for_event(200).is_err() {
                    continue;
                }
            }
            let _ = client.stop_stream();
        })
        .map_err(|e| anyhow!("cannot spawn capture thread: {e}"))?;

    match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(Ok(name)) => Ok(AudioStream {
            buffer,
            sample_rate: sample_rate as f32,
            stop,
            source_name: format!("WASAPI loopback: {name}"),
        }),
        Ok(Err(e)) => {
            stop.store(false, Ordering::Relaxed);
            Err(anyhow!(e))
        }
        Err(_) => {
            stop.store(false, Ordering::Relaxed);
            Err(anyhow!("timed out opening the loopback stream"))
        }
    }
}

fn start_cpal(source: AudioSource) -> Result<AudioStream> {
    use cpal::traits::{DeviceTrait, StreamTrait};

    let host = cpal::default_host();
    let (device, label) = pick_input(&host, source)?;
    let config = device.default_input_config()?;
    let sample_rate = config.sample_rate().0 as f32;
    let channels = config.channels() as usize;

    let buffer = Arc::new(Mutex::new(Vec::<f32>::new()));
    let stop = Arc::new(AtomicBool::new(true));
    let (buf_t, stop_t) = (buffer.clone(), stop.clone());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    std::thread::Builder::new()
        .name("lotus-cpal".into())
        .spawn(move || {
            let stream = device.build_input_stream(
                &config.into(),
                move |data: &[f32], _: &cpal::InputCallbackInfo| push_samples(&buf_t, data, channels),
                |e| eprintln!("[audio] stream error: {e}"),
                None,
            );
            let stream = match stream {
                Ok(s) => s,
                Err(e) => {
                    let _ = ready_tx.send(Err(e.to_string()));
                    return;
                }
            };
            if let Err(e) = stream.play() {
                let _ = ready_tx.send(Err(e.to_string()));
                return;
            }
            let _ = ready_tx.send(Ok(()));
            while stop_t.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
        .map_err(|e| anyhow!("cannot spawn capture thread: {e}"))?;

    match ready_rx.recv_timeout(std::time::Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(AudioStream { buffer, sample_rate, stop, source_name: label }),
        Ok(Err(e)) => {
            stop.store(false, Ordering::Relaxed);
            Err(anyhow!("cannot open audio input: {e}"))
        }
        Err(_) => {
            stop.store(false, Ordering::Relaxed);
            Err(anyhow!("timed out opening the audio input"))
        }
    }
}

fn pick_input(host: &cpal::Host, source: AudioSource) -> Result<(cpal::Device, String)> {
    use cpal::traits::{DeviceTrait, HostTrait};

    let named = |d: &cpal::Device| d.name().unwrap_or_else(|_| "input".into());

    if source == AudioSource::Loopback {
        // PulseAudio/PipeWire expose monitors; Windows may have Stereo Mix.
        let monitor_hints = ["monitor", "loopback", "stereo mix", "what u hear", "wave out mix"];
        if let Ok(devices) = host.input_devices() {
            for d in devices {
                let name = named(&d).to_lowercase();
                if monitor_hints.iter().any(|h| name.contains(h)) {
                    let label = named(&d);
                    return Ok((d, format!("monitor input: {label}")));
                }
            }
        }
        let d = host
            .default_input_device()
            .ok_or_else(|| anyhow!("no audio input device at all"))?;
        let label = named(&d);
        eprintln!(
            "[audio] no system-audio monitor found — falling back to '{label}', which hears the room, not the PC."
        );
        #[cfg(target_os = "windows")]
        eprintln!("[audio] build with --features loopback for real system-audio capture.");
        return Ok((d, format!("microphone (fallback): {label}")));
    }

    let d = host
        .default_input_device()
        .ok_or_else(|| anyhow!("no microphone found"))?;
    let label = named(&d);
    Ok((d, format!("microphone: {label}")))
}

// ── Analysis ──────────────────────────────────────────────────────────────────

/// Windowed real FFT with a reusable plan and scratch space.
struct Spectrum {
    fft: Arc<dyn realfft::RealToComplex<f32>>,
    window: Vec<f32>,
    input: Vec<f32>,
    output: Vec<realfft::num_complex::Complex<f32>>,
    magnitudes: Vec<f32>,
    sample_rate: f32,
}

impl Spectrum {
    fn new(sample_rate: f32) -> Self {
        let mut planner = realfft::RealFftPlanner::<f32>::new();
        let fft = planner.plan_fft_forward(FFT_SIZE);
        // Hann window: without one, a tone that does not fit the frame smears
        // energy across every band and the colours turn to mud.
        let window = (0..FFT_SIZE)
            .map(|i| {
                let x = std::f32::consts::TAU * i as f32 / FFT_SIZE as f32;
                0.5 * (1.0 - x.cos())
            })
            .collect();
        let output = fft.make_output_vec();
        Self {
            magnitudes: vec![0.0; output.len()],
            fft,
            window,
            input: vec![0.0; FFT_SIZE],
            output,
            sample_rate,
        }
    }

    /// Recompute magnitudes from the tail of `samples`. Returns false when
    /// there is not enough audio yet.
    fn analyze(&mut self, samples: &[f32]) -> bool {
        if samples.len() < FFT_SIZE / 2 {
            return false;
        }
        let tail = &samples[samples.len().saturating_sub(FFT_SIZE)..];
        self.input[..tail.len()]
            .iter_mut()
            .zip(tail.iter().zip(self.window.iter()))
            .for_each(|(dst, (s, w))| *dst = s * w);
        self.input[tail.len()..].fill(0.0);

        if self.fft.process(&mut self.input, &mut self.output).is_err() {
            return false;
        }
        let scale = 2.0 / FFT_SIZE as f32;
        for (m, c) in self.magnitudes.iter_mut().zip(self.output.iter()) {
            *m = c.norm() * scale;
        }
        true
    }

    /// Mean magnitude across a frequency band.
    fn band(&self, lo_hz: f32, hi_hz: f32) -> f32 {
        let bin_hz = self.sample_rate / FFT_SIZE as f32;
        let lo = (lo_hz / bin_hz).floor().max(1.0) as usize;
        let hi = ((hi_hz / bin_hz).ceil() as usize).min(self.magnitudes.len().saturating_sub(1));
        if lo >= hi {
            return 0.0;
        }
        self.magnitudes[lo..hi].iter().sum::<f32>() / (hi - lo) as f32
    }
}

/// Normalises a band against its own recent peak, so the visual response is
/// independent of system volume. The peak decays, so quiet passages after a
/// loud one still show detail.
struct PeakFollower {
    peak: f32,
    decay: f32,
}

impl PeakFollower {
    fn new() -> Self {
        Self { peak: 1e-4, decay: 0.995 }
    }

    fn normalize(&mut self, value: f32) -> f32 {
        self.peak = (self.peak * self.decay).max(value).max(1e-5);
        (value / self.peak).clamp(0.0, 1.0)
    }
}

/// One-pole smoothing; `amount` is 0.0 (instant) to ~0.95 (very slow).
fn smooth(previous: f32, target: f32, amount: f32) -> f32 {
    let a = amount.clamp(0.0, 0.95);
    previous * a + target * (1.0 - a)
}

// ── Spectrum mode ─────────────────────────────────────────────────────────────

/// Blend three colours by which part of the spectrum dominates, with overall
/// level driving brightness.
#[allow(clippy::too_many_arguments)]
pub async fn run_audio(
    device: &BLEDOMDevice,
    source: AudioSource,
    sensitivity: f32,
    fps: u8,
    low: [u8; 3],
    mid: [u8; 3],
    high: [u8; 3],
    bands_hz: [f32; 4],
    smoothing: f32,
    noise_floor: f32,
    flag: &AtomicBool,
) -> Result<()> {
    let stream = start_capture(source)?;
    println!("[audio] listening on {}", stream.source_name);

    let mut spectrum = Spectrum::new(stream.sample_rate());
    let (mut f_lo, mut f_mid, mut f_hi) = (PeakFollower::new(), PeakFollower::new(), PeakFollower::new());
    let (mut s_lo, mut s_mid, mut s_hi) = (0.0f32, 0.0f32, 0.0f32);

    let dt = std::time::Duration::from_millis(
        1000 / fps.clamp(1, crate::device::MAX_PACKETS_PER_SEC as u8) as u64,
    );
    let sens = sensitivity.clamp(0.1, 10.0);

    while flag.load(Ordering::Relaxed) {
        let samples = stream.take_samples();
        if spectrum.analyze(&samples) {
            let bass = f_lo.normalize(spectrum.band(bands_hz[0], bands_hz[1])) * sens;
            let mids = f_mid.normalize(spectrum.band(bands_hz[1], bands_hz[2])) * sens;
            let treb = f_hi.normalize(spectrum.band(bands_hz[2], bands_hz[3])) * sens;

            s_lo = smooth(s_lo, bass.min(1.0), smoothing);
            s_mid = smooth(s_mid, mids.min(1.0), smoothing);
            s_hi = smooth(s_hi, treb.min(1.0), smoothing);

            let total = s_lo + s_mid + s_hi;
            let (r, g, b) = if total <= noise_floor {
                (0, 0, 0)
            } else {
                let mix = |c: fn([u8; 3]) -> u8| {
                    ((c(low) as f32 * s_lo + c(mid) as f32 * s_mid + c(high) as f32 * s_hi) / total)
                        .clamp(0.0, 255.0) as u8
                };
                let base = (mix(|c| c[0]), mix(|c| c[1]), mix(|c| c[2]));
                // Loudness drives brightness, with a floor so it never goes
                // fully dark mid-track.
                let level = (total / 3.0).clamp(0.0, 1.0);
                scale_color(base, (15.0 + 85.0 * level) as u8)
            };
            device.stream_color(r, g, b).await?;
        }
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

// ── Beat mode ─────────────────────────────────────────────────────────────────

/// Flash on detected beats and decay back to an idle colour between them.
#[allow(clippy::too_many_arguments)]
pub async fn run_music(
    device: &BLEDOMDevice,
    source: AudioSource,
    sensitivity: f32,
    fps: u8,
    beat: [u8; 3],
    idle: [u8; 3],
    beat_threshold: f32,
    min_beat_gap_ms: u64,
    decay: f32,
    beat_band_hz: [f32; 2],
    rainbow_beats: bool,
    flag: &AtomicBool,
) -> Result<()> {
    let stream = start_capture(source)?;
    println!("[audio] listening on {}", stream.source_name);

    let mut spectrum = Spectrum::new(stream.sample_rate());
    let mut history: Vec<f32> = Vec::with_capacity(64);
    let mut envelope = 0.0f32;
    let mut hue = 0.0f32;
    let mut last_beat = std::time::Instant::now() - std::time::Duration::from_secs(1);

    let dt = std::time::Duration::from_millis(
        1000 / fps.clamp(1, crate::device::MAX_PACKETS_PER_SEC as u8) as u64,
    );
    let gap = std::time::Duration::from_millis(min_beat_gap_ms);
    let sens = sensitivity.clamp(0.1, 10.0);
    let decay = decay.clamp(0.1, 0.99);

    while flag.load(Ordering::Relaxed) {
        let samples = stream.take_samples();
        if spectrum.analyze(&samples) {
            let energy = spectrum.band(beat_band_hz[0], beat_band_hz[1]) * sens;

            history.push(energy);
            if history.len() > 43 {
                history.remove(0);
            }

            // Compare against the mean of the *previous* frames, not including
            // this one — otherwise a loud beat raises its own bar.
            if history.len() >= 8 {
                let prior = &history[..history.len() - 1];
                let mean = prior.iter().sum::<f32>() / prior.len() as f32;
                let is_beat = energy > mean * beat_threshold
                    && energy > 1e-4
                    && last_beat.elapsed() >= gap;
                if is_beat {
                    last_beat = std::time::Instant::now();
                    envelope = 1.0;
                    if rainbow_beats {
                        hue = (hue + 0.13).rem_euclid(1.0);
                    }
                }
            }

            envelope *= decay;
            let flash = if rainbow_beats { hsv_to_rgb(hue, 1.0, 1.0) } else { (beat[0], beat[1], beat[2]) };
            let (r, g, b) = lerp_color((idle[0], idle[1], idle[2]), flash, envelope);
            device.stream_color(r, g, b).await?;
        }
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, sample_rate: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| (std::f32::consts::TAU * freq * i as f32 / sample_rate).sin())
            .collect()
    }

    /// The band containing a pure tone must dominate the others — this is the
    /// whole basis of the spectrum mode's colour mapping.
    #[test]
    fn a_pure_tone_lands_in_the_right_band() {
        let sr = 48000.0;
        let mut s = Spectrum::new(sr);

        assert!(s.analyze(&tone(100.0, sr, FFT_SIZE)), "should have enough samples");
        let (bass, mid, treble) = (s.band(20.0, 250.0), s.band(250.0, 4000.0), s.band(4000.0, 16000.0));
        assert!(bass > mid && bass > treble, "100 Hz: bass={bass} mid={mid} treble={treble}");

        assert!(s.analyze(&tone(8000.0, sr, FFT_SIZE)));
        let (bass, mid, treble) = (s.band(20.0, 250.0), s.band(250.0, 4000.0), s.band(4000.0, 16000.0));
        assert!(treble > bass && treble > mid, "8 kHz: bass={bass} mid={mid} treble={treble}");
    }

    #[test]
    fn silence_produces_no_energy() {
        let mut s = Spectrum::new(48000.0);
        assert!(s.analyze(&vec![0.0; FFT_SIZE]));
        assert!(s.band(20.0, 16000.0) < 1e-6);
    }

    #[test]
    fn short_input_is_rejected_rather_than_analysed_as_noise() {
        let mut s = Spectrum::new(48000.0);
        assert!(!s.analyze(&[0.1, 0.2, 0.3]));
        assert!(!s.analyze(&[]));
    }

    /// Volume independence: the same signal at two amplitudes must settle to
    /// the same normalised level.
    #[test]
    fn peak_follower_normalises_away_the_volume() {
        let settle = |amp: f32| {
            let mut f = PeakFollower::new();
            let mut out = 0.0;
            for _ in 0..200 {
                out = f.normalize(amp);
            }
            out
        };
        let quiet = settle(0.01);
        let loud = settle(1.0);
        assert!((quiet - loud).abs() < 1e-3, "quiet={quiet} loud={loud}");
        assert!(quiet > 0.9, "a steady tone should read near full scale");
    }

    #[test]
    fn peak_follower_clamps_and_never_divides_by_zero() {
        let mut f = PeakFollower::new();
        assert_eq!(f.normalize(0.0), 0.0);
        assert!((0.0..=1.0).contains(&f.normalize(1e9)));
    }

    #[test]
    fn smoothing_converges_towards_the_target() {
        let mut v = 0.0;
        for _ in 0..200 {
            v = smooth(v, 1.0, 0.5);
        }
        assert!((v - 1.0).abs() < 1e-3);
        // No smoothing means jump straight there.
        assert_eq!(smooth(0.0, 1.0, 0.0), 1.0);
    }

    /// Multi-channel input must be downmixed, not concatenated — otherwise the
    /// effective sample rate doubles and every frequency reads twice too high.
    #[test]
    fn stereo_input_is_downmixed_to_mono() {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        push_samples(&buffer, &[1.0, 0.0, 0.5, 0.5], 2);
        assert_eq!(*buffer.lock().unwrap(), vec![0.5, 0.5]);
    }

    #[test]
    fn buffer_does_not_grow_without_bound() {
        let buffer = Arc::new(Mutex::new(Vec::new()));
        for _ in 0..50 {
            push_samples(&buffer, &vec![0.1; FFT_SIZE], 1);
        }
        assert!(buffer.lock().unwrap().len() <= FFT_SIZE * 2);
    }
}
