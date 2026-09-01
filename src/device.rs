//! Async BLE driver for BLEDOM / ELK-BLEDOM controllers.
//!
//! Scanning, connecting, rate-limited writes, and a shadow copy of everything
//! we have told the strip to do.
//!
//! ## Why there is no "read the current state" call
//!
//! This firmware is write-only in practice. `FFF4` advertises the notify
//! property but never fires, and the vendor Android app does not even
//! subscribe to it — its `onCharacteristicChanged` handler discards the value.
//! Reading `FFF3` returns a fixed firmware identity string, not live state.
//!
//! So the driver tracks a [`ShadowState`] instead: every packet we send updates
//! it. It is accurate as long as nothing else is talking to the strip, and it
//! is the only state a UI can meaningfully display.
#[cfg(feature = "ble")]
use {
    anyhow::{anyhow, Result},
    btleplug::api::{Central, Manager as _, Peripheral as _, ScanFilter, WriteType},
    btleplug::platform::{Manager, Peripheral},
    std::time::{Duration, Instant},
    tokio::sync::broadcast,
    uuid::Uuid,
};

#[cfg(not(feature = "ble"))]
use anyhow::Result;

use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::protocol::{
    HWMode, LightChannel, MicEq, Packet, DEVICE_NAME_PATTERNS, KNOWN_MAC_PREFIX_HINT,
    WRITE_UUID_STR,
};

/// The controller drops or stutters above roughly this rate. It is a property
/// of the cheap BLE SoC, not a politeness limit, and it caps the useful frame
/// rate of every reactive mode.
pub const MAX_PACKETS_PER_SEC: u64 = 20;
const MIN_INTERVAL_MS: u64 = 1000 / MAX_PACKETS_PER_SEC;

/// Wait this long between reconnect attempts. Without it, a 20 fps mode turns
/// an unplugged strip into twenty connection attempts a second.
#[cfg(feature = "ble")]
const RECONNECT_INTERVAL: Duration = Duration::from_millis(1500);

/// Give up after this many attempts in a row. Retrying forever leaves a UI
/// claiming to be connected to a strip that is switched off.
#[cfg(feature = "ble")]
const RECONNECT_ATTEMPTS: u32 = 4;

/// What the user is told when the link is gone.
///
/// Deliberately free of platform error codes: `HRESULT(0x80000013)` tells them
/// nothing they can act on, and the remedy is the same whatever the code. The
/// underlying error still goes to the log.
#[cfg(feature = "ble")]
const LINK_LOST: &str = "The strip stopped responding. These controllers drop the \
                         link at range — move closer, then connect again.";

// ── Discovered device ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundDevice {
    pub name: String,
    pub address: String,
    /// Signal strength in dBm, when the adapter reports it.
    pub rssi: Option<i16>,
}

impl std::fmt::Display for FoundDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.rssi {
            Some(r) => write!(f, "{:22} [{}]  {r} dBm", self.name, self.address),
            None => write!(f, "{:22} [{}]", self.name, self.address),
        }
    }
}

// ── Shadow state ──────────────────────────────────────────────────────────────

/// What we believe the strip is doing, derived from what we have sent it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShadowState {
    /// False until we have sent the strip something. A freshly connected strip
    /// keeps whatever it was doing before, and it will not tell us what that
    /// is, so the other fields are placeholders until this turns true.
    pub known: bool,
    pub power: bool,
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub brightness: u8,
    pub speed: u8,
    /// Active firmware animation, if one was started. Cleared as soon as a
    /// static colour is written, because that stops the animation.
    pub hw_mode: Option<HWMode>,
}

impl Default for ShadowState {
    fn default() -> Self {
        Self { known: false, power: false, r: 255, g: 255, b: 255, brightness: 100, speed: 50, hw_mode: None }
    }
}

impl std::fmt::Display for ShadowState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if !self.known {
            return write!(f, "unknown — nothing sent to the strip yet this session");
        }
        write!(
            f,
            "Power: {}  RGB: ({}, {}, {})  Brightness: {}  Speed: {}  Mode: {}",
            if self.power { "ON" } else { "OFF" },
            self.r, self.g, self.b, self.brightness, self.speed,
            self.hw_mode.map(|m| m.name()).unwrap_or("-"),
        )
    }
}

