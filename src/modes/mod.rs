//! Modes: what the strip is doing right now.
//!
//! A mode is an async loop that reads a cancellation flag and writes colours.
//! Modes never own the connection and never decide when to stop — the caller
//! does both, which is what lets the CLI, the GUI and the scheduler all drive
//! the same code.
//!
//! Because a strip shows exactly one colour at a time (it is not addressable),
//! every "animation" here is a colour sequence over time, not over space.
pub mod hardware;
pub mod software;

#[cfg(feature = "audio")]
pub mod audio;
#[cfg(feature = "ambient")]
pub mod ambient;
#[cfg(feature = "system")]
pub mod system_mon;

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

use anyhow::Result;
use futures::future::LocalBoxFuture;
use serde::{Deserialize, Serialize};

use crate::config::{AmbientRegion, AudioSource, Config, SysMetric};
use crate::protocol::{HWMode, MicEq};

#[cfg(feature = "ble")]
use crate::device::BLEDOMDevice;

// ── Mode description ──────────────────────────────────────────────────────────

/// A fully-resolved mode, ready to run. Defaults come from [`Config`]; the CLI
/// and GUI layer their own overrides on top.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ModeConfig {
    Static { color: [u8; 3] },
    Pulse { color: [u8; 3], period_secs: f32, min_bright: u8, max_bright: u8, fps: u8 },
    Rainbow { cycle_secs: f32, saturation: f32, value: f32, fps: u8 },
    Wave { cycle_secs: f32, saturation: f32, value: f32, fps: u8, hue_span: f32, hue_center: f32 },
    Fire { fps: u8, intensity: f32, cool: [u8; 3], hot: [u8; 3] },
    Meteor { color: [u8; 3], fps: u8, period_secs: f32 },
    Comet { color: [u8; 3], fps: u8, period_secs: f32 },

    Sunrise { duration_secs: u32, fps: u8 },
    Sunset { duration_secs: u32, fps: u8 },
    SleepTimer { duration_secs: u32, fps: u8 },
    Cct { kelvin: u32, brightness: u8 },
    Alarm { color: [u8; 3], flash_count: u32, flash_ms: u64, restore: bool },
    Notification { color: [u8; 3], flash_count: u32, flash_ms: u64, restore: bool },

    /// Hand the animation to the strip's own firmware.
    Hardware { mode: HWMode, speed: u8, brightness: Option<u8> },
    /// Hand control to the strip's own microphone.
    MicHardware { sensitivity: u8, eq: MicEq },

    Audio {
        source: AudioSource, sensitivity: f32, fps: u8,
        low: [u8; 3], mid: [u8; 3], high: [u8; 3],
        bands_hz: [f32; 4], smoothing: f32, noise_floor: f32,
    },
    Music {
        source: AudioSource, sensitivity: f32, fps: u8,
        beat: [u8; 3], idle: [u8; 3],
        beat_threshold: f32, min_beat_gap_ms: u64, decay: f32,
        beat_band_hz: [f32; 2], rainbow_beats: bool,
    },
    Ambient {
        fps: u8, region: AmbientRegion, saturation_boost: f32, value_boost: f32,
        smoothing: f32, monitor: Option<usize>, sample_step: u32, black_threshold: u8,
    },
    SysMonitor { metric: SysMetric, fps: u8, low: [u8; 3], high: [u8; 3] },

    Sequence { steps: Vec<SequenceStep>, loop_forever: bool },
    AppWatch { rules: Vec<AppWatchRule>, default_color: [u8; 3], check_ms: u64 },

    /// Watch for game processes and switch modes when one appears.
    Game { keywords: Vec<String>, check_secs: f32, mode: String, idle_mode: String },
    /// Same, for video players.
    Video { players: Vec<String>, check_secs: f32, mode: String, idle_mode: String },
    /// Run actions at times of day.
    Schedule { entries: Vec<ScheduleAction> },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SequenceStep {
    pub duration_secs: f32,
    pub color: Option<[u8; 3]>,
    pub brightness: Option<u8>,
    pub hw_mode: Option<HWMode>,
    pub speed: Option<u8>,
    pub raw: Option<[u8; 9]>,
    pub off: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppWatchRule {
    pub process: String,
    pub color: [u8; 3],
    pub brightness: Option<u8>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleAction {
    /// Minutes past local midnight.
    pub at_minute: u32,
    pub action: String,
}

// ── Building a mode from a name ───────────────────────────────────────────────

impl ModeConfig {
    pub fn pulse_default() -> Self {
        Self::from_name("pulse", &Config::default()).expect("pulse is a known mode")
    }

    pub fn rainbow_default() -> Self {
        Self::from_name("rainbow", &Config::default()).expect("rainbow is a known mode")
    }

    /// Every mode name the CLI, GUI and scenes accept, in display order.
    ///
    /// Firmware animation names ([`HWMode::all_names`]) are also valid and are
    /// not repeated here.
    pub const NAMES: &'static [&'static str] = &[
        "static", "pulse", "rainbow", "wave", "fire", "meteor", "comet",
        "sunrise", "sunset", "sleep_timer", "cct", "alarm", "notify",
        "hardware", "mic_hw",
        "audio", "music", "ambient", "system",
        "sequence", "appwatch", "game", "video", "schedule",
    ];

    /// Resolve a mode name against the config.
    ///
    /// Accepts software mode names, aliases, and any firmware animation name.
    pub fn from_name(name: &str, cfg: &Config) -> Option<Self> {
        // A firmware animation named directly.
        if let Some(hw) = HWMode::from_name(name) {
            return Some(Self::Hardware {
                mode: hw,
                speed: cfg.modes.hardware.speed,
                brightness: None,
            });
        }

        let m = &cfg.modes;
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "static" | "solid" | "color" => Self::Static { color: cfg.defaults.color },
            "pulse" | "breathe" => {
                let c = &m.pulse;
                Self::Pulse {
                    color: c.color,
                    period_secs: c.period_secs,
                    min_bright: c.min_brightness,
                    max_bright: c.max_brightness,
                    fps: c.fps,
                }
            }
            "rainbow" => {
                let c = &m.rainbow;
                Self::Rainbow { cycle_secs: c.cycle_secs, saturation: c.saturation, value: c.value, fps: c.fps }
            }
            "wave" => {
                let c = &m.wave;
                Self::Wave {
                    cycle_secs: c.cycle_secs, saturation: c.saturation, value: c.value,
                    fps: c.fps, hue_span: c.hue_span, hue_center: c.hue_center,
                }
            }
            "fire" => {
                let c = &m.fire;
                Self::Fire { fps: c.fps, intensity: c.intensity, cool: c.cool_color, hot: c.hot_color }
            }
            "meteor" => {
                let c = &m.meteor;
                Self::Meteor { color: c.color, fps: c.fps, period_secs: c.period_secs }
            }
            "comet" => {
                let c = &m.comet;
                Self::Comet { color: c.color, fps: c.fps, period_secs: c.period_secs }
            }
            "sunrise" | "wake" | "wakeup" => {
                Self::Sunrise { duration_secs: m.sunrise.duration_secs, fps: m.sunrise.fps }
            }
            "sunset" => Self::Sunset { duration_secs: m.sunset.duration_secs, fps: m.sunset.fps },
            "sleep" | "sleep_timer" => {
                Self::SleepTimer { duration_secs: m.sleep_timer.duration_secs, fps: m.sleep_timer.fps }
            }
            "cct" | "white" | "daylight" => Self::Cct { kelvin: m.cct.kelvin, brightness: m.cct.brightness },
            "alarm" => {
                let c = &m.alarm;
                Self::Alarm { color: c.color, flash_count: c.flash_count, flash_ms: c.flash_ms, restore: c.restore }
            }
            "notify" | "notification" => {
                let c = &m.notification;
                Self::Notification { color: c.color, flash_count: c.flash_count, flash_ms: c.flash_ms, restore: c.restore }
            }
            "hw" | "hardware" => Self::Hardware {
                mode: m.hardware.mode, speed: m.hardware.speed, brightness: None,
            },
            "mic_hw" | "mic" => Self::MicHardware {
                sensitivity: m.mic_hardware.sensitivity, eq: m.mic_hardware.eq,
            },
            "audio" | "spectrum" => {
                let c = &m.audio;
                Self::Audio {
                    source: c.source, sensitivity: c.sensitivity, fps: c.fps,
                    low: c.low_color, mid: c.mid_color, high: c.high_color,
                    bands_hz: c.bands_hz, smoothing: c.smoothing, noise_floor: c.noise_floor,
                }
            }
            "music" | "beat" => {
                let c = &m.music;
                Self::Music {
                    source: c.source, sensitivity: c.sensitivity, fps: c.fps,
                    beat: c.beat_color, idle: c.idle_color,
                    beat_threshold: c.beat_threshold, min_beat_gap_ms: c.min_beat_gap_ms,
                    decay: c.decay, beat_band_hz: c.beat_band_hz, rainbow_beats: c.rainbow_beats,
                }
            }
            "ambient" | "ambilight" | "screen" => {
                let c = &m.ambient;
                Self::Ambient {
                    fps: c.fps, region: c.region, saturation_boost: c.saturation_boost,
                    value_boost: c.value_boost, smoothing: c.smoothing, monitor: c.monitor,
                    sample_step: c.sample_step, black_threshold: c.black_threshold,
                }
            }
            "system" | "cpu" | "ram" => {
                let c = &m.system;
                let metric = if name.eq_ignore_ascii_case("ram") { SysMetric::Ram } else { c.metric };
                Self::SysMonitor { metric, fps: c.fps, low: c.low_color, high: c.high_color }
            }
            "sequence" => Self::Sequence {
                steps: m.sequence.steps.iter().map(|s| SequenceStep {
                    duration_secs: s.duration_secs,
                    color: s.color,
                    brightness: s.brightness,
                    hw_mode: s.hw_mode,
                    speed: s.speed,
                    raw: s.raw,
                    off: s.off,
                }).collect(),
                loop_forever: m.sequence.loop_forever,
            },
            "appwatch" | "app_watch" => Self::AppWatch {
                rules: m.appwatch.rules.iter().map(|r| AppWatchRule {
                    process: r.process.clone(), color: r.color, brightness: r.brightness,
                }).collect(),
                default_color: m.appwatch.default_color,
                check_ms: m.appwatch.check_ms,
            },
            "game" => Self::Game {
                keywords: m.game.keywords.clone(),
                check_secs: m.game.check_secs,
                mode: m.game.mode.clone(),
                idle_mode: m.game.idle_mode.clone(),
            },
            "video" | "movie" => Self::Video {
                players: m.video.players.clone(),
                check_secs: m.video.check_secs,
                mode: m.video.mode.clone(),
                idle_mode: m.video.idle_mode.clone(),
            },
            "schedule" => Self::Schedule {
                entries: cfg.schedule.entries.iter().filter_map(|e| {
                    Some(ScheduleAction { at_minute: e.minutes()?, action: e.action.clone() })
                }).collect(),
            },
            _ => return None,
        })
    }

    /// Short description for `led modes` and the GUI.
    pub fn describe(name: &str) -> &'static str {
        match name {
            "static" => "Solid colour",
            "pulse" => "Breathing brightness",
            "rainbow" => "Full-spectrum hue cycle",
            "wave" => "Gentle hue oscillation",
            "fire" => "Warm flicker",
            "meteor" => "Bright streak, slow decay",
            "comet" => "Sparkling sweep",
            "sunrise" => "Slow warm-up to daylight",
            "sunset" => "Slow fade to dark",
            "sleep_timer" => "Dim to off over a set time",
            "cct" => "White at a colour temperature",
            "alarm" => "Insistent flashing",
            "notify" => "Brief flash, then restore",
            "hardware" => "Firmware animation (runs without the PC)",
            "mic_hw" => "Strip's own microphone (runs without the PC)",
            "audio" => "Spectrum → colour",
            "music" => "Beat detection",
            "ambient" => "Match the screen (Ambilight)",
            "system" => "CPU/RAM load heatmap",
            "sequence" => "Scripted colour steps",
            "appwatch" => "Colour follows the foreground app",
            "game" => "Auto-switch when a game runs",
            "video" => "Auto-switch when a video player runs",
            "schedule" => "Time-of-day actions",
            _ => "Firmware animation",
        }
    }

    /// Apply named overrides on top of a resolved mode.
    ///
    /// Patching goes through the mode's own JSON representation rather than a
    /// match arm per variant: the CLI, the GUI and the FFI all want to tweak
    /// "fps" or "period" without any of them knowing which fields a given
    /// variant happens to have, and a match would need updating in three
    /// places every time a mode gains a knob.
    ///
    /// Each override lists candidate field names; the first one the variant
    /// actually has wins. An override that matches nothing is reported, so a
    /// typo'd flag says so instead of being silently dropped.
    pub fn with_overrides(
        self,
        overrides: &[(&[&str], serde_json::Value)],
    ) -> (Self, Vec<String>) {
        let mut value = match serde_json::to_value(&self) {
            Ok(v) => v,
            Err(_) => return (self, Vec::new()),
        };
        let mut ignored = Vec::new();
        {
            let Some(obj) = value.as_object_mut() else {
                return (self, Vec::new());
            };
            for (keys, new_value) in overrides {
                match keys.iter().find(|k| obj.contains_key(**k)) {
                    Some(k) => {
                        obj.insert((*k).to_string(), new_value.clone());
                    }
                    None => ignored.push(keys[0].to_string()),
                }
            }
        }
        match serde_json::from_value(value) {
            Ok(patched) => (patched, ignored),
            // A type mismatch (e.g. a string where a number belongs) leaves the
            // mode untouched rather than failing the whole command.
            Err(e) => {
                ignored.push(format!("(rejected: {e})"));
                (self, ignored)
            }
        }
    }

    /// Whether this mode needs a feature that may not be compiled in.
    pub fn required_feature(&self) -> Option<&'static str> {
        match self {
            Self::Audio { .. } | Self::Music { .. } => (!cfg!(feature = "audio")).then_some("audio"),
            Self::Ambient { .. } => (!cfg!(feature = "ambient")).then_some("ambient"),
            Self::SysMonitor { .. } => (!cfg!(feature = "system")).then_some("system"),
            Self::AppWatch { .. } | Self::Game { .. } | Self::Video { .. } => {
                (!cfg!(feature = "system")).then_some("system")
            }
            _ => None,
        }
    }
}

