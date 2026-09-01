//! BLEDOM / ELK-BLEDOM 9-byte BLE packet protocol.
//!
//! Every command is a fixed 9-byte frame: `7E <cmd> <sub> <d0> <d1> <d2> <d3> <d4> EF`
//!
//! # Provenance
//!
//! These packets are transcribed from the vendor Android app **Lotus Lantern
//! v6.5.08** (`wl.smartled`, internally `com.easylink.colorful`), which ships an
//! unobfuscated `classes.dex` — unlike v6.5.03, which was wrapped in Qihoo 360
//! Jiagu. The byte layouts come from
//! `com.easylink.colorful.service.BluetoothLEService`; the animation table is
//! the `R.array.modes` string array driving the app's mode picker.
//!
//! This supersedes the earlier hand-reversed guesses, which were wrong in two
//! ways: the animation opcodes were off by a variable offset, and the set-mode
//! frame had the wrong command byte and the wrong trailing padding, so the
//! controller silently ignored it.
use serde::{Deserialize, Serialize};

// ── GATT ──────────────────────────────────────────────────────────────────────

pub const SERVICE_UUID_STR: &str = "0000fff0-0000-1000-8000-00805f9b34fb";
pub const WRITE_UUID_STR: &str = "0000fff3-0000-1000-8000-00805f9b34fb";

/// Present on the device and advertised as notify-capable, but this firmware
/// never actually pushes anything to it — the vendor app subscribes to nothing
/// and discards `onCharacteristicChanged`. Reading live state back from the
/// strip is not possible; see [`crate::device::BLEDOMDevice::read_firmware`]
/// for the one thing the controller will tell you about itself.
pub const NOTIFY_UUID_STR: &str = "0000fff4-0000-1000-8000-00805f9b34fb";

/// Advertisement-name fragments seen on this controller family.
pub const DEVICE_NAME_PATTERNS: &[&str] =
    &["BLEDOM", "BLEDOB", "ELK-BLEDOM", "ELK-BLEDOB", "ELK_BLEDOM", "LEDBLE", "ELK-BULB", "MELK"];

/// OUI prefix observed on these controllers. A scan hint, never a filter —
/// plenty of units ship with other prefixes.
pub const KNOWN_MAC_PREFIX_HINT: &str = "BE:60:65";

/// Frame delimiters.
pub const FRAME_HEAD: u8 = 0x7E;
pub const FRAME_TAIL: u8 = 0xEF;

// ── Hardware animations ───────────────────────────────────────────────────────

/// A firmware-resident animation.
///
/// The wire opcode is simply `0x80 + index`, where the index is the animation's
/// position in the vendor app's picker list — so the whole table is the
/// contiguous range `0x80..=0x9C`.
///
/// Note the first seven entries are *static* colours, not animations: the
/// firmware exposes them through the same mechanism.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum HWMode {
    StaticRed = 0x80,
    StaticBlue = 0x81,
    StaticGreen = 0x82,
    StaticCyan = 0x83,
    StaticYellow = 0x84,
    StaticPurple = 0x85,
    StaticWhite = 0x86,
    Jump3Color = 0x87,
    Jump7Color = 0x88,
    CrossFade3Color = 0x89,
    CrossFade7Color = 0x8A,
    FadeRed = 0x8B,
    FadeGreen = 0x8C,
    FadeBlue = 0x8D,
    FadeYellow = 0x8E,
    FadeCyan = 0x8F,
    FadePurple = 0x90,
    FadeWhite = 0x91,
    CrossRedGreen = 0x92,
    CrossRedBlue = 0x93,
    CrossGreenBlue = 0x94,
    Strobe7Color = 0x95,
    StrobeRed = 0x96,
    StrobeGreen = 0x97,
    StrobeBlue = 0x98,
    StrobeYellow = 0x99,
    StrobeCyan = 0x9A,
    StrobePurple = 0x9B,
    StrobeWhite = 0x9C,
}

