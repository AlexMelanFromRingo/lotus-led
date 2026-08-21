//! Screen-matched ambient light (Ambilight).
//!
//! The strip shows one colour, so the job is to reduce a whole screen to the
//! single colour that best represents it — and to do that cheaply enough to
//! run continuously without costing frames in whatever is on screen.
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{anyhow, Result};
use screenshots::Screen;

use crate::config::AmbientRegion;
use crate::device::BLEDOMDevice;
use crate::protocol::{hsv_to_rgb, rgb_to_hsv};

/// Average a region of the screen and mirror it to the strip.
#[allow(clippy::too_many_arguments)]
pub async fn run_ambient(
    device: &BLEDOMDevice,
    fps: u8,
    region: AmbientRegion,
    saturation_boost: f32,
    value_boost: f32,
    smoothing: f32,
    monitor: Option<usize>,
    sample_step: u32,
    black_threshold: u8,
    flag: &AtomicBool,
) -> Result<()> {
    let screens = Screen::all().map_err(|e| anyhow!("cannot enumerate displays: {e}"))?;
    if screens.is_empty() {
        return Err(anyhow!("no displays found"));
    }

    let screen = match monitor {
        Some(i) => *screens
            .get(i)
            .ok_or_else(|| anyhow!("display {i} does not exist — {} available", screens.len()))?,
        None => screens
            .iter()
            .copied()
            .find(|s| s.display_info.is_primary)
            .unwrap_or(screens[0]),
    };
    println!(
        "[ambient] sampling display {}×{} at ({}, {})",
        screen.display_info.width, screen.display_info.height,
        screen.display_info.x, screen.display_info.y
    );

    let dt = std::time::Duration::from_millis(
        1000 / fps.clamp(1, crate::device::MAX_PACKETS_PER_SEC as u8) as u64,
    );
    let step = sample_step.max(1) as usize;
    let smoothing = smoothing.clamp(0.0, 0.95);
    let mut previous: Option<(f32, f32, f32)> = None;

    while flag.load(Ordering::Relaxed) {
        match screen.capture() {
            Ok(image) => {
                let raw = average_region(image.width(), image.height(), image.as_raw(), region, step);
                let target = match raw {
                    Some(rgb) => grade(rgb, saturation_boost, value_boost, black_threshold),
                    // Nothing sampled (a zero-size capture): leave the strip alone.
                    None => {
                        tokio::time::sleep(dt).await;
                        continue;
                    }
                };

                // Smooth in float space; rounding every frame quantises slow
                // fades into visible steps.
                let blended = match previous {
                    Some(p) => (
                        p.0 * smoothing + target.0 as f32 * (1.0 - smoothing),
                        p.1 * smoothing + target.1 as f32 * (1.0 - smoothing),
                        p.2 * smoothing + target.2 as f32 * (1.0 - smoothing),
                    ),
                    None => (target.0 as f32, target.1 as f32, target.2 as f32),
                };
                previous = Some(blended);
                device
                    .stream_color(
                        blended.0.round() as u8,
                        blended.1.round() as u8,
                        blended.2.round() as u8,
                    )
                    .await?;
            }
            Err(e) => {
                // A capture can fail transiently (display mode change, UAC
                // prompt, lock screen). Keep going rather than killing the mode.
                eprintln!("[ambient] capture failed: {e}");
            }
        }
        tokio::time::sleep(dt).await;
    }
    Ok(())
}

/// Mean colour of the chosen region, or `None` if nothing was sampled.
///
/// `step` skips pixels: at step 4 we look at one pixel in sixteen, which
/// changes the average by far less than it costs to compute.
fn average_region(
    width: u32,
    height: u32,
    rgba: &[u8],
    region: AmbientRegion,
    step: usize,
) -> Option<(u8, u8, u8)> {
    let (w, h) = (width as usize, height as usize);
    if w == 0 || h == 0 || rgba.len() < w * h * 4 {
        return None;
    }
    let stride = w * 4;

    let (mut sr, mut sg, mut sb, mut n) = (0u64, 0u64, 0u64, 0u64);
    let mut add = |row: usize, col: usize| {
        let base = row * stride + col * 4;
        if base + 3 < rgba.len() {
            sr += rgba[base] as u64;
            sg += rgba[base + 1] as u64;
            sb += rgba[base + 2] as u64;
            n += 1;
        }
    };

    // Band thickness for edge sampling — an eighth of the smaller dimension,
    // which is roughly what spills onto the wall behind a monitor.
    let band_v = (h / 8).max(16);
    let band_h = (w / 8).max(16);

    match region {
        AmbientRegion::Full => {
            for row in (0..h).step_by(step) {
                for col in (0..w).step_by(step) {
                    add(row, col);
                }
            }
        }
        AmbientRegion::Center => {
            let (r0, r1) = (h / 4, h * 3 / 4);
            let (c0, c1) = (w / 4, w * 3 / 4);
            for row in (r0..r1).step_by(step) {
                for col in (c0..c1).step_by(step) {
                    add(row, col);
                }
            }
        }
        AmbientRegion::Top => {
            for row in (0..band_v.min(h)).step_by(step) {
                for col in (0..w).step_by(step) {
                    add(row, col);
                }
            }
        }
        AmbientRegion::Bottom => {
            for row in (h.saturating_sub(band_v)..h).step_by(step) {
                for col in (0..w).step_by(step) {
                    add(row, col);
                }
            }
        }
        AmbientRegion::Edges => {
            for row in (0..band_v.min(h)).step_by(step) {
                for col in (0..w).step_by(step) {
                    add(row, col);
                    add(h - 1 - row, col);
                }
            }
            for row in (band_v.min(h)..h.saturating_sub(band_v)).step_by(step) {
                for col in (0..band_h.min(w)).step_by(step) {
                    add(row, col);
                    add(row, w - 1 - col);
                }
            }
        }
    }

    (n > 0).then(|| ((sr / n) as u8, (sg / n) as u8, (sb / n) as u8))
}