// ── Runner ────────────────────────────────────────────────────────────────────

/// Run `mode` until `running` goes false.
///
/// Returns a boxed future because modes can nest — `game`, `video` and
/// `schedule` all start other modes. It is a *local* box: audio capture handles
/// are `!Send`, so the whole tree must stay on one thread inside a `LocalSet`.
#[cfg(feature = "ble")]
pub fn run_mode(
    mode: ModeConfig,
    device: Arc<BLEDOMDevice>,
    running: Arc<AtomicBool>,
) -> LocalBoxFuture<'static, Result<()>> {
    Box::pin(async move {
        if let Some(feat) = mode.required_feature() {
            anyhow::bail!(
                "This build has no '{feat}' support. Rebuild with --features {feat} \
                 (or --features full) to use this mode."
            );
        }
        dispatch(mode, device, running).await
    })
}

#[cfg(feature = "ble")]
async fn dispatch(
    mode: ModeConfig,
    device: Arc<BLEDOMDevice>,
    running: Arc<AtomicBool>,
) -> Result<()> {
    use ModeConfig::*;
    let d = device.as_ref();
    let r = running.as_ref();

    match mode {
        Static { color } => software::run_static(d, color[0], color[1], color[2]).await,
        Pulse { color, period_secs, min_bright, max_bright, fps } =>
            software::run_pulse(d, color[0], color[1], color[2], period_secs, min_bright, max_bright, fps, r).await,
        Rainbow { cycle_secs, saturation, value, fps } =>
            software::run_rainbow(d, cycle_secs, saturation, value, fps, r).await,
        Wave { cycle_secs, saturation, value, fps, hue_span, hue_center } =>
            software::run_wave(d, cycle_secs, saturation, value, fps, hue_span, hue_center, r).await,
        Fire { fps, intensity, cool, hot } => software::run_fire(d, fps, intensity, cool, hot, r).await,
        Meteor { color, fps, period_secs } => software::run_meteor(d, color, fps, period_secs, r).await,
        Comet { color, fps, period_secs } => software::run_comet(d, color, fps, period_secs, r).await,

        Sunrise { duration_secs, fps } => software::run_sunrise(d, duration_secs, fps, r).await,
        Sunset { duration_secs, fps } => software::run_sunset(d, duration_secs, fps, r).await,
        SleepTimer { duration_secs, fps } => software::run_sleep_timer(d, duration_secs, fps, r).await,
        Cct { kelvin, brightness } => software::run_cct(d, kelvin, brightness).await,
        Alarm { color, flash_count, flash_ms, restore } |
        Notification { color, flash_count, flash_ms, restore } =>
            software::run_flash(d, color, flash_count, flash_ms, restore, r).await,

        Hardware { mode, speed, brightness } => hardware::run_hw(d, mode, speed, brightness).await,
        MicHardware { sensitivity, eq } => hardware::run_mic(d, sensitivity, eq).await,

        #[cfg(feature = "audio")]
        Audio { source, sensitivity, fps, low, mid, high, bands_hz, smoothing, noise_floor } =>
            audio::run_audio(d, source, sensitivity, fps, low, mid, high, bands_hz, smoothing, noise_floor, r).await,
        #[cfg(feature = "audio")]
        Music { source, sensitivity, fps, beat, idle, beat_threshold, min_beat_gap_ms, decay, beat_band_hz, rainbow_beats } =>
            audio::run_music(d, source, sensitivity, fps, beat, idle, beat_threshold, min_beat_gap_ms, decay, beat_band_hz, rainbow_beats, r).await,
        #[cfg(feature = "ambient")]
        Ambient { fps, region, saturation_boost, value_boost, smoothing, monitor, sample_step, black_threshold } =>
            ambient::run_ambient(d, fps, region, saturation_boost, value_boost, smoothing, monitor, sample_step, black_threshold, r).await,
        #[cfg(feature = "system")]
        SysMonitor { metric, fps, low, high } => system_mon::run_system(d, metric, fps, low, high, r).await,

        Sequence { steps, loop_forever } => run_sequence(d, &steps, loop_forever, r).await,
        AppWatch { rules, default_color, check_ms } =>
            run_appwatch(d, &rules, default_color, check_ms, r).await,
        Game { keywords, check_secs, mode, idle_mode } =>
            run_watcher(device.clone(), running.clone(), keywords, check_secs, mode, idle_mode, false).await,
        Video { players, check_secs, mode, idle_mode } =>
            run_watcher(device.clone(), running.clone(), players, check_secs, mode, idle_mode, true).await,
        Schedule { entries } => run_schedule(device.clone(), running.clone(), entries).await,

        // Feature-gated arms above are compiled out; `required_feature` has
        // already produced a helpful error before we get here.
        #[allow(unreachable_patterns)]
        other => anyhow::bail!("Mode {other:?} is not available in this build"),
    }
}