impl HWMode {
    pub const ALL: [HWMode; 29] = [
        HWMode::StaticRed,
        HWMode::StaticBlue,
        HWMode::StaticGreen,
        HWMode::StaticCyan,
        HWMode::StaticYellow,
        HWMode::StaticPurple,
        HWMode::StaticWhite,
        HWMode::Jump3Color,
        HWMode::Jump7Color,
        HWMode::CrossFade3Color,
        HWMode::CrossFade7Color,
        HWMode::FadeRed,
        HWMode::FadeGreen,
        HWMode::FadeBlue,
        HWMode::FadeYellow,
        HWMode::FadeCyan,
        HWMode::FadePurple,
        HWMode::FadeWhite,
        HWMode::CrossRedGreen,
        HWMode::CrossRedBlue,
        HWMode::CrossGreenBlue,
        HWMode::Strobe7Color,
        HWMode::StrobeRed,
        HWMode::StrobeGreen,
        HWMode::StrobeBlue,
        HWMode::StrobeYellow,
        HWMode::StrobeCyan,
        HWMode::StrobePurple,
        HWMode::StrobeWhite,
    ];

    /// Wire opcode (`0x80 + picker index`).
    #[inline]
    pub fn code(self) -> u8 {
        self as u8
    }

    /// Position in the vendor app's mode list (0-based).
    #[inline]
    pub fn index(self) -> u8 {
        self as u8 - 0x80
    }

    pub fn from_code(code: u8) -> Option<Self> {
        Self::ALL.iter().copied().find(|m| m.code() == code)
    }

    /// Canonical snake_case name, as used by the CLI, config and GUI.
    pub fn name(self) -> &'static str {
        use HWMode::*;
        match self {
            StaticRed => "static_red",
            StaticBlue => "static_blue",
            StaticGreen => "static_green",
            StaticCyan => "static_cyan",
            StaticYellow => "static_yellow",
            StaticPurple => "static_purple",
            StaticWhite => "static_white",
            Jump3Color => "jump_3_color",
            Jump7Color => "jump_7_color",
            CrossFade3Color => "cross_fade_3_color",
            CrossFade7Color => "cross_fade_7_color",
            FadeRed => "fade_red",
            FadeGreen => "fade_green",
            FadeBlue => "fade_blue",
            FadeYellow => "fade_yellow",
            FadeCyan => "fade_cyan",
            FadePurple => "fade_purple",
            FadeWhite => "fade_white",
            CrossRedGreen => "cross_red_green",
            CrossRedBlue => "cross_red_blue",
            CrossGreenBlue => "cross_green_blue",
            Strobe7Color => "strobe_7_color",
            StrobeRed => "strobe_red",
            StrobeGreen => "strobe_green",
            StrobeBlue => "strobe_blue",
            StrobeYellow => "strobe_yellow",
            StrobeCyan => "strobe_cyan",
            StrobePurple => "strobe_purple",
            StrobeWhite => "strobe_white",
        }
    }

    /// Human-readable label, matching the vendor app's wording.
    pub fn label(self) -> &'static str {
        use HWMode::*;
        match self {
            StaticRed => "Static Red",
            StaticBlue => "Static Blue",
            StaticGreen => "Static Green",
            StaticCyan => "Static Cyan",
            StaticYellow => "Static Yellow",
            StaticPurple => "Static Purple",
            StaticWhite => "Static White",
            Jump3Color => "Three Color Jumping Change",
            Jump7Color => "Seven Color Jumping Change",
            CrossFade3Color => "Three Color Cross Fade",
            CrossFade7Color => "Seven Color Cross Fade",
            FadeRed => "Red Gradual Change",
            FadeGreen => "Green Gradual Change",
            FadeBlue => "Blue Gradual Change",
            FadeYellow => "Yellow Gradual Change",
            FadeCyan => "Cyan Gradual Change",
            FadePurple => "Purple Gradual Change",
            FadeWhite => "White Gradual Change",
            CrossRedGreen => "Red Green Cross Fade",
            CrossRedBlue => "Red Blue Cross Fade",
            CrossGreenBlue => "Green Blue Cross Fade",
            Strobe7Color => "Seven Color Strobe Flash",
            StrobeRed => "Red Strobe Flash",
            StrobeGreen => "Green Strobe Flash",
            StrobeBlue => "Blue Strobe Flash",
            StrobeYellow => "Yellow Strobe Flash",
            StrobeCyan => "Cyan Strobe Flash",
            StrobePurple => "Purple Strobe Flash",
            StrobeWhite => "White Strobe Flash",
        }
    }

    /// Parse a mode name. Case-insensitive and punctuation-insensitive, and it
    /// accepts the pre-6.5.08 aliases so old configs and scripts keep working.
    pub fn from_name(s: &str) -> Option<Self> {
        let norm = s.to_ascii_uppercase().replace(['-', ' ', '_'], "");
        if let Some(m) = Self::ALL.iter().copied().find(|m| {
            m.name().to_ascii_uppercase().replace('_', "") == norm
        }) {
            return Some(m);
        }
        // Legacy aliases from the older, incorrect tables.
        Some(match norm.as_str() {
            "FADE7COLOR" | "FADE7" | "GRADIENT7" => Self::CrossFade7Color,
            "JUMP7" => Self::Jump7Color,
            "JUMP3" => Self::Jump3Color,
            "FADE3COLOR" | "FADE3" => Self::CrossFade3Color,
            "STROBE7" => Self::Strobe7Color,
            _ => return None,
        })
    }

    pub fn all_names() -> Vec<&'static str> {
        Self::ALL.iter().map(|m| m.name()).collect()
    }
}

