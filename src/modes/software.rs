//! Pure software animations — the PC computes each frame and pushes a colour.
//!
//! All of these are whole-strip: the hardware is not addressable, so "meteor"
//! and "comet" are brightness envelopes over time, not moving pixels.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::Result;

use crate::device::BLEDOMDevice;
use crate::protocol::{cct_to_rgb, hsv_to_rgb, lerp_color, scale_color};

/// Frame interval, clamped to something the BLE link can actually sustain.
fn frame_duration(fps: u8) -> Duration {
    Duration::from_millis(1000 / fps.clamp(1, crate::device::MAX_PACKETS_PER_SEC as u8) as u64)
}

fn running(flag: &AtomicBool) -> bool {
    flag.load(Ordering::Relaxed)
}

// ── Static ────────────────────────────────────────────────────────────────────

pub async fn run_static(device: &BLEDOMDevice, r: u8, g: u8, b: u8) -> Result<()> {
    device.set_color(r, g, b).await
}

// ── Pulse ─────────────────────────────────────────────────────────────────────

/// Breathing brightness at a fixed hue.
///
/// Uses `sin²`, which spends more time near the extremes than a triangle wave
/// and reads as a breath rather than a ramp.
pub async fn run_pulse(
    device: &BLEDOMDevice,
    r: u8, g: u8, b: u8,
    period_secs: f32,
    min_bright: u8,
    max_bright: u8,
    fps: u8,
    flag: &AtomicBool,
) -> Result<()> {
    device.set_color(r, g, b).await?;
    let dt = frame_duration(fps);
    let period = period_secs.max(0.1);
    let (lo, hi) = (min_bright.min(max_bright), max_bright.max(min_bright));
    let mut t = 0.0f32;

    while running(flag) {
        let phase = (std::f32::consts::PI * t / period).sin().powi(2);
        let level = lo as f32 + (hi - lo) as f32 * phase;
        device.set_brightness(level.round() as u8).await?;
        tokio::time::sleep(dt).await;
        t = (t + dt.as_secs_f32()) % (period * 2.0);
    }
    Ok(())
}

// ── Rainbow ───────────────────────────────────────────────────────────────────