// ── Sleep that stays responsive to cancellation ───────────────────────────────

/// Sleep up to `secs`, waking early if `running` is cleared.
///
/// A mode that sleeps 30 s in one call takes 30 s to react to Ctrl-C; polling
/// keeps stop latency at 50 ms without busy-waiting.
pub async fn cancellable_sleep(secs: f32, running: &AtomicBool) -> bool {
    use tokio::time::{sleep, Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs_f32(secs.max(0.0));
    while running.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            return true;
        }
        sleep((deadline - now).min(Duration::from_millis(50))).await;
    }
    false
}

// ── Sequence ──────────────────────────────────────────────────────────────────

#[cfg(feature = "ble")]
async fn run_sequence(
    device: &BLEDOMDevice,
    steps: &[SequenceStep],
    loop_forever: bool,
    running: &AtomicBool,
) -> Result<()> {
    use crate::protocol::Packet;

    if steps.is_empty() {
        anyhow::bail!("Sequence has no steps — add some under modes.sequence.steps in config.json");
    }

    loop {
        for step in steps {
            if !running.load(Ordering::Relaxed) {
                return Ok(());
            }
            if step.off {
                device.power_off().await?;
            } else if step.color.is_some() || step.hw_mode.is_some() {
                device.power_on().await?;
            }
            if let Some(b) = step.brightness {
                device.set_brightness(b).await?;
            }
            if let Some([r, g, b]) = step.color {
                device.set_color(r, g, b).await?;
            }
            if let Some(hw) = step.hw_mode {
                device.set_hw_mode(hw, step.speed.unwrap_or(50)).await?;
            } else if let Some(s) = step.speed {
                device.set_speed(s).await?;
            }
            if let Some(raw) = step.raw {
                device.send(Packet::raw(raw)).await?;
            }
            if !cancellable_sleep(step.duration_secs, running).await {
                return Ok(());
            }
        }
        if !loop_forever {
            return Ok(());
        }
    }
}