/// Serialised by canonical name, so `config.json` reads the way the CLI and the
/// docs spell it. A derived impl would produce `strobe7_color` for
/// `Strobe7Color`, which nothing else in the project uses.
impl Serialize for HWMode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.name())
    }
}

/// Accepts the canonical name, any case or punctuation, and the legacy aliases
/// — a config written against the old tables should still load.
impl<'de> Deserialize<'de> for HWMode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::from_name(&raw).ok_or_else(|| {
            serde::de::Error::custom(format!(
                "unknown animation '{raw}'. Valid names: {}",
                Self::all_names().join(", ")
            ))
        })
    }
}

// ── Brightness target channel ─────────────────────────────────────────────────

/// Which output the brightness command applies to.
///
/// From `BluetoothUtil.LightMode` in the vendor app. Plain RGB strips only have
/// [`LightChannel::Rgb`]; the others exist for RGBW / RGBCCT / laser-projector
/// units that share this firmware family. The app's own default is `0xFF`,
/// [`LightChannel::Default`], which every unit accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum LightChannel {
    All = 0,
    Rgb = 1,
    White = 2,
    Cct = 3,
    Laser = 4,
    #[default]
    Default = 0xFF,
}

impl LightChannel {
    #[inline]
    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "all" => Self::All,
            "rgb" => Self::Rgb,
            "white" | "w" => Self::White,
            "cct" | "ct" => Self::Cct,
            "laser" => Self::Laser,
            "default" | "auto" => Self::Default,
            _ => return None,
        })
    }
}

/// Equaliser profile for the controller's own microphone.
///
/// From `BluetoothUtil.ExternalMicEqMode`. Shares the set-mode frame shape but
/// selects category `4` instead of `3`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum MicEq {
    #[default]
    Classic = 0,
    Soft = 1,
    Dynamic = 2,
    Disco = 3,
}

impl MicEq {
    #[inline]
    pub fn code(self) -> u8 {
        self as u8
    }

    pub fn from_name(s: &str) -> Option<Self> {
        Some(match s.to_ascii_lowercase().as_str() {
            "classic" => Self::Classic,
            "soft" => Self::Soft,
            "dynamic" => Self::Dynamic,
            "disco" => Self::Disco,
            _ => return None,
        })
    }

    pub const ALL: [MicEq; 4] = [MicEq::Classic, MicEq::Soft, MicEq::Dynamic, MicEq::Disco];
}

// ── Packet ────────────────────────────────────────────────────────────────────

/// Category selector occupying byte 4 of the `7E 05 03 …` frame family.
const CAT_LIGHT_MODE: u8 = 0x03;
const CAT_MIC_EQ: u8 = 0x04;
const CAT_LASER_MODE: u8 = 0x08;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet([u8; 9]);

impl Packet {
    #[inline]
    pub fn bytes(&self) -> &[u8] {
        &self.0
    }

    #[inline]
    pub fn as_array(&self) -> [u8; 9] {
        self.0
    }

    /// Build a custom frame. No validation beyond the length the type enforces.
    pub fn raw(data: [u8; 9]) -> Self {
        Self(data)
    }

    // ── Power ─────────────────────────────────────────────────────────────────

    /// `7E 04 04 <on> 00 <on> FF 00 EF`
    ///
    /// Byte 3 is a channel mask; the vendor app writes `0x01` for a normal
    /// unit and `0xFF` for "INTRO"-branded ones. `0xF0` — used by the older
    /// reverse-engineered docs — also works, all three light everything.
    pub fn power(on: bool) -> Self {
        let v = if on { 0x01 } else { 0x00 };
        Self([FRAME_HEAD, 0x04, 0x04, v, 0x00, v, 0xFF, 0x00, FRAME_TAIL])
    }

    pub fn power_on() -> Self {
        Self::power(true)
    }