pub async fn run_rainbow(
    device: &BLEDOMDevice,
    cycle_secs: f32,
    saturation: f32,
    value: f32,
    fps: u8,
    flag: &AtomicBool,
) -> Result<()> {
    let dt = frame_duration(fps);
    let step = dt.as_secs_f32() / cycle_secs.max(0.1);
    let mut hue = 0.0f32;

    while running(flag) {
        let (r, g, b) = hsv_to_rgb(hue, saturation, value);
        device.stream_color(r, g, b).await?;
        hue = (hue + step).rem_euclid(1.0);
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

// ── Wave ──────────────────────────────────────────────────────────────────────

/// Hue sweeping back and forth across a narrow span — a rainbow is restless
/// as ambient light; a wave around one colour is not.
pub async fn run_wave(
    device: &BLEDOMDevice,
    cycle_secs: f32,
    saturation: f32,
    value: f32,
    fps: u8,
    hue_span: f32,
    hue_center: f32,
    flag: &AtomicBool,
) -> Result<()> {
    let dt = frame_duration(fps);
    let period = cycle_secs.max(0.1);
    let span = hue_span.clamp(0.0, 1.0);
    let mut t = 0.0f32;

    while running(flag) {
        let phase = (std::f32::consts::TAU * t / period).sin();
        let hue = hue_center + phase * span * 0.5;
        let (r, g, b) = hsv_to_rgb(hue, saturation, value);
        device.stream_color(r, g, b).await?;
        t = (t + dt.as_secs_f32()) % period;
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

// ── Fire ──────────────────────────────────────────────────────────────────────

/// Flicker between an ember colour and a flame colour.
///
/// The randomness is a small xorshift rather than a crate dependency, and it is
/// low-pass filtered so the flame gutters instead of strobing.
pub async fn run_fire(
    device: &BLEDOMDevice,
    fps: u8,
    intensity: f32,
    cool: [u8; 3],
    hot: [u8; 3],
    flag: &AtomicBool,
) -> Result<()> {
    let dt = frame_duration(fps);
    let mut rng: u32 = 0x1234_5678;
    let mut level = 0.5f32;
    let intensity = intensity.clamp(0.0, 2.0);

    while running(flag) {
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        let target = (rng >> 8) as f32 / (1 << 24) as f32;
        level += (target - level) * 0.35 * intensity;
        let level_c = level.clamp(0.0, 1.0);

        let (r, g, b) = lerp_color(
            (cool[0], cool[1], cool[2]),
            (hot[0], hot[1], hot[2]),
            level_c,
        );
        device.stream_color(r, g, b).await?;
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

// ── Meteor / Comet ────────────────────────────────────────────────────────────

/// A sharp flash that decays exponentially, then repeats.
pub async fn run_meteor(
    device: &BLEDOMDevice,
    color: [u8; 3],
    fps: u8,
    period_secs: f32,
    flag: &AtomicBool,
) -> Result<()> {
    let dt = frame_duration(fps);
    let period = period_secs.max(0.2);
    let base = (color[0], color[1], color[2]);
    let mut t = 0.0f32;

    while running(flag) {
        let phase = t / period;
        let level = (-4.0 * phase).exp();
        let (r, g, b) = scale_color(base, (level * 100.0) as u8);
        device.stream_color(r, g, b).await?;
        t = (t + dt.as_secs_f32()) % period;
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

/// Like meteor, but with a hue that drifts and an occasional bright sparkle.
pub async fn run_comet(
    device: &BLEDOMDevice,
    color: [u8; 3],
    fps: u8,
    period_secs: f32,
    flag: &AtomicBool,
) -> Result<()> {
    let dt = frame_duration(fps);
    let period = period_secs.max(0.2);
    let base = (color[0], color[1], color[2]);
    let mut t = 0.0f32;
    let mut rng: u32 = 0x9E37_79B9;

    while running(flag) {
        let phase = t / period;
        let mut level = 0.25 + 0.75 * (1.0 - phase).powi(2);
        rng ^= rng << 13;
        rng ^= rng >> 17;
        rng ^= rng << 5;
        if rng % 23 == 0 {
            level = 1.0; // sparkle
        }
        let (r, g, b) = scale_color(base, (level.clamp(0.0, 1.0) * 100.0) as u8);
        device.stream_color(r, g, b).await?;
        t = (t + dt.as_secs_f32()) % period;
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

// ── Timed ramps ───────────────────────────────────────────────────────────────

/// Deep red → warm amber → daylight, brightening throughout.
pub async fn run_sunrise(
    device: &BLEDOMDevice,
    duration_secs: u32,
    fps: u8,
    flag: &AtomicBool,
) -> Result<()> {
    run_ramp(device, duration_secs, fps, flag, false).await
}

/// The reverse, ending with the strip off.
pub async fn run_sunset(
    device: &BLEDOMDevice,
    duration_secs: u32,
    fps: u8,
    flag: &AtomicBool,
) -> Result<()> {
    run_ramp(device, duration_secs, fps, flag, true).await?;
    device.power_off().await
}

async fn run_ramp(
    device: &BLEDOMDevice,
    duration_secs: u32,
    fps: u8,
    flag: &AtomicBool,
    reverse: bool,
) -> Result<()> {
    let total = duration_secs.max(1) as f32;
    let dt = frame_duration(fps.max(1));
    device.power_on().await?;

    let mut elapsed = 0.0f32;
    while running(flag) && elapsed <= total {
        let p = (elapsed / total).clamp(0.0, 1.0);
        let p = if reverse { 1.0 - p } else { p };

        // 1200 K at the horizon through 5000 K at full daylight.
        let kelvin = 1200 + (p * 3800.0) as u32;
        let (r, g, b) = cct_to_rgb(kelvin);
        device.set_color(r, g, b).await?;
        // Brightness ramps faster than colour early on, matching real dawn.
        device.set_brightness((5.0 + 95.0 * p.powf(0.7)).round() as u8).await?;

        tokio::time::sleep(dt).await;
        elapsed += dt.as_secs_f32();
    }
    Ok(())
}

/// Hold the current colour and dim to nothing, then power off.
pub async fn run_sleep_timer(
    device: &BLEDOMDevice,
    duration_secs: u32,
    fps: u8,
    flag: &AtomicBool,
) -> Result<()> {
    let total = duration_secs.max(1) as f32;
    let dt = frame_duration(fps.max(1));
    let start = device.state().brightness.max(1) as f32;

    let mut elapsed = 0.0f32;
    while running(flag) && elapsed <= total {
        let p = (elapsed / total).clamp(0.0, 1.0);
        device.set_brightness((start * (1.0 - p)).round() as u8).await?;
        tokio::time::sleep(dt).await;
        elapsed += dt.as_secs_f32();
    }
    if running(flag) {
        device.power_off().await?;
    }
    Ok(())
}

// ── Colour temperature ────────────────────────────────────────────────────────

pub async fn run_cct(device: &BLEDOMDevice, kelvin: u32, brightness: u8) -> Result<()> {
    let (r, g, b) = cct_to_rgb(kelvin.clamp(1000, 12000));
    device.set_color(r, g, b).await?;
    device.set_brightness(brightness).await
}

// ── Flash (alarm / notification) ──────────────────────────────────────────────

/// Flash `count` times, optionally putting the previous colour back.
///
/// Used for both alarm and notification — they differ only in how insistent the
/// numbers in the config are.
pub async fn run_flash(
    device: &BLEDOMDevice,
    color: [u8; 3],
    count: u32,
    flash_ms: u64,
    restore: bool,
    flag: &AtomicBool,
) -> Result<()> {
    let before = device.state();
    let gap = Duration::from_millis(flash_ms.max(40));

    device.power_on().await?;
    for _ in 0..count {
        if !running(flag) {
            break;
        }
        device.set_color(color[0], color[1], color[2]).await?;
        tokio::time::sleep(gap).await;
        device.set_color(0, 0, 0).await?;
        tokio::time::sleep(gap).await;
    }

    if restore {
        device.set_color(before.r, before.g, before.b).await?;
        device.set_brightness(before.brightness).await?;
        if !before.power {
            device.power_off().await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frame rate must never exceed what the BLE controller can absorb,
    /// however optimistic the config is.
    #[test]
    fn frame_duration_respects_the_packet_rate_ceiling() {
        let floor = Duration::from_millis(1000 / crate::device::MAX_PACKETS_PER_SEC);
        assert!(frame_duration(255) >= floor);
        assert!(frame_duration(60) >= floor);
        assert_eq!(frame_duration(10), Duration::from_millis(100));
        // Zero fps must not divide by zero.
        assert!(frame_duration(0) > Duration::ZERO);
    }

    #[tokio::test]
    async fn cancellable_sleep_returns_early_when_cancelled() {
        let flag = AtomicBool::new(true);
        assert!(crate::modes::cancellable_sleep(0.05, &flag).await, "should run to completion");

        let flag = AtomicBool::new(false);
        let t0 = std::time::Instant::now();
        assert!(!crate::modes::cancellable_sleep(30.0, &flag).await, "should bail out");
        assert!(t0.elapsed() < Duration::from_secs(1), "must not wait the full 30s");
    }
}