// ── Device ────────────────────────────────────────────────────────────────────

#[cfg(feature = "ble")]
pub struct BLEDOMDevice {
    peripheral: Peripheral,
    write_char: btleplug::api::Characteristic,
    name: String,
    state: std::sync::Mutex<ShadowState>,
    state_tx: broadcast::Sender<ShadowState>,
    last_send: tokio::sync::Mutex<Instant>,
    reconnect: tokio::sync::Mutex<ReconnectState>,
}

/// Tracks how the recovery attempts are going, so a strip that is simply off
/// stops being retried and a strip that flickered does not lose its history.
#[cfg(feature = "ble")]
struct ReconnectState {
    last_attempt: Instant,
    consecutive_failures: u32,
}

#[cfg(feature = "ble")]
impl BLEDOMDevice {
    // ── Discovery ─────────────────────────────────────────────────────────────

    async fn adapter() -> Result<btleplug::platform::Adapter> {
        let manager = Manager::new().await?;
        manager
            .adapters()
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| anyhow!("No Bluetooth adapter found"))
    }

    fn looks_like_bledom(name: &str, addr: &str) -> bool {
        let n = name.to_uppercase();
        DEVICE_NAME_PATTERNS.iter().any(|p| n.contains(p))
            || addr.to_uppercase().starts_with(KNOWN_MAC_PREFIX_HINT)
    }

    /// Scan for BLEDOM-like devices, strongest signal first.
    pub async fn scan(timeout: Duration) -> Result<Vec<FoundDevice>> {
        let adapter = Self::adapter().await?;
        adapter.start_scan(ScanFilter::default()).await?;
        tokio::time::sleep(timeout).await;
        adapter.stop_scan().await?;

        let mut found = Vec::new();
        for p in adapter.peripherals().await? {
            if let Ok(Some(props)) = p.properties().await {
                let name = props.local_name.unwrap_or_default();
                let address = props.address.to_string();
                if Self::looks_like_bledom(&name, &address) {
                    found.push(FoundDevice { name, address, rssi: props.rssi });
                }
            }
        }
        found.sort_by_key(|d| std::cmp::Reverse(d.rssi.unwrap_or(i16::MIN)));
        Ok(found)
    }

    // ── Connecting ────────────────────────────────────────────────────────────

    /// Connect to a device.
    ///
    /// `identifier` may be a MAC address, a fragment of the advertised name, or
    /// an empty string to take the strongest BLEDOM-like device in range.
    pub async fn connect(identifier: &str, scan_timeout: Duration) -> Result<Self> {
        let adapter = Self::adapter().await?;
        adapter.start_scan(ScanFilter::default()).await?;
        tokio::time::sleep(scan_timeout).await;
        adapter.stop_scan().await?;

        let wanted = identifier.trim().to_uppercase();
        let mut best: Option<(Peripheral, String, i16)> = None;

        for p in adapter.peripherals().await? {
            let Ok(Some(props)) = p.properties().await else { continue };
            let name = props.local_name.clone().unwrap_or_default();
            let addr = props.address.to_string();

            let matched = if wanted.is_empty() {
                Self::looks_like_bledom(&name, &addr)
            } else {
                addr.to_uppercase() == wanted || name.to_uppercase().contains(&wanted)
            };
            if !matched {
                continue;
            }
            let rssi = props.rssi.unwrap_or(i16::MIN);
            if best.as_ref().is_none_or(|(_, _, best_rssi)| rssi > *best_rssi) {
                best = Some((p, name, rssi));
            }
        }

        let (peripheral, name, _) = best.ok_or_else(|| {
            if identifier.is_empty() {
                anyhow!("No BLEDOM device found. Run 'led scan' to see what is in range.")
            } else {
                anyhow!("Device '{identifier}' not found. Run 'led scan' to see what is in range.")
            }
        })?;

        peripheral.connect().await?;
        peripheral.discover_services().await?;

        let write_uuid = Uuid::parse_str(WRITE_UUID_STR)?;
        let write_char = peripheral
            .characteristics()
            .into_iter()
            .find(|c| c.uuid == write_uuid)
            .ok_or_else(|| {
                anyhow!("Characteristic FFF3 not found — this is not a BLEDOM controller")
            })?;

        let (state_tx, _) = broadcast::channel(32);
        Ok(Self {
            peripheral,
            write_char,
            name,
            state: std::sync::Mutex::new(ShadowState::default()),
            state_tx,
            last_send: tokio::sync::Mutex::new(Instant::now()),
            reconnect: tokio::sync::Mutex::new(ReconnectState {
                // In the past, so a drop right after connecting retries at once.
                last_attempt: Instant::now() - Duration::from_secs(60),
                consecutive_failures: 0,
            }),
        })
    }

    /// The firmware identity string, e.g. `ELKP10Y60H_OLSMN_V02`.
    /// This is the only thing the controller will tell us about itself.
    pub async fn read_firmware(&self) -> String {
        self.peripheral
            .read(&self.write_char)
            .await
            .ok()
            .map(|b| String::from_utf8_lossy(&b).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "unknown".into())
    }

    pub fn address(&self) -> String {
        self.peripheral.address().to_string()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub async fn is_connected(&self) -> bool {
        self.peripheral.is_connected().await.unwrap_or(false)
    }

    pub async fn disconnect(&self) -> Result<()> {
        self.peripheral.disconnect().await?;
        Ok(())
    }

    // ── State ─────────────────────────────────────────────────────────────────

    pub fn state(&self) -> ShadowState {
        *self.state.lock().unwrap()
    }

    /// Subscribe to shadow-state changes — this is what a UI should render.
    pub fn state_receiver(&self) -> broadcast::Receiver<ShadowState> {
        self.state_tx.subscribe()
    }

    fn update_state(&self, f: impl FnOnce(&mut ShadowState)) {
        let snapshot = {
            let mut s = self.state.lock().unwrap();
            f(&mut s);
            s.known = true;
            *s
        };
        let _ = self.state_tx.send(snapshot);
    }

    // ── Sending ───────────────────────────────────────────────────────────────

    /// Send one packet, rate-limited to [`MAX_PACKETS_PER_SEC`].
    ///
    /// The lock is held across the pacing sleep so concurrent callers queue up
    /// rather than all firing at once — a [`DeviceGroup`] broadcast relies on
    /// this. It also serialises recovery, so only one reconnect runs at a time.
    ///
    /// A failed write triggers reconnect-and-retry. These controllers drop the
    /// link on their own at the edge of range, and a mode that has been running
    /// for hours should recover from that rather than die.
    pub async fn send(&self, packet: Packet) -> Result<()> {
        let mut last = self.last_send.lock().await;
        let min = Duration::from_millis(MIN_INTERVAL_MS);
        let elapsed = last.elapsed();
        if elapsed < min {
            tokio::time::sleep(min - elapsed).await;
        }

        let first_error = match self.write_once(packet).await {
            Ok(()) => {
                *last = Instant::now();
                self.reconnect.lock().await.consecutive_failures = 0;
                return Ok(());
            }
            Err(e) => e,
        };

        self.recover(first_error).await?;
        let result = self.write_once(packet).await;
        *last = Instant::now();
        match result {
            Ok(()) => {
                self.reconnect.lock().await.consecutive_failures = 0;
                Ok(())
            }
            Err(e) => {
                crate::log!("[ble] write failed again after reconnecting: {e}");
                Err(anyhow!(LINK_LOST))
            }
        }
    }

    async fn write_once(&self, packet: Packet) -> Result<()> {
        self.peripheral
            .write(&self.write_char, packet.bytes(), WriteType::WithoutResponse)
            .await?;
        Ok(())
    }

    /// Try to get the link back, pacing attempts and giving up eventually.
    ///
    /// `cause` is logged rather than shown: platform BLE errors are opaque
    /// codes, and every one of them means the same thing here.
    async fn recover(&self, cause: anyhow::Error) -> Result<()> {
        let mut state = self.reconnect.lock().await;

        if state.consecutive_failures >= RECONNECT_ATTEMPTS {
            return Err(anyhow!(LINK_LOST));
        }

        let since = state.last_attempt.elapsed();
        if since < RECONNECT_INTERVAL {
            tokio::time::sleep(RECONNECT_INTERVAL - since).await;
        }
        state.last_attempt = Instant::now();

        crate::log!(
            "[ble] link to {} dropped ({cause}) — reconnecting, attempt {}/{RECONNECT_ATTEMPTS}",
            self.address(),
            state.consecutive_failures + 1,
        );

        match self.reconnect_once().await {
            Ok(()) => {
                state.consecutive_failures = 0;
                crate::log!("[ble] reconnected.");
                Ok(())
            }
            Err(e) => {
                state.consecutive_failures += 1;
                crate::log!("[ble] reconnect failed: {e}");
                Err(anyhow!(LINK_LOST))
            }
        }
    }

    async fn reconnect_once(&self) -> Result<()> {
        self.peripheral.connect().await?;
        self.peripheral.discover_services().await?;

        // Characteristics are described by UUID, so the cached descriptor stays
        // valid across a reconnect; just confirm it is still there.
        if !self.peripheral.characteristics().contains(&self.write_char) {
            return Err(anyhow!("FFF3 is missing after reconnect"));
        }

        // The strip forgets everything on a power cycle, so restore what we
        // believe it should be showing.
        let s = self.state();
        if s.known {
            let _ = self.write_once(Packet::power(s.power)).await;
            let _ = self.write_once(Packet::brightness(s.brightness)).await;
            match s.hw_mode {
                Some(mode) => {
                    let _ = self.write_once(Packet::speed(s.speed)).await;
                    let _ = self.write_once(Packet::hw_mode(mode)).await;
                }
                None => {
                    let _ = self.write_once(Packet::color(s.r, s.g, s.b)).await;
                }
            }
        }
        Ok(())
    }

    // ── Commands ──────────────────────────────────────────────────────────────

    pub async fn power_on(&self) -> Result<()> {
        self.send(Packet::power_on()).await?;
        self.update_state(|s| s.power = true);
        Ok(())
    }

    pub async fn power_off(&self) -> Result<()> {
        self.send(Packet::power_off()).await?;
        self.update_state(|s| s.power = false);
        Ok(())
    }

    pub async fn set_color(&self, r: u8, g: u8, b: u8) -> Result<()> {
        self.send(Packet::color(r, g, b)).await?;
        self.update_state(|s| {
            s.r = r;
            s.g = g;
            s.b = b;
            // Writing a static colour stops whatever animation was running.
            s.hw_mode = None;
        });
        Ok(())
    }

    /// Colour write tagged as part of a rapid stream (audio, ambilight).
    ///
    /// Skips the shadow-state broadcast — at 20 fps the notification traffic
    /// would swamp any subscriber, and the UI does not want to chase it.
    pub async fn stream_color(&self, r: u8, g: u8, b: u8) -> Result<()> {
        self.send(Packet::color_streaming(r, g, b)).await?;
        if let Ok(mut s) = self.state.lock() {
            s.known = true;
            s.r = r;
            s.g = g;
            s.b = b;
            s.hw_mode = None;
        }
        Ok(())
    }

    pub async fn set_brightness(&self, level: u8) -> Result<()> {
        self.set_brightness_on(level, LightChannel::Default).await
    }

    pub async fn set_brightness_on(&self, level: u8, channel: LightChannel) -> Result<()> {
        self.send(Packet::brightness_on(level, channel)).await?;
        self.update_state(|s| s.brightness = level.min(100));
        Ok(())
    }

    pub async fn set_speed(&self, level: u8) -> Result<()> {
        self.send(Packet::speed(level)).await?;
        self.update_state(|s| s.speed = level.min(100));
        Ok(())
    }

    /// Start a firmware animation. Speed is a separate packet, so it is sent
    /// first — the firmware applies it to whatever animation runs next.
    pub async fn set_hw_mode(&self, mode: HWMode, speed: u8) -> Result<()> {
        self.send(Packet::speed(speed)).await?;
        self.send(Packet::hw_mode(mode)).await?;
        self.update_state(|s| {
            s.speed = speed.min(100);
            s.hw_mode = Some(mode);
        });
        Ok(())
    }

    pub async fn set_cct(&self, warm: u8, cold: u8) -> Result<()> {
        self.send(Packet::cct(warm, cold)).await
    }

    /// Turn the controller's own microphone mode on or off.
    pub async fn set_mic(&self, on: bool) -> Result<()> {
        self.send(Packet::mic_enabled(on)).await
    }

    pub async fn set_mic_sensitivity(&self, sensitivity: u8) -> Result<()> {
        self.send(Packet::mic_sensitivity(sensitivity)).await
    }

    pub async fn set_mic_eq(&self, eq: MicEq) -> Result<()> {
        self.send(Packet::mic_eq(eq)).await
    }

    /// Tell the strip what its driver pins are wired to: `1` red, `2` green,
    /// `3` blue, in pin order. See [`Packet::pin_order`] for the direction.
    pub async fn set_pin_order(&self, pin1: u8, pin2: u8, pin3: u8) -> Result<()> {
        self.send(Packet::pin_order(pin1, pin2, pin3)).await
    }
}