/// Push saturation and value so an averaged, washed-out colour still reads as
/// a colour on the wall — and clamp near-black to black instead of amplifying
/// sensor noise into a random hue.
fn grade(
    (r, g, b): (u8, u8, u8),
    saturation_boost: f32,
    value_boost: f32,
    black_threshold: u8,
) -> (u8, u8, u8) {
    let luma = (r as u32 * 299 + g as u32 * 587 + b as u32 * 114) / 1000;
    if luma <= black_threshold as u32 {
        return (0, 0, 0);
    }
    let (h, s, v) = rgb_to_hsv(r, g, b);
    hsv_to_rgb(
        h,
        (s * saturation_boost.max(0.0)).clamp(0.0, 1.0),
        (v * value_boost.max(0.0)).clamp(0.0, 1.0),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a `width × height` RGBA buffer from a per-pixel closure.
    fn image(width: usize, height: usize, f: impl Fn(usize, usize) -> [u8; 3]) -> Vec<u8> {
        let mut v = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            for col in 0..width {
                let p = f(row, col);
                v.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        v
    }

    #[test]
    fn a_uniform_screen_averages_to_that_colour() {
        let img = image(64, 64, |_, _| [10, 200, 30]);
        for region in [
            AmbientRegion::Full, AmbientRegion::Edges, AmbientRegion::Center,
            AmbientRegion::Top, AmbientRegion::Bottom,
        ] {
            assert_eq!(average_region(64, 64, &img, region, 1), Some((10, 200, 30)), "{region:?}");
        }
    }

    /// Edge sampling must ignore the middle — that is the entire point.
    ///
    /// The border here is one eighth of the image, matching the band the
    /// sampler uses, so "edge" and "centre" do not overlap.
    #[test]
    fn edge_region_ignores_the_centre() {
        const N: usize = 256;
        const BAND: usize = N / 8;
        let img = image(N, N, |row, col| {
            let edge = row < BAND || row >= N - BAND || col < BAND || col >= N - BAND;
            if edge { [255, 0, 0] } else { [0, 255, 0] }
        });
        let n = N as u32;
        let (r, g, _) = average_region(n, n, &img, AmbientRegion::Edges, 1).unwrap();
        assert!(r > 200 && g < 55, "edges should read red, got ({r}, {g})");

        let (r, g, _) = average_region(n, n, &img, AmbientRegion::Center, 1).unwrap();
        assert!(g > 200 && r < 55, "centre should read green, got ({r}, {g})");
    }

    #[test]
    fn top_and_bottom_are_distinguished() {
        let img = image(64, 64, |row, _| if row < 32 { [255, 0, 0] } else { [0, 0, 255] });
        let top = average_region(64, 64, &img, AmbientRegion::Top, 1).unwrap();
        let bottom = average_region(64, 64, &img, AmbientRegion::Bottom, 1).unwrap();
        assert!(top.0 > 200 && top.2 < 55, "top should be red, got {top:?}");
        assert!(bottom.2 > 200 && bottom.0 < 55, "bottom should be blue, got {bottom:?}");
    }

    /// Subsampling must not change the answer for a flat image, and must stay
    /// close for a structured one.
    #[test]
    fn subsampling_preserves_the_average() {
        let img = image(128, 128, |row, _| if row < 64 { [200, 100, 0] } else { [0, 100, 200] });
        let full = average_region(128, 128, &img, AmbientRegion::Full, 1).unwrap();
        let sparse = average_region(128, 128, &img, AmbientRegion::Full, 8).unwrap();
        let d = |a: u8, b: u8| (a as i16 - b as i16).abs();
        assert!(d(full.0, sparse.0) <= 4 && d(full.2, sparse.2) <= 4, "{full:?} vs {sparse:?}");
    }

    #[test]
    fn malformed_or_empty_buffers_are_rejected() {
        assert_eq!(average_region(0, 0, &[], AmbientRegion::Full, 1), None);
        // Buffer too small for the claimed dimensions.
        assert_eq!(average_region(64, 64, &[0u8; 16], AmbientRegion::Full, 1), None);
    }

    /// A dark screen must go dark, not pick a random hue out of the noise.
    #[test]
    fn near_black_is_clamped_to_black() {
        assert_eq!(grade((3, 2, 4), 2.0, 1.0, 8), (0, 0, 0));
        assert_ne!(grade((3, 2, 4), 2.0, 1.0, 0), (0, 0, 0));
    }

    #[test]
    fn saturation_boost_increases_saturation() {
        let dull = (150, 120, 120);
        let boosted = grade(dull, 2.0, 1.0, 0);
        let (_, s_before, _) = rgb_to_hsv(dull.0, dull.1, dull.2);
        let (_, s_after, _) = rgb_to_hsv(boosted.0, boosted.1, boosted.2);
        assert!(s_after > s_before, "{s_before} -> {s_after}");
    }

    #[test]
    fn grading_a_grey_leaves_it_grey() {
        let (r, g, b) = grade((128, 128, 128), 2.0, 1.0, 8);
        assert!(r == g && g == b, "grey has no hue to boost, got ({r}, {g}, {b})");
    }
}