    pub fn power_off() -> Self {
        Self::power(false)
    }

    /// Power a specific output channel, for multi-channel units.
    /// `7E 04 04 <mask> <channel> <on> FF 00 EF`
    pub fn power_channel(mask: u8, channel: LightChannel, on: bool) -> Self {
        Self([
            FRAME_HEAD, 0x04, 0x04, mask, channel.code(),
            if on { 1 } else { 0 }, 0xFF, 0x00, FRAME_TAIL,
        ])
    }

    // ── Colour ────────────────────────────────────────────────────────────────

    /// `7E 07 05 03 R G B 10 EF`
    pub fn color(r: u8, g: u8, b: u8) -> Self {
        Self([FRAME_HEAD, 0x07, 0x05, 0x03, r, g, b, 0x10, FRAME_TAIL])
    }

    /// Same colour frame with trailer `0x20` instead of `0x10`.
    ///
    /// The vendor app uses this while streaming music-reactive colour. The
    /// distinction is a hint to the firmware that frames are arriving in a
    /// rapid stream, which keeps it from re-latching internal animation state
    /// on every write.
    pub fn color_streaming(r: u8, g: u8, b: u8) -> Self {
        Self([FRAME_HEAD, 0x07, 0x05, 0x03, r, g, b, 0x20, FRAME_TAIL])
    }

    /// Warm/cold white mix for CCT-capable units. `7E 06 05 02 <warm> <cold> FF 08 EF`
    pub fn cct(warm: u8, cold: u8) -> Self {
        Self([FRAME_HEAD, 0x06, 0x05, 0x02, warm, cold, 0xFF, 0x08, FRAME_TAIL])
    }

    /// Pick one of the firmware's preset single colours by index.
    /// `7E 05 05 01 <index> FF FF 08 EF`
    pub fn single_color(index: u8) -> Self {
        Self([FRAME_HEAD, 0x05, 0x05, 0x01, index, 0xFF, 0xFF, 0x08, FRAME_TAIL])
    }

    // ── Brightness & speed ────────────────────────────────────────────────────

    /// `7E 04 01 <level> <channel> FF FF 00 EF`, level 0–100.
    pub fn brightness_on(level: u8, channel: LightChannel) -> Self {
        Self([
            FRAME_HEAD, 0x04, 0x01, level.min(100), channel.code(),
            0xFF, 0xFF, 0x00, FRAME_TAIL,
        ])
    }

    /// Brightness on the default channel — what a plain RGB strip wants.
    pub fn brightness(level: u8) -> Self {
        Self::brightness_on(level, LightChannel::Default)
    }

    /// Animation speed 0–100. `7E 04 02 <speed> FF FF FF 00 EF`
    pub fn speed(level: u8) -> Self {
        Self([FRAME_HEAD, 0x04, 0x02, level.min(100), 0xFF, 0xFF, 0xFF, 0x00, FRAME_TAIL])
    }

    // ── Animations ────────────────────────────────────────────────────────────

    /// Start a firmware animation. `7E 05 03 <opcode> 03 FF FF 00 EF`
    ///
    /// Speed is *not* carried here — send [`Packet::speed`] separately.
    pub fn hw_mode(mode: HWMode) -> Self {
        Self([
            FRAME_HEAD, 0x05, 0x03, mode.code(), CAT_LIGHT_MODE,
            0xFF, 0xFF, 0x00, FRAME_TAIL,
        ])
    }

    // ── On-board microphone ───────────────────────────────────────────────────

    /// Enable/disable the controller's own mic. `7E 04 07 <on> FF FF FF 00 EF`
    pub fn mic_enabled(on: bool) -> Self {
        Self([
            FRAME_HEAD, 0x04, 0x07, if on { 1 } else { 0 },
            0xFF, 0xFF, 0xFF, 0x00, FRAME_TAIL,
        ])
    }

    /// Mic sensitivity 0–100. `7E 04 06 <sens> FF FF FF 00 EF`
    ///
    /// Note the command byte is `0x06`; older docs claimed `0x05`, which is
    /// actually part of the colour/laser family.
    pub fn mic_sensitivity(sens: u8) -> Self {
        Self([FRAME_HEAD, 0x04, 0x06, sens.min(100), 0xFF, 0xFF, 0xFF, 0x00, FRAME_TAIL])
    }