// ── Foreground-app colouring ──────────────────────────────────────────────────

#[cfg(feature = "ble")]
async fn run_appwatch(
    device: &BLEDOMDevice,
    rules: &[AppWatchRule],
    default_color: [u8; 3],
    check_ms: u64,
    running: &AtomicBool,
) -> Result<()> {
    let mut last = String::new();
    while running.load(Ordering::Relaxed) {
        let proc_name = foreground_process();
        if proc_name != last {
            last.clone_from(&proc_name);
            let lower = proc_name.to_ascii_lowercase();
            let hit = rules.iter().find(|r| lower.contains(&r.process.to_ascii_lowercase()));
            let color = hit.map(|r| r.color).unwrap_or(default_color);
            if let Some(b) = hit.and_then(|r| r.brightness) {
                device.set_brightness(b).await?;
            }
            device.set_color(color[0], color[1], color[2]).await?;
        }
        if !cancellable_sleep(check_ms.max(100) as f32 / 1000.0, running).await {
            break;
        }
    }
    Ok(())
}

// ── Process watchers (game / video) ───────────────────────────────────────────

/// Run `active_mode` while a matching process exists, `idle_mode` otherwise.
///
/// `foreground_only` distinguishes the two uses: a game counts if it is running
/// at all, a video player only counts while you are actually looking at it.
#[cfg(feature = "ble")]
async fn run_watcher(
    device: Arc<BLEDOMDevice>,
    running: Arc<AtomicBool>,
    keywords: Vec<String>,
    check_secs: f32,
    active_mode: String,
    idle_mode: String,
    foreground_only: bool,
) -> Result<()> {
    let cfg = Config::default();
    let mut child: Option<(Arc<AtomicBool>, bool)> = None;

    let stop_child = |child: &mut Option<(Arc<AtomicBool>, bool)>| {
        if let Some((flag, _)) = child.take() {
            flag.store(false, Ordering::Relaxed);
        }
    };

    while running.load(Ordering::Relaxed) {
        let active = if foreground_only {
            let fg = foreground_process().to_ascii_lowercase();
            !fg.is_empty() && keywords.iter().any(|k| fg.contains(&k.to_ascii_lowercase()))
        } else {
            any_process_matches(&keywords)
        };

        let need_restart = match &child {
            Some((_, was_active)) => *was_active != active,
            None => true,
        };

        if need_restart {
            stop_child(&mut child);
            let name = if active { &active_mode } else { &idle_mode };
            if !name.is_empty() {
                if let Some(mc) = ModeConfig::from_name(name, &cfg) {
                    let flag = Arc::new(AtomicBool::new(true));
                    child = Some((flag.clone(), active));
                    let fut = run_mode(mc, device.clone(), flag);
                    tokio::task::spawn_local(async move {
                        if let Err(e) = fut.await {
                            eprintln!("[watcher] nested mode failed: {e}");
                        }
                    });
                } else {
                    eprintln!("[watcher] unknown mode '{name}' — check config.json");
                    child = Some((Arc::new(AtomicBool::new(false)), active));
                }
            } else {
                child = Some((Arc::new(AtomicBool::new(false)), active));
            }
        }

        if !cancellable_sleep(check_secs.max(1.0), &running).await {
            break;
        }
    }

    stop_child(&mut child);
    Ok(())
}

