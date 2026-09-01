//! Persistent configuration (`config.json`).
//!
//! Every mode's tunables live here, so behaviour can be changed without
//! touching code or passing a wall of CLI flags. Anything omitted from the file
//! falls back to the `Default` impl, so a partial config is always valid.
use std::collections::HashMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::protocol::{HWMode, MicEq};

// ── Root ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub device: DeviceConfig,
    pub defaults: DefaultsConfig,
    pub modes: ModesConfig,
    pub scenes: HashMap<String, SceneConfig>,
    pub schedule: ScheduleConfig,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            device: DeviceConfig::default(),
            defaults: DefaultsConfig::default(),
            modes: ModesConfig::default(),
            scenes: default_scenes(),
            schedule: ScheduleConfig::default(),
        }
    }
}

// ── Device ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceConfig {
    /// MAC address, or a fragment of the advertised name. Empty = auto-discover
    /// the strongest BLEDOM-like device in range.
    pub mac: String,
    pub scan_timeout_secs: f32,
    pub reconnect_attempts: u32,
    /// Extra strips to drive in lockstep with the primary one.
    pub group: Vec<String>,
    /// What each driver pin is wired to, in pin order: `1` red, `2` green,
    /// `3` blue. `[1, 2, 3]` is the factory wiring; a strip whose colours come
    /// out wrong wants whichever of the six permutations describes it. `null`
    /// leaves whatever the controller already has alone, which matters because
    /// it remembers and never reports back.
    pub pin_order: Option<[u8; 3]>,
}

impl Default for DeviceConfig {
    fn default() -> Self {
        Self {
            mac: String::new(),
            scan_timeout_secs: 6.0,
            reconnect_attempts: 3,
            group: Vec::new(),
            pin_order: None,
        }
    }
}

// ── Defaults ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DefaultsConfig {
    pub brightness: u8,
    pub speed: u8,
    pub color: [u8; 3],
    pub mode: String,
    /// Turn the strip off when a mode is stopped with Ctrl-C.
    pub power_off_on_exit: bool,
}

impl Default for DefaultsConfig {
    fn default() -> Self {
        Self {
            brightness: 80,
            speed: 50,
            color: [255, 100, 30],
            mode: "pulse".into(),
            power_off_on_exit: true,
        }
    }
}

// ── Per-mode tunables ─────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ModesConfig {
    pub pulse: PulseCfg,
    pub rainbow: CycleCfg,
    pub wave: WaveCfg,
    pub fire: FireCfg,
    pub meteor: MeteorCfg,
    pub comet: CometCfg,
    pub sunrise: RampCfg,
    pub sunset: RampCfg,
    pub sleep_timer: RampCfg,
    pub cct: CctCfg,
    pub alarm: AlarmCfg,
    pub notification: AlarmCfg,
    pub audio: AudioCfg,
    pub music: MusicCfg,
    pub ambient: AmbientCfg,
    pub system: SystemCfg,
    pub hardware: HardwareCfg,
    pub mic_hardware: MicCfg,
    pub sequence: SequenceCfg,
    pub appwatch: AppWatchCfg,
    pub game: GameCfg,
    pub video: VideoCfg,
}

