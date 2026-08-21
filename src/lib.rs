//! # lotus_led
//!
//! Control BLEDOM / ELK-BLEDOM / "Lotus Lantern" LED strips over Bluetooth LE.
//!
//! The crate is layered so each piece is usable on its own:
//!
//! * [`protocol`] — pure packet construction, no I/O and no async. Transcribed
//!   from the vendor Android app; see the module docs for provenance.
//! * [`device`] — the BLE transport: scan, connect, rate-limited writes, and a
//!   shadow copy of the state we have pushed to the strip.
//! * [`modes`] — animation and reactive modes, each an async loop that only
//!   ever calls `send`.
//! * [`config`] — the on-disk `config.json`.
//!
//! ## Quick start
//!
//! ```rust,no_run
//! use lotus_led::{BLEDOMDevice, HWMode};
//! use std::time::Duration;
//!
//! #[tokio::main]
//! async fn main() -> anyhow::Result<()> {
//!     // Empty identifier = strongest BLEDOM-like device in range.
//!     let device = BLEDOMDevice::connect("", Duration::from_secs(6)).await?;
//!     device.power_on().await?;
//!     device.set_color(255, 128, 0).await?;
//!     device.set_brightness(80).await?;
//!
//!     // Or hand the animation to the strip's own firmware:
//!     device.set_hw_mode(HWMode::CrossFade7Color, 60).await?;
//!     Ok(())
//! }
//! ```
//!
//! ## Running a software mode
//!
//! ```rust,no_run
//! # use lotus_led::{BLEDOMDevice, modes::{ModeConfig, run_mode}};
//! # use std::{sync::{Arc, atomic::{AtomicBool, Ordering}}, time::Duration};
//! # async fn demo() -> anyhow::Result<()> {
//! let device = Arc::new(BLEDOMDevice::connect("", Duration::from_secs(6)).await?);
//! let running = Arc::new(AtomicBool::new(true));
//!
//! let stop = running.clone();
//! ctrlc::set_handler(move || stop.store(false, Ordering::Relaxed)).ok();
//!
//! run_mode(ModeConfig::rainbow_default(), device, running).await?;
//! # Ok(())
//! # }
//! ```

pub mod config;
pub mod log;
pub mod modes;
pub mod protocol;

#[cfg(feature = "ble")]
pub mod device;

#[cfg(feature = "ffi")]
pub mod ffi;

#[cfg(feature = "tray")]
pub mod tray;

// ── Re-exports ────────────────────────────────────────────────────────────────

pub use protocol::{
    cct_to_rgb, hsv_to_rgb, lerp_color, parse_hex_color, rgb_to_hsv, scale_color, HWMode,
    LightChannel, MicEq, Packet, DEVICE_NAME_PATTERNS, KNOWN_MAC_PREFIX_HINT, NOTIFY_UUID_STR,
    SERVICE_UUID_STR, WRITE_UUID_STR,
};

pub use config::Config;
pub use modes::{AppWatchRule, ModeConfig, SequenceStep};

#[cfg(feature = "ble")]
pub use device::{BLEDOMDevice, DeviceGroup, FoundDevice, ShadowState, MAX_PACKETS_PER_SEC};