// ── Schedule ──────────────────────────────────────────────────────────────────

/// Fire time-of-day actions, and apply whichever entry is already in effect on
/// startup so the strip is correct immediately rather than at the next entry.
#[cfg(feature = "ble")]
async fn run_schedule(
    device: Arc<BLEDOMDevice>,
    running: Arc<AtomicBool>,
    mut entries: Vec<ScheduleAction>,
) -> Result<()> {
    use chrono::{Local, Timelike};

    if entries.is_empty() {
        anyhow::bail!("Schedule is empty — add entries under schedule.entries in config.json");
    }
    entries.sort_by_key(|e| e.at_minute);

    let cfg = Config::default();
    let mut child: Option<Arc<AtomicBool>> = None;
    let now_minute = || {
        let t = Local::now();
        t.hour() * 60 + t.minute()
    };

    // The entry in effect right now is the latest one at or before now,
    // wrapping to the last entry of the day before midnight.
    let start = now_minute();
    let current = entries.iter().rev().find(|e| e.at_minute <= start).or(entries.last());
    if let Some(e) = current {
        apply_schedule_action(&device, &cfg, &e.action, &mut child).await;
    }

    let mut last_minute = start;
    while running.load(Ordering::Relaxed) {
        if !cancellable_sleep(20.0, &running).await {
            break;
        }
        let minute = now_minute();
        if minute == last_minute {
            continue;
        }
        // Catch every entry in (last_minute, minute], handling midnight wrap.
        let fired: Vec<&ScheduleAction> = entries
            .iter()
            .filter(|e| {
                if last_minute < minute {
                    e.at_minute > last_minute && e.at_minute <= minute
                } else {
                    e.at_minute > last_minute || e.at_minute <= minute
                }
            })
            .collect();
        for e in fired {
            apply_schedule_action(&device, &cfg, &e.action, &mut child).await;
        }
        last_minute = minute;
    }

    if let Some(flag) = child {
        flag.store(false, Ordering::Relaxed);
    }
    Ok(())
}