// ── Multi-device group ────────────────────────────────────────────────────────

/// Drive several strips as one.
///
/// Each device keeps its own rate limiter, so a broadcast goes out in parallel
/// without any of them exceeding [`MAX_PACKETS_PER_SEC`].
#[cfg(feature = "ble")]
pub struct DeviceGroup {
    pub devices: Vec<Arc<BLEDOMDevice>>,
}

#[cfg(feature = "ble")]
impl DeviceGroup {
    pub fn new(devices: Vec<Arc<BLEDOMDevice>>) -> Self {
        Self { devices }
    }

    pub fn get(&self, idx: usize) -> Option<&Arc<BLEDOMDevice>> {
        self.devices.get(idx)
    }

    pub fn len(&self) -> usize {
        self.devices.len()
    }

    pub fn is_empty(&self) -> bool {
        self.devices.is_empty()
    }

    /// Send the same packet to every device concurrently.
    ///
    /// One strip failing does not abort the others — a half-applied group
    /// looks worse than a fully-applied one with a warning.
    pub async fn broadcast(&self, packet: Packet) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.send(packet))).await
    }

    pub async fn power_on(&self) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.power_on())).await
    }

    pub async fn power_off(&self) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.power_off())).await
    }

    pub async fn set_color(&self, r: u8, g: u8, b: u8) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.set_color(r, g, b))).await
    }

    pub async fn set_brightness(&self, level: u8) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.set_brightness(level))).await
    }

    pub async fn set_speed(&self, level: u8) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.set_speed(level))).await
    }

    pub async fn set_hw_mode(&self, mode: HWMode, speed: u8) -> Vec<Result<()>> {
        futures::future::join_all(self.devices.iter().map(|d| d.set_hw_mode(mode, speed))).await
    }

    pub async fn disconnect_all(&self) {
        for d in &self.devices {
            let _ = d.disconnect().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A freshly connected strip must not claim to know its own state — the
    /// hardware never reports back, so anything before our first command is a
    /// guess and should say so.
    #[test]
    fn shadow_state_admits_it_knows_nothing_until_told() {
        let s = ShadowState::default();
        assert!(!s.known);
        assert!(s.hw_mode.is_none());
        assert!(s.to_string().contains("unknown"), "got: {s}");

        let s = ShadowState { known: true, power: true, ..Default::default() };
        assert!(s.to_string().contains("ON"), "got: {s}");
    }

    /// Platform BLE errors are opaque codes the user cannot act on, and every
    /// one of them means the same thing here. The message must say what to do,
    /// not what the OS called it.
    #[cfg(feature = "ble")]
    #[test]
    fn the_link_lost_message_is_actionable_and_free_of_error_codes() {
        assert!(!LINK_LOST.contains("HRESULT"));
        assert!(!LINK_LOST.contains("code"));
        assert!(!LINK_LOST.contains("Error {"));
        assert!(LINK_LOST.contains("connect again"), "should say what to do: {LINK_LOST}");
    }

    #[cfg(feature = "ble")]
    #[test]
    fn device_name_matching_accepts_the_units_we_have_seen() {
        // The strip on the bench advertises as ELK-BLEDOB, which the original
        // pattern list missed — it only matched by MAC prefix, by luck.
        assert!(BLEDOMDevice::looks_like_bledom("ELK-BLEDOB", "BE:60:65:00:8E:F4"));
        assert!(BLEDOMDevice::looks_like_bledom("ELK-BLEDOM", "AA:BB:CC:DD:EE:FF"));
        assert!(BLEDOMDevice::looks_like_bledom("", "BE:60:65:11:22:33"));
        assert!(!BLEDOMDevice::looks_like_bledom("JBL GO", "11:22:33:44:55:66"));
    }
}