impl Default for ModesConfig {
    fn default() -> Self {
        Self {
            pulse: PulseCfg::default(),
            rainbow: CycleCfg::default(),
            wave: WaveCfg::default(),
            fire: FireCfg::default(),
            meteor: MeteorCfg::default(),
            comet: CometCfg::default(),
            sunrise: RampCfg::sunrise(),
            sunset: RampCfg::sunset(),
            sleep_timer: RampCfg::sleep_timer(),
            cct: CctCfg::default(),
            alarm: AlarmCfg::default(),
            notification: AlarmCfg::notification(),
            audio: AudioCfg::default(),
            music: MusicCfg::default(),
            ambient: AmbientCfg::default(),
            system: SystemCfg::default(),
            hardware: HardwareCfg::default(),
            mic_hardware: MicCfg::default(),
            sequence: SequenceCfg::default(),
            appwatch: AppWatchCfg::default(),
            game: GameCfg::default(),
            video: VideoCfg::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PulseCfg {
    pub color: [u8; 3],
    pub period_secs: f32,
    pub min_brightness: u8,
    pub max_brightness: u8,
    pub fps: u8,
}
impl Default for PulseCfg {
    fn default() -> Self {
        Self { color: [255, 100, 30], period_secs: 3.0, min_brightness: 5, max_brightness: 100, fps: 20 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CycleCfg {
    pub cycle_secs: f32,
    pub saturation: f32,
    pub value: f32,
    pub fps: u8,
}
impl Default for CycleCfg {
    fn default() -> Self {
        Self { cycle_secs: 10.0, saturation: 1.0, value: 1.0, fps: 20 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WaveCfg {
    pub cycle_secs: f32,
    pub saturation: f32,
    pub value: f32,
    pub fps: u8,
    /// Hue span the wave sweeps across, in turns (0.0–1.0). 0.15 is a gentle
    /// oscillation around one colour; 1.0 is a full rainbow.
    pub hue_span: f32,
    /// Centre of that span, in turns.
    pub hue_center: f32,
}
impl Default for WaveCfg {
    fn default() -> Self {
        Self { cycle_secs: 5.0, saturation: 1.0, value: 1.0, fps: 20, hue_span: 0.15, hue_center: 0.6 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FireCfg {
    pub fps: u8,
    pub intensity: f32,
    /// Coolest and hottest ember colours the flicker interpolates between.
    pub cool_color: [u8; 3],
    pub hot_color: [u8; 3],
}
impl Default for FireCfg {
    fn default() -> Self {
        Self { fps: 15, intensity: 0.85, cool_color: [120, 20, 0], hot_color: [255, 170, 40] }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MeteorCfg {
    pub color: [u8; 3],
    pub fps: u8,
    pub period_secs: f32,
}
impl Default for MeteorCfg {
    fn default() -> Self {
        Self { color: [200, 150, 255], fps: 20, period_secs: 2.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CometCfg {
    pub color: [u8; 3],
    pub fps: u8,
    pub period_secs: f32,
}
impl Default for CometCfg {
    fn default() -> Self {
        Self { color: [100, 200, 255], fps: 20, period_secs: 3.0 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RampCfg {
    pub duration_secs: u32,
    pub fps: u8,
}
impl Default for RampCfg {
    fn default() -> Self {
        Self::sunrise()
    }
}

impl RampCfg {
    /// Twenty minutes, the length of a slow natural dawn.
    fn sunrise() -> Self {
        Self { duration_secs: 1200, fps: 2 }
    }
    /// Ten minutes — a sunset that outlasts the mood it is setting is a chore.
    fn sunset() -> Self {
        Self { duration_secs: 600, fps: 2 }
    }
    /// Half an hour, long enough to fall asleep under.
    fn sleep_timer() -> Self {
        Self { duration_secs: 1800, fps: 1 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CctCfg {
    pub kelvin: u32,
    pub brightness: u8,
}
impl Default for CctCfg {
    fn default() -> Self {
        Self { kelvin: 4000, brightness: 80 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AlarmCfg {
    pub color: [u8; 3],
    pub flash_count: u32,
    pub flash_ms: u64,
    /// Restore the previous colour after flashing.
    pub restore: bool,
}
impl Default for AlarmCfg {
    fn default() -> Self {
        Self { color: [255, 200, 50], flash_count: 6, flash_ms: 250, restore: true }
    }
}

impl AlarmCfg {
    /// A notification should be noticed and then get out of the way, so it is
    /// shorter and quicker than an alarm.
    fn notification() -> Self {
        Self { color: [255, 230, 0], flash_count: 3, flash_ms: 160, restore: true }
    }
}

/// Where audio-reactive modes listen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AudioSource {
    /// Whatever the OS is playing. Real WASAPI loopback on Windows when built
    /// with the `loopback` feature; elsewhere, a monitor/"Stereo Mix" input.
    #[default]
    Loopback,
    Microphone,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioCfg {
    pub source: AudioSource,
    pub sensitivity: f32,
    pub fps: u8,
    pub low_color: [u8; 3],
    pub mid_color: [u8; 3],
    pub high_color: [u8; 3],
    /// Band edges in Hz: bass is `[0]..[1]`, mid `[1]..[2]`, treble `[2]..[3]`.
    pub bands_hz: [f32; 4],
    /// 0.0 = no smoothing (twitchy), 0.9 = heavy smoothing (laggy).
    pub smoothing: f32,
    /// Below this normalised level the strip goes dark instead of showing noise.
    pub noise_floor: f32,
}
impl Default for AudioCfg {
    fn default() -> Self {
        Self {
            source: AudioSource::Loopback,
            sensitivity: 1.0,
            fps: 20,
            low_color: [255, 0, 0],
            mid_color: [0, 255, 0],
            high_color: [0, 100, 255],
            bands_hz: [20.0, 250.0, 4000.0, 16000.0],
            smoothing: 0.45,
            noise_floor: 0.02,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MusicCfg {
    pub source: AudioSource,
    pub sensitivity: f32,
    pub fps: u8,
    pub beat_color: [u8; 3],
    pub idle_color: [u8; 3],
    /// Energy must exceed the running average by this factor to count as a beat.
    pub beat_threshold: f32,
    /// Minimum gap between beats, so one kick is not counted several times.
    pub min_beat_gap_ms: u64,
    /// How quickly a beat flash decays back to the idle colour.
    pub decay: f32,
    /// Bass band the beat detector watches.
    pub beat_band_hz: [f32; 2],
    /// Step the hue on every beat instead of using a fixed beat colour.
    pub rainbow_beats: bool,
}
impl Default for MusicCfg {
    fn default() -> Self {
        Self {
            source: AudioSource::Loopback,
            sensitivity: 1.2,
            fps: 20,
            beat_color: [255, 220, 0],
            idle_color: [50, 0, 120],
            beat_threshold: 1.35,
            min_beat_gap_ms: 120,
            decay: 0.82,
            beat_band_hz: [40.0, 200.0],
            rainbow_beats: false,
        }
    }
}

/// Which part of the screen the ambilight averages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AmbientRegion {
    #[default]
    Edges,
    Center,
    Full,
    Top,
    Bottom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AmbientCfg {
    pub fps: u8,
    pub region: AmbientRegion,
    pub saturation_boost: f32,
    pub value_boost: f32,
    /// 0.0 = instant and jittery, 0.9 = slow and calm.
    pub smoothing: f32,
    /// Which display to sample. `null` = primary.
    pub monitor: Option<usize>,
    /// Sample every Nth pixel. Higher is cheaper and barely changes the average.
    pub sample_step: u32,
    /// Below this average brightness, treat the screen as black and dim the
    /// strip rather than amplifying sensor noise into a colour.
    pub black_threshold: u8,
}
impl Default for AmbientCfg {
    fn default() -> Self {
        Self {
            fps: 15,
            region: AmbientRegion::Edges,
            saturation_boost: 1.4,
            value_boost: 1.0,
            smoothing: 0.6,
            monitor: None,
            sample_step: 4,
            black_threshold: 8,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SysMetric {
    #[default]
    Cpu,
    Ram,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemCfg {
    pub metric: SysMetric,
    pub fps: u8,
    pub low_color: [u8; 3],
    pub high_color: [u8; 3],
}
impl Default for SystemCfg {
    fn default() -> Self {
        Self { metric: SysMetric::Cpu, fps: 2, low_color: [0, 200, 0], high_color: [255, 0, 0] }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct HardwareCfg {
    pub mode: HWMode,
    pub speed: u8,
}
impl Default for HardwareCfg {
    fn default() -> Self {
        Self { mode: HWMode::CrossFade7Color, speed: 50 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MicCfg {
    pub sensitivity: u8,
    pub eq: MicEq,
}
impl Default for MicCfg {
    fn default() -> Self {
        Self { sensitivity: 70, eq: MicEq::Classic }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SequenceCfg {
    pub loop_forever: bool,
    pub steps: Vec<SequenceStepCfg>,
}
impl Default for SequenceCfg {
    fn default() -> Self {
        Self {
            loop_forever: true,
            steps: vec![
                SequenceStepCfg { duration_secs: 1.0, color: Some([255, 0, 0]), ..Default::default() },
                SequenceStepCfg { duration_secs: 1.0, color: Some([0, 255, 0]), ..Default::default() },
                SequenceStepCfg { duration_secs: 1.0, color: Some([0, 0, 255]), ..Default::default() },
            ],
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SequenceStepCfg {
    pub duration_secs: f32,
    pub color: Option<[u8; 3]>,
    pub brightness: Option<u8>,
    pub hw_mode: Option<HWMode>,
    pub speed: Option<u8>,
    /// Raw 9-byte frame, for anything this config does not model.
    pub raw: Option<[u8; 9]>,
    pub off: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppWatchCfg {
    pub check_ms: u64,
    pub default_color: [u8; 3],
    pub rules: Vec<AppWatchRuleCfg>,
}
impl Default for AppWatchCfg {
    fn default() -> Self {
        let rule = |p: &str, c: [u8; 3]| AppWatchRuleCfg {
            process: p.into(), color: c, brightness: None,
        };
        Self {
            check_ms: 1000,
            default_color: [80, 80, 80],
            rules: vec![
                rule("telegram", [0, 136, 212]),
                rule("discord", [114, 137, 218]),
                rule("spotify", [29, 185, 84]),
                rule("chrome", [66, 133, 244]),
                rule("firefox", [255, 100, 0]),
                rule("code", [0, 188, 242]),
                rule("steam", [60, 80, 110]),
                rule("vlc", [255, 165, 0]),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppWatchRuleCfg {
    /// Case-insensitive substring of the foreground process name.
    pub process: String,
    pub color: [u8; 3],
    pub brightness: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GameCfg {
    pub keywords: Vec<String>,
    pub check_secs: f32,
    /// Mode to run while a game is detected.
    pub mode: String,
    /// Mode to fall back to when no game is running. Empty = leave the strip
    /// as it was.
    pub idle_mode: String,
}
impl Default for GameCfg {
    fn default() -> Self {
        Self {
            keywords: [
                "csgo", "cs2", "valorant", "minecraft", "fortnite", "overwatch",
                "dota2", "cyberpunk2077", "witcher3", "gta5", "rdr2", "deadlock",
                "baldursgate3", "eldenring", "helldivers",
            ].iter().map(|s| s.to_string()).collect(),
            check_secs: 5.0,
            mode: "rainbow".into(),
            idle_mode: String::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoCfg {
    pub players: Vec<String>,
    pub check_secs: f32,
    /// Mode to run while a video player is in the foreground.
    pub mode: String,
    pub idle_mode: String,
}
impl Default for VideoCfg {
    fn default() -> Self {
        Self {
            players: [
                "vlc", "mpv", "mpc-hc64", "mpc-hc", "wmplayer", "potplayermini64",
                "potplayermini", "kodi", "plex", "netflix",
            ].iter().map(|s| s.to_string()).collect(),
            check_secs: 5.0,
            mode: "ambient".into(),
            idle_mode: String::new(),
        }
    }
}

// ── Scenes ────────────────────────────────────────────────────────────────────

/// A named preset.
///
/// `mode` accepts any mode name, including firmware animations
/// (`strobe_7_color`, `fade_purple`, …) — there is no separate "hardware" flag
/// to keep in sync.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SceneConfig {
    pub brightness: Option<u8>,
    pub color: Option<[u8; 3]>,
    pub mode: Option<String>,
    pub speed: Option<u8>,
    pub period_secs: Option<f32>,
}

fn default_scenes() -> HashMap<String, SceneConfig> {
    let scene = |brightness, color, mode: &str, speed, period| {
        (
            mode.to_string(),
            SceneConfig { brightness, color, mode: Some(mode.into()), speed, period_secs: period },
        )
    };
    let mut m = HashMap::new();
    let mut add = |name: &str, s: SceneConfig| {
        m.insert(name.to_string(), s);
    };
    add("movie", SceneConfig { brightness: Some(25), color: Some([255, 130, 50]), mode: Some("static".into()), ..Default::default() });
    add("party", SceneConfig { brightness: Some(100), mode: Some("strobe_7_color".into()), speed: Some(85), ..Default::default() });
    add("romance", SceneConfig { brightness: Some(45), color: Some([200, 20, 80]), mode: Some("pulse".into()), period_secs: Some(5.0), ..Default::default() });
    add("relax", SceneConfig { brightness: Some(55), mode: Some("fade_purple".into()), speed: Some(20), ..Default::default() });
    add("focus", SceneConfig { brightness: Some(100), color: Some([210, 230, 255]), mode: Some("static".into()), ..Default::default() });
    add("gaming", SceneConfig { brightness: Some(100), mode: Some("rainbow".into()), period_secs: Some(3.0), ..Default::default() });
    add("chill", SceneConfig { brightness: Some(60), color: Some([30, 80, 200]), mode: Some("pulse".into()), period_secs: Some(6.0), ..Default::default() });
    add("reading", SceneConfig { brightness: Some(90), mode: Some("cct".into()), ..Default::default() });
    let _ = scene;
    m
}

// ── Schedule ──────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ScheduleConfig {
    pub enabled: bool,
    pub entries: Vec<ScheduleEntry>,
}

/// One time-of-day action.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleEntry {
    /// `"HH:MM"`, 24-hour, local time.
    pub time: String,
    /// `on` · `off` · `scene:<name>` · `mode:<name>` · `color:<#rrggbb>` ·
    /// `brightness:<0-100>`
    pub action: String,
}

impl ScheduleEntry {
    /// Parse `time` into minutes past midnight.
    pub fn minutes(&self) -> Option<u32> {
        let (h, m) = self.time.trim().split_once(':')?;
        let h: u32 = h.trim().parse().ok()?;
        let m: u32 = m.trim().parse().ok()?;
        (h < 24 && m < 60).then_some(h * 60 + m)
    }
}

// ── I/O ───────────────────────────────────────────────────────────────────────

impl Config {
    /// `config.json` beside the running binary, falling back to the working
    /// directory when the executable path is not knowable.
    pub fn default_path() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("config.json")))
            .unwrap_or_else(|| PathBuf::from("config.json"))
    }

    /// Load, or return defaults if the file does not exist.
    ///
    /// A malformed file is an error rather than a silent fallback — quietly
    /// ignoring a typo'd config is how people lose an afternoon.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        serde_json::from_str(&text)
            .with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = serde_json::to_string_pretty(self)?;
        std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }

    pub fn save_default(path: &Path) -> Result<()> {
        Self::default().save(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_round_trips_through_json() {
        let cfg = Config::default();
        let json = serde_json::to_string_pretty(&cfg).expect("serialize");
        let back: Config = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.defaults.brightness, cfg.defaults.brightness);
        assert_eq!(back.scenes.len(), cfg.scenes.len());
        assert_eq!(back.modes.hardware.mode, cfg.modes.hardware.mode);
    }

    /// A config file that only sets one field must keep every other default —
    /// this is what `#[serde(default)]` on each struct buys us.
    #[test]
    fn partial_config_keeps_all_other_defaults() {
        let cfg: Config = serde_json::from_str(r#"{"device":{"mac":"AA:BB:CC:DD:EE:FF"}}"#)
            .expect("partial config should parse");
        assert_eq!(cfg.device.mac, "AA:BB:CC:DD:EE:FF");
        assert_eq!(cfg.device.scan_timeout_secs, 6.0);
        assert_eq!(cfg.defaults.brightness, 80);
        assert!(!cfg.scenes.is_empty());
        assert_eq!(cfg.modes.pulse.period_secs, 3.0);
    }

    #[test]
    fn malformed_config_is_reported_not_swallowed() {
        let dir = std::env::temp_dir().join("lotus_led_cfg_test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("bad.json");
        std::fs::write(&path, "{ this is not json").unwrap();
        assert!(Config::load(&path).is_err());
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn missing_config_yields_defaults() {
        let path = std::env::temp_dir().join("lotus_led_definitely_absent.json");
        std::fs::remove_file(&path).ok();
        let cfg = Config::load(&path).expect("missing file is not an error");
        assert_eq!(cfg.defaults.mode, "pulse");
    }

    #[test]
    fn schedule_times_parse_and_reject_nonsense() {
        let e = |t: &str| ScheduleEntry { time: t.into(), action: "on".into() };
        assert_eq!(e("07:00").minutes(), Some(420));
        assert_eq!(e("23:59").minutes(), Some(1439));
        assert_eq!(e("00:00").minutes(), Some(0));
        assert_eq!(e("24:00").minutes(), None);
        assert_eq!(e("12:60").minutes(), None);
        assert_eq!(e("noon").minutes(), None);
    }

    /// Scenes name firmware animations directly, with no separate hw flag —
    /// the split is what made the GUI play the wrong animation before.
    #[test]
    fn hardware_scenes_resolve_through_the_normal_mode_name() {
        let cfg = Config::default();
        let party = cfg.scenes.get("party").expect("party scene");
        let name = party.mode.as_deref().expect("party has a mode");
        assert_eq!(HWMode::from_name(name), Some(HWMode::Strobe7Color));
    }
}