#[cfg(feature = "ble")]
async fn apply_schedule_action(
    device: &Arc<BLEDOMDevice>,
    cfg: &Config,
    action: &str,
    child: &mut Option<Arc<AtomicBool>>,
) {
    if let Some(flag) = child.take() {
        flag.store(false, Ordering::Relaxed);
    }

    let (verb, arg) = action.split_once(':').unwrap_or((action, ""));
    let result = match verb.trim() {
        "on" => device.power_on().await,
        "off" => device.power_off().await,
        "brightness" => match arg.trim().parse::<u8>() {
            Ok(v) => device.set_brightness(v).await,
            Err(_) => Err(anyhow::anyhow!("brightness needs a number, got '{arg}'")),
        },
        "color" => match crate::protocol::parse_hex_color(arg) {
            Some((r, g, b)) => device.power_on().await.and(device.set_color(r, g, b).await),
            None => Err(anyhow::anyhow!("color needs a hex value, got '{arg}'")),
        },
        "scene" | "mode" => {
            let name = if verb.trim() == "scene" {
                match cfg.scenes.get(arg.trim()).and_then(|s| s.mode.clone()) {
                    Some(n) => n,
                    None => {
                        eprintln!("[schedule] unknown scene '{arg}'");
                        return;
                    }
                }
            } else {
                arg.trim().to_string()
            };
            match ModeConfig::from_name(&name, cfg) {
                Some(mc) => {
                    let _ = device.power_on().await;
                    let flag = Arc::new(AtomicBool::new(true));
                    *child = Some(flag.clone());
                    let fut = run_mode(mc, device.clone(), flag);
                    tokio::task::spawn_local(async move {
                        if let Err(e) = fut.await {
                            eprintln!("[schedule] mode failed: {e}");
                        }
                    });
                    Ok(())
                }
                None => Err(anyhow::anyhow!("unknown mode '{name}'")),
            }
        }
        other => Err(anyhow::anyhow!("unknown schedule action '{other}'")),
    };

    if let Err(e) = result {
        eprintln!("[schedule] {e}");
    }
}