    /// Mic equaliser profile. `7E 05 03 <0x80+eq> 04 FF FF 00 EF`
    pub fn mic_eq(eq: MicEq) -> Self {
        Self([
            FRAME_HEAD, 0x05, 0x03, 0x80 + eq.code(), CAT_MIC_EQ,
            0xFF, 0xFF, 0x00, FRAME_TAIL,
        ])
    }

    // ── Wiring ────────────────────────────────────────────────────────────────

    /// Tell the controller what its driver pins are wired to.
    /// `7E 06 81 <pin1> <pin2> <pin3> FF 00 EF`
    ///
    /// Argument *n* is the colour pin *n* drives — `1` red, `2` green, `3`
    /// blue — and the factory default is `(1, 2, 3)`. The controller keeps it
    /// in flash, so it outlives both the program and the power.
    ///
    /// The direction is easy to invert: this says "pin 1 is red", not "red
    /// comes out of pin 1". Both readings agree on the factory order and on
    /// any swap of two colours, and disagree on the two rotations — so getting
    /// it backwards looks correct until it meets a strip wired in a cycle.
    /// `PinSequenceActivity` in the vendor app settles it: one indicator per
    /// pin, stored as `rgbTypeInColumn[column] = colour`.
    pub fn pin_order(pin1: u8, pin2: u8, pin3: u8) -> Self {
        Self([
            FRAME_HEAD, 0x06, 0x81, pin1.clamp(1, 3), pin2.clamp(1, 3), pin3.clamp(1, 3),
            0xFF, 0x00, FRAME_TAIL,
        ])
    }

    // ── Laser-projector units ─────────────────────────────────────────────────

    /// `7E 05 05 01 <value> FF FF 10 EF`
    pub fn laser(value: u8) -> Self {
        Self([FRAME_HEAD, 0x05, 0x05, 0x01, value, 0xFF, 0xFF, 0x10, FRAME_TAIL])
    }

    /// `7E 05 03 <mode> 08 FF FF FF EF`
    pub fn laser_mode(mode: u8) -> Self {
        Self([FRAME_HEAD, 0x05, 0x03, mode, CAT_LASER_MODE, 0xFF, 0xFF, 0xFF, FRAME_TAIL])
    }

    /// `7E 04 02 <speed> 04 FF FF FF EF`
    pub fn laser_speed(speed: u8) -> Self {
        Self([FRAME_HEAD, 0x04, 0x02, speed.min(100), 0x04, 0xFF, 0xFF, 0xFF, FRAME_TAIL])
    }

    // ── On-device clock & timers ──────────────────────────────────────────────

    /// Set the controller's clock. `7E 07 83 <h> <m> <s> <weekday-mask> FF EF`
    pub fn system_time(hour: u8, minute: u8, second: u8, weekdays: u8) -> Self {
        Self([
            FRAME_HEAD, 0x07, 0x83, hour, minute, second, weekdays, 0xFF, FRAME_TAIL,
        ])
    }

    /// Program a daily on/off entry.
    /// `7E 08 82 <h> <m> <s> <mode> <weekday-mask> EF`
    ///
    /// `mode` is `1` to switch on at that time and `0` to switch off.
    pub fn timer(hour: u8, minute: u8, second: u8, mode: u8, weekdays: u8) -> Self {
        Self([FRAME_HEAD, 0x08, 0x82, hour, minute, second, mode, weekdays, FRAME_TAIL])
    }

    /// One-shot countdown. `7E 07 76 <t0> <t1> <t2> <mode> FF EF`
    pub fn countdown(seconds: u32, mode: u8) -> Self {
        Self([
            FRAME_HEAD, 0x07, 0x76,
            (seconds & 0xFF) as u8,
            ((seconds >> 8) & 0xFF) as u8,
            ((seconds >> 16) & 0xFF) as u8,
            mode, 0xFF, FRAME_TAIL,
        ])
    }
}

impl std::fmt::Display for Packet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, byte) in self.0.iter().enumerate() {
            if i > 0 {
                write!(f, " ")?;
            }
            write!(f, "{byte:02X}")?;
        }
        Ok(())
    }
}

// ── Colour utilities ──────────────────────────────────────────────────────────

