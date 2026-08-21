//! Firmware-native animations — the strip does the work, we just select one.
use anyhow::Result;

use crate::device::BLEDOMDevice;
use crate::protocol::{HWMode, MicEq};

/// Select a firmware animation.
///
/// Brightness is applied first when given, because changing it after the
/// animation starts makes the strip visibly step.
pub async fn run_hw(
    device: &BLEDOMDevice,
    mode: HWMode,
    speed: u8,
    brightness: Option<u8>,
) -> Result<()> {
    if let Some(b) = brightness {
        device.set_brightness(b).await?;
    }
    device.set_hw_mode(mode, speed).await
}

/// Hand control to the controller's own microphone.
///
/// This is the strip reacting on its own — no audio flows through the PC, so it
/// keeps working after the host disconnects. Cheaper and smoother than PC-side
/// audio modes, at the cost of only hearing the room.
pub async fn run_mic(
    device: &BLEDOMDevice,
    sensitivity: u8,
    eq: MicEq,
) -> Result<()> {
    device.set_mic_eq(eq).await?;
    device.set_mic_sensitivity(sensitivity).await?;
    device.set_mic(true).await
}