// ── Process inspection ────────────────────────────────────────────────────────

/// Name of the process owning the foreground window, or empty when unknown.
pub fn foreground_process() -> String {
    #[cfg(all(target_os = "windows", feature = "system"))]
    {
        use sysinfo::{ProcessesToUpdate, System};

        unsafe extern "system" {
            fn GetForegroundWindow() -> *mut std::ffi::c_void;
            fn GetWindowThreadProcessId(hwnd: *mut std::ffi::c_void, pid: *mut u32) -> u32;
        }
        let pid = unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_null() {
                return String::new();
            }
            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            pid
        };
        if pid == 0 {
            return String::new();
        }
        let mut sys = System::new();
        let target = sysinfo::Pid::from(pid as usize);
        sys.refresh_processes(ProcessesToUpdate::Some(&[target]), true);
        sys.process(target)
            .map(|p| p.name().to_string_lossy().into_owned())
            .unwrap_or_default()
    }
    #[cfg(not(all(target_os = "windows", feature = "system")))]
    {
        String::new()
    }
}

/// Whether any running process name contains one of `keywords`.
pub fn any_process_matches(keywords: &[String]) -> bool {
    #[cfg(feature = "system")]
    {
        use sysinfo::{ProcessesToUpdate, System};
        let mut sys = System::new();
        sys.refresh_processes(ProcessesToUpdate::All, true);
        let lowered: Vec<String> = keywords.iter().map(|k| k.to_ascii_lowercase()).collect();
        sys.processes().values().any(|p| {
            let name = p.name().to_string_lossy().to_ascii_lowercase();
            lowered.iter().any(|k| name.contains(k.as_str()))
        })
    }
    #[cfg(not(feature = "system"))]
    {
        let _ = keywords;
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every name we advertise must actually resolve — a name in the list that
    /// `from_name` rejects is a runtime "Unknown mode" the user hits blind.
    #[test]
    fn every_advertised_name_resolves() {
        let cfg = Config::default();
        for name in ModeConfig::NAMES {
            assert!(
                ModeConfig::from_name(name, &cfg).is_some(),
                "advertised mode '{name}' does not resolve"
            );
        }
        for name in HWMode::all_names() {
            assert!(
                ModeConfig::from_name(name, &cfg).is_some(),
                "firmware mode '{name}' does not resolve"
            );
        }
    }

    #[test]
    fn unknown_modes_are_rejected() {
        assert!(ModeConfig::from_name("definitely-not-a-mode", &Config::default()).is_none());
    }

    /// Scene modes are just mode names, so every default scene must resolve.
    #[test]
    fn every_default_scene_names_a_real_mode() {
        let cfg = Config::default();
        for (name, scene) in &cfg.scenes {
            let mode = scene.mode.as_deref().unwrap_or("static");
            assert!(
                ModeConfig::from_name(mode, &cfg).is_some(),
                "scene '{name}' names unknown mode '{mode}'"
            );
        }
    }

    #[test]
    fn config_values_actually_reach_the_mode() {
        let mut cfg = Config::default();
        cfg.modes.pulse.period_secs = 42.0;
        cfg.modes.pulse.color = [1, 2, 3];
        match ModeConfig::from_name("pulse", &cfg) {
            Some(ModeConfig::Pulse { period_secs, color, .. }) => {
                assert_eq!(period_secs, 42.0);
                assert_eq!(color, [1, 2, 3]);
            }
            other => panic!("expected Pulse, got {other:?}"),
        }
    }

    #[test]
    fn firmware_animation_names_become_hardware_modes() {
        let cfg = Config::default();
        match ModeConfig::from_name("strobe_7_color", &cfg) {
            Some(ModeConfig::Hardware { mode, .. }) => assert_eq!(mode, HWMode::Strobe7Color),
            other => panic!("expected Hardware, got {other:?}"),
        }
    }

    #[test]
    fn ram_alias_selects_the_ram_metric() {
        let cfg = Config::default();
        match ModeConfig::from_name("ram", &cfg) {
            Some(ModeConfig::SysMonitor { metric, .. }) => assert_eq!(metric, SysMetric::Ram),
            other => panic!("expected SysMonitor, got {other:?}"),
        }
    }

    #[test]
    fn overrides_patch_only_fields_the_mode_has() {
        let cfg = Config::default();
        let mc = ModeConfig::from_name("rainbow", &cfg).unwrap();
        let (patched, ignored) = mc.with_overrides(&[
            (&["cycle_secs", "period_secs"], serde_json::json!(2.5)),
            (&["fps"], serde_json::json!(12)),
        ]);
        match patched {
            ModeConfig::Rainbow { cycle_secs, fps, .. } => {
                assert_eq!(cycle_secs, 2.5);
                assert_eq!(fps, 12);
            }
            other => panic!("expected Rainbow, got {other:?}"),
        }
        assert!(ignored.is_empty(), "nothing should be ignored: {ignored:?}");
    }

    /// The same flag has different field names across modes; the first
    /// candidate that exists must win.
    #[test]
    fn override_candidates_fall_through_to_the_right_field() {
        let cfg = Config::default();
        let (patched, ignored) = ModeConfig::from_name("pulse", &cfg)
            .unwrap()
            .with_overrides(&[(&["cycle_secs", "period_secs"], serde_json::json!(9.0))]);
        match patched {
            ModeConfig::Pulse { period_secs, .. } => assert_eq!(period_secs, 9.0),
            other => panic!("expected Pulse, got {other:?}"),
        }
        assert!(ignored.is_empty());
    }

    /// A flag that means nothing for this mode must be reported, not silently
    /// swallowed — otherwise `--temp` on `rainbow` looks like it worked.
    #[test]
    fn irrelevant_overrides_are_reported() {
        let cfg = Config::default();
        let (_, ignored) = ModeConfig::from_name("rainbow", &cfg)
            .unwrap()
            .with_overrides(&[(&["kelvin"], serde_json::json!(4000))]);
        assert_eq!(ignored, vec!["kelvin".to_string()]);
    }

    #[test]
    fn color_overrides_work_across_differently_shaped_modes() {
        let cfg = Config::default();
        for name in ["static", "pulse", "meteor", "comet"] {
            let (patched, ignored) = ModeConfig::from_name(name, &cfg)
                .unwrap()
                .with_overrides(&[(&["color"], serde_json::json!([1, 2, 3]))]);
            assert!(ignored.is_empty(), "{name}: {ignored:?}");
            let json = serde_json::to_value(&patched).unwrap();
            assert_eq!(json["color"], serde_json::json!([1, 2, 3]), "{name}");
        }
    }

    #[test]
    fn describe_covers_every_advertised_name() {
        for name in ModeConfig::NAMES {
            assert_ne!(
                ModeConfig::describe(name), "Firmware animation",
                "'{name}' has no description of its own"
            );
        }
    }
}