/// HSV → RGB. Inputs 0.0–1.0, output 0–255 per channel.
pub fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h as u32;
    let f = h - i as f32;
    let (s, v) = (s.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    let p = v * (1.0 - s);
    let q = v * (1.0 - f * s);
    let t = v * (1.0 - (1.0 - f) * s);
    let (r, g, b) = match i {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    (
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    )
}

/// RGB → HSV, all outputs 0.0–1.0.
pub fn rgb_to_hsv(r: u8, g: u8, b: u8) -> (f32, f32, f32) {
    let (rf, gf, bf) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
    let max = rf.max(gf).max(bf);
    let min = rf.min(gf).min(bf);
    let delta = max - min;

    let h = if delta < 1e-6 {
        0.0
    } else if max == rf {
        ((gf - bf) / delta).rem_euclid(6.0)
    } else if max == gf {
        (bf - rf) / delta + 2.0
    } else {
        (rf - gf) / delta + 4.0
    } / 6.0;

    let s = if max < 1e-6 { 0.0 } else { delta / max };
    (h.rem_euclid(1.0), s, max)
}

/// Linear interpolation between two colours; `t` is clamped to 0.0–1.0.
pub fn lerp_color(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (lerp(a.0, b.0), lerp(a.1, b.1), lerp(a.2, b.2))
}

/// Colour temperature in Kelvin (~1000–10000) → RGB, Tanner Helland's approximation.
pub fn cct_to_rgb(kelvin: u32) -> (u8, u8, u8) {
    let temp = kelvin as f32 / 100.0;
    let r: f32 = if temp <= 66.0 {
        255.0
    } else {
        (329.698_727 * (temp - 60.0).powf(-0.133_204_759)).clamp(0.0, 255.0)
    };
    let g: f32 = if temp <= 66.0 {
        (99.470_802 * temp.ln() - 161.119_568).clamp(0.0, 255.0)
    } else {
        (288.122_169 * (temp - 60.0).powf(-0.075_514_849)).clamp(0.0, 255.0)
    };
    let b: f32 = if temp >= 66.0 {
        255.0
    } else if temp <= 19.0 {
        0.0
    } else {
        (138.517_731 * (temp - 10.0).ln() - 305.044_793).clamp(0.0, 255.0)
    };
    (r as u8, g as u8, b as u8)
}

/// Scale a colour by a 0–100 brightness without touching the strip's own
/// brightness register — useful when an animation needs per-frame dimming but
/// the brightness command would cost a second packet.
pub fn scale_color(c: (u8, u8, u8), percent: u8) -> (u8, u8, u8) {
    let k = percent.min(100) as f32 / 100.0;
    (
        (c.0 as f32 * k).round() as u8,
        (c.1 as f32 * k).round() as u8,
        (c.2 as f32 * k).round() as u8,
    )
}

/// Parse `#RRGGBB`, `RRGGBB`, `#RGB` or `RGB`.
pub fn parse_hex_color(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    match h.len() {
        6 => Some((
            u8::from_str_radix(&h[0..2], 16).ok()?,
            u8::from_str_radix(&h[2..4], 16).ok()?,
            u8::from_str_radix(&h[4..6], 16).ok()?,
        )),
        3 => {
            let d = |i: usize| {
                let v = u8::from_str_radix(&h[i..i + 1], 16).ok()?;
                Some(v * 17)
            };
            Some((d(0)?, d(1)?, d(2)?))
        }
        _ => None,
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame that is not exactly `7E … EF` is dropped by the controller
    /// without any error, so this invariant is the cheapest bug net we have.
    #[test]
    fn every_packet_is_a_well_formed_frame() {
        let mut packets = vec![
            Packet::power_on(),
            Packet::power_off(),
            Packet::power_channel(0xE0, LightChannel::Rgb, true),
            Packet::color(1, 2, 3),
            Packet::color_streaming(1, 2, 3),
            Packet::cct(40, 60),
            Packet::single_color(2),
            Packet::brightness(50),
            Packet::brightness_on(50, LightChannel::Rgb),
            Packet::speed(50),
            Packet::mic_enabled(true),
            Packet::mic_sensitivity(70),
            Packet::pin_order(1, 2, 3),
            Packet::laser(5),
            Packet::laser_mode(1),
            Packet::laser_speed(50),
            Packet::system_time(12, 30, 0, 0x7F),
            Packet::timer(23, 0, 0, 0, 0x7F),
            Packet::countdown(3600, 1),
        ];
        packets.extend(HWMode::ALL.iter().map(|m| Packet::hw_mode(*m)));
        packets.extend(MicEq::ALL.iter().map(|e| Packet::mic_eq(*e)));

        for p in packets {
            let b = p.bytes();
            assert_eq!(b.len(), 9, "{p}");
            assert_eq!(b[0], FRAME_HEAD, "bad head: {p}");
            assert_eq!(b[8], FRAME_TAIL, "bad tail: {p}");
        }
    }

    /// Byte-for-byte against `BluetoothLEService` in Lotus Lantern 6.5.08.
    /// If one of these changes, the strip stops responding — pin them down.
    #[test]
    fn packets_match_the_vendor_app() {
        assert_eq!(Packet::power_on().bytes(),  &[0x7E, 0x04, 0x04, 0x01, 0x00, 0x01, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::power_off().bytes(), &[0x7E, 0x04, 0x04, 0x00, 0x00, 0x00, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::color(0xAA, 0xBB, 0xCC).bytes(), &[0x7E, 0x07, 0x05, 0x03, 0xAA, 0xBB, 0xCC, 0x10, 0xEF]);
        assert_eq!(Packet::color_streaming(0xAA, 0xBB, 0xCC).bytes(), &[0x7E, 0x07, 0x05, 0x03, 0xAA, 0xBB, 0xCC, 0x20, 0xEF]);
        assert_eq!(Packet::brightness(100).bytes(), &[0x7E, 0x04, 0x01, 100, 0xFF, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::brightness_on(50, LightChannel::Rgb).bytes(), &[0x7E, 0x04, 0x01, 50, 0x01, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::speed(80).bytes(), &[0x7E, 0x04, 0x02, 80, 0xFF, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::cct(30, 70).bytes(), &[0x7E, 0x06, 0x05, 0x02, 30, 70, 0xFF, 0x08, 0xEF]);
        assert_eq!(Packet::mic_enabled(true).bytes(), &[0x7E, 0x04, 0x07, 0x01, 0xFF, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::mic_sensitivity(60).bytes(), &[0x7E, 0x04, 0x06, 60, 0xFF, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::mic_eq(MicEq::Disco).bytes(), &[0x7E, 0x05, 0x03, 0x83, 0x04, 0xFF, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::pin_order(1, 2, 3).bytes(), &[0x7E, 0x06, 0x81, 1, 2, 3, 0xFF, 0x00, 0xEF]);
        // A rotation — pin 1 blue, pin 2 red, pin 3 green — which is where an
        // inverted reading of this command would finally show itself.
        assert_eq!(Packet::pin_order(3, 1, 2).bytes(), &[0x7E, 0x06, 0x81, 3, 1, 2, 0xFF, 0x00, 0xEF]);
        assert_eq!(Packet::single_color(4).bytes(), &[0x7E, 0x05, 0x05, 0x01, 4, 0xFF, 0xFF, 0x08, 0xEF]);
    }

    /// The bug that made hardware modes silently do nothing in every earlier
    /// version: command byte must be 0x05 and the padding must be FF FF 00.
    #[test]
    fn hw_mode_frame_has_the_shape_the_firmware_accepts() {
        assert_eq!(
            Packet::hw_mode(HWMode::Strobe7Color).bytes(),
            &[0x7E, 0x05, 0x03, 0x95, 0x03, 0xFF, 0xFF, 0x00, 0xEF]
        );
        assert_eq!(
            Packet::hw_mode(HWMode::CrossFade7Color).bytes(),
            &[0x7E, 0x05, 0x03, 0x8A, 0x03, 0xFF, 0xFF, 0x00, 0xEF]
        );
    }

    /// Opcodes are the picker index plus 0x80, with no gaps.
    #[test]
    fn opcodes_are_contiguous_from_0x80() {
        for (i, m) in HWMode::ALL.iter().enumerate() {
            assert_eq!(m.code(), 0x80 + i as u8, "{} is out of order", m.name());
            assert_eq!(m.index(), i as u8);
            assert_eq!(HWMode::from_code(m.code()), Some(*m));
        }
        assert_eq!(HWMode::ALL.first().unwrap().code(), 0x80);
        assert_eq!(HWMode::ALL.last().unwrap().code(), 0x9C);
        assert_eq!(HWMode::from_code(0x7F), None);
        assert_eq!(HWMode::from_code(0x9D), None);
    }

    /// config.json spells animations the way the CLI and docs do. A derived
    /// serde impl would write `strobe7_color`, which nothing else accepts, so
    /// a config round-trip would break on the names users actually type.
    #[test]
    fn modes_serialise_by_their_canonical_name() {
        for mode in HWMode::ALL {
            let json = serde_json::to_string(&mode).expect("serialize");
            assert_eq!(json, format!("\"{}\"", mode.name()));
            let back: HWMode = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, mode);
        }
    }

    #[test]
    fn deserialising_accepts_aliases_and_rejects_nonsense() {
        assert_eq!(serde_json::from_str::<HWMode>("\"FADE_7_COLOR\"").unwrap(), HWMode::CrossFade7Color);
        assert_eq!(serde_json::from_str::<HWMode>("\"strobe-7-color\"").unwrap(), HWMode::Strobe7Color);
        let err = serde_json::from_str::<HWMode>("\"nope\"").unwrap_err().to_string();
        assert!(err.contains("unknown animation"), "unhelpful error: {err}");
        assert!(err.contains("strobe_7_color"), "should list the alternatives: {err}");
    }

    #[test]
    fn mode_names_are_unique_and_round_trip() {
        let mut seen = std::collections::HashSet::new();
        for m in HWMode::ALL {
            assert!(seen.insert(m.name()), "duplicate name {}", m.name());
            assert_eq!(HWMode::from_name(m.name()), Some(m));
            assert_eq!(HWMode::from_name(&m.name().to_uppercase()), Some(m));
            assert_eq!(HWMode::from_name(&m.name().replace('_', "-")), Some(m));
        }
        assert_eq!(HWMode::from_name("nonsense"), None);
    }

    /// Configs and scripts written against the old (wrong) tables used these
    /// names; they must keep resolving to the nearest real animation.
    #[test]
    fn legacy_mode_aliases_still_resolve() {
        assert_eq!(HWMode::from_name("fade_7_color"), Some(HWMode::CrossFade7Color));
        assert_eq!(HWMode::from_name("FADE_7_COLOR"), Some(HWMode::CrossFade7Color));
        assert_eq!(HWMode::from_name("strobe7"), Some(HWMode::Strobe7Color));
        assert_eq!(HWMode::from_name("jump7"), Some(HWMode::Jump7Color));
    }

    #[test]
    fn levels_are_clamped() {
        assert_eq!(Packet::brightness(255).bytes()[3], 100);
        assert_eq!(Packet::speed(255).bytes()[3], 100);
        assert_eq!(Packet::mic_sensitivity(200).bytes()[3], 100);
        assert_eq!(Packet::pin_order(0, 9, 2).bytes()[3], 1);
        assert_eq!(Packet::pin_order(0, 9, 2).bytes()[4], 3);
    }

    #[test]
    fn hsv_round_trips_through_rgb() {
        for (r, g, b) in [(255, 0, 0), (0, 255, 0), (0, 0, 255), (255, 128, 0), (10, 20, 30), (0, 0, 0)] {
            let (h, s, v) = rgb_to_hsv(r, g, b);
            let (r2, g2, b2) = hsv_to_rgb(h, s, v);
            let d = |a: u8, b: u8| (a as i16 - b as i16).abs();
            assert!(d(r, r2) <= 1 && d(g, g2) <= 1 && d(b, b2) <= 1, "{r},{g},{b} -> {r2},{g2},{b2}");
        }
    }

    #[test]
    fn lerp_hits_both_endpoints_and_clamps() {
        let (a, b) = ((0, 50, 100), (200, 150, 0));
        assert_eq!(lerp_color(a, b, 0.0), a);
        assert_eq!(lerp_color(a, b, 1.0), b);
        assert_eq!(lerp_color(a, b, -5.0), a);
        assert_eq!(lerp_color(a, b, 5.0), b);
    }

    #[test]
    fn cct_runs_warm_to_cool() {
        let (wr, _, wb) = cct_to_rgb(2000);
        let (cr, _, cb) = cct_to_rgb(9000);
        assert!(wr > wb, "2000K should be red-dominant");
        assert!(cb >= cr, "9000K should be blue-dominant");
    }

    #[test]
    fn hex_colors_parse_in_every_accepted_spelling() {
        assert_eq!(parse_hex_color("#FF8000"), Some((255, 128, 0)));
        assert_eq!(parse_hex_color("ff8000"), Some((255, 128, 0)));
        assert_eq!(parse_hex_color("#f80"), Some((255, 136, 0)));
        assert_eq!(parse_hex_color("zzz"), None);
        assert_eq!(parse_hex_color("#12345"), None);
    }

    #[test]
    fn scale_color_dims_proportionally() {
        assert_eq!(scale_color((200, 100, 50), 100), (200, 100, 50));
        assert_eq!(scale_color((200, 100, 50), 50), (100, 50, 25));
        assert_eq!(scale_color((200, 100, 50), 0), (0, 0, 0));
    }
}
