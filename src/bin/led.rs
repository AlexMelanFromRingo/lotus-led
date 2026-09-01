//! `led` — command-line control for BLEDOM / ELK-BLEDOM strips.
//!
//! Cross-build for Windows from Linux/WSL2:
//! `cargo build --release --target x86_64-pc-windows-gnu --features full`
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use anyhow::{anyhow, Result};
use clap::{Args as ClapArgs, Parser, Subcommand};

use lotus_led::modes::run_mode;
use lotus_led::{
    parse_hex_color, BLEDOMDevice, Config, DeviceGroup, HWMode, LightChannel, MicEq, ModeConfig,
    Packet,
};

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Parser)]
#[command(
    name = "led",
    version,
    about = "Control BLEDOM / ELK-BLEDOM / Lotus Lantern LED strips",
    long_about = None,
)]
struct Cli {
    /// Device MAC or name fragment (overrides config.json)
    #[arg(long, global = true)]
    mac: Option<String>,

    /// Path to config.json
    #[arg(long, global = true)]
    config: Option<std::path::PathBuf>,

    /// Seconds to scan when discovering devices
    #[arg(long, global = true)]
    scan_timeout: Option<f32>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Find strips in range
    Scan {
        #[arg(default_value = "6")]
        timeout: f32,
    },
    /// Power on
    On,
    /// Power off
    Off,
    /// Set a static colour: `led color 255 0 128` or `led color ff0080`
    Color {
        #[arg(required = true, num_args = 1..=3)]
        value: Vec<String>,
    },
    /// Set brightness 0–100
    Brightness {
        #[arg(value_parser = clap::value_parser!(u8).range(0..=100))]
        level: u8,
        /// Target channel on multi-channel units: all, rgb, white, cct, laser
        #[arg(long)]
        channel: Option<String>,
    },
    /// Set firmware-animation speed 0–100
    Speed {
        #[arg(value_parser = clap::value_parser!(u8).range(0..=100))]
        level: u8,
    },
    /// Warm/cold white mix, 0–100 each (CCT-capable units only)
    White { warm: u8, cold: u8 },
    /// Run a mode until Ctrl-C, or for `--run` seconds
    Mode(ModeArgs),
    /// Apply a named scene from config.json
    Scene { name: String },
    /// Show connection details and what we last told the strip to do
    Status,
    /// List every mode this build can run
    Modes {
        /// Only firmware animations
        #[arg(long)]
        firmware: bool,
    },
    /// Print the active config
    Config,
    /// Write a fresh config.json
    InitConfig {
        /// Overwrite an existing file
        #[arg(long)]
        force: bool,
    },
    /// Say what each driver pin is wired to: 1 red, 2 green, 3 blue, in pin
    /// order. `1 2 3` is the factory wiring. Fixes strips whose colours come
    /// out wrong.
    PinOrder { pin1: u8, pin2: u8, pin3: u8 },
    /// Control the strip's own microphone — keeps working after we disconnect
    Mic {
        /// on | off
        #[arg(default_value = "on")]
        state: String,
        /// Sensitivity 0–100
        #[arg(long)]
        sensitivity: Option<u8>,
        /// Equaliser: classic, soft, dynamic, disco
        #[arg(long)]
        eq: Option<String>,
    },
    /// Send a raw 9-byte frame, e.g. `led raw 7E 05 03 95 03 FF FF 00 EF`
    Raw {
        #[arg(required = true, num_args = 9)]
        bytes: Vec<String>,
    },
    /// Walk through firmware animations so you can see which ones your unit has
    Probe {
        /// Seconds to hold each animation
        #[arg(long, default_value = "4")]
        hold: f32,
        /// Only probe animations from this opcode onward (0x80–0x9C)
        #[arg(long)]
        from: Option<String>,
    },
}

#[derive(ClapArgs)]
struct ModeArgs {
    /// Mode name — see `led modes`
    name: String,

    /// Colour as `R G B` or a hex value
    #[arg(long, num_args = 1..=3)]
    color: Option<Vec<String>>,
    /// Brightness 0–100
    #[arg(long)]
    brightness: Option<u8>,
    /// Firmware-animation speed 0–100
    #[arg(long)]
    speed: Option<u8>,
    /// Frames per second
    #[arg(long)]
    fps: Option<u8>,
    /// Cycle or pulse period, in seconds
    #[arg(long)]
    period: Option<f32>,
    /// Colour temperature in Kelvin (cct)
    #[arg(long)]
    temp: Option<u32>,
    /// Duration in seconds (sunrise, sunset, sleep_timer)
    #[arg(long)]
    duration: Option<u32>,
    /// Audio sensitivity multiplier
    #[arg(long)]
    sensitivity: Option<f32>,
    /// Stop after N seconds instead of waiting for Ctrl-C
    #[arg(long)]
    run: Option<f32>,
}

// ── Helpers ───────────────────────────────────────────────────────────────────

/// Accept `R G B`, `#RRGGBB`, `RRGGBB` or `#RGB`.
fn parse_color(args: &[String]) -> Result<(u8, u8, u8)> {
    if args.len() == 3 {
        let v: Result<Vec<u8>> = args
            .iter()
            .map(|a| a.parse::<u8>().map_err(|_| anyhow!("'{a}' is not 0–255")))
            .collect();
        let v = v?;
        return Ok((v[0], v[1], v[2]));
    }
    parse_hex_color(&args[0])
        .ok_or_else(|| anyhow!("expected three numbers or a hex colour, got '{}'", args.join(" ")))
}

fn print_modes(firmware_only: bool) {
    let cfg = Config::default();
    if !firmware_only {
        println!("Software modes — the PC computes each frame:");
        for name in ModeConfig::NAMES {
            let mark = match ModeConfig::from_name(name, &cfg).and_then(|m| m.required_feature()) {
                Some(feat) => format!("  (needs --features {feat})"),
                None => String::new(),
            };
            println!("  {name:<14} {}{mark}", ModeConfig::describe(name));
        }
        println!();
    }
    println!("Firmware animations — run on the strip, survive disconnection:");
    for m in HWMode::ALL {
        println!("  {:<20} {:#04x}  {}", m.name(), m.code(), m.label());
    }
    if !firmware_only {
        println!("\nScenes: {}", Config::default().scenes.keys().cloned().collect::<Vec<_>>().join(" "));
    }
}

/// Connect to the primary device, plus any extras listed in `device.group`.
async fn connect_all(cfg: &Config) -> Result<(Arc<BLEDOMDevice>, DeviceGroup)> {
    let timeout = Duration::from_secs_f32(cfg.device.scan_timeout_secs);
    let label = if cfg.device.mac.is_empty() { "auto-discover" } else { &cfg.device.mac };
    println!("Connecting ({label})…");

    let mut last_err = None;
    let mut primary = None;
    for attempt in 1..=cfg.device.reconnect_attempts.max(1) {
        match BLEDOMDevice::connect(&cfg.device.mac, timeout).await {
            Ok(d) => {
                primary = Some(Arc::new(d));
                break;
            }
            Err(e) => {
                if attempt < cfg.device.reconnect_attempts.max(1) {
                    eprintln!("  attempt {attempt} failed: {e}");
                    tokio::time::sleep(Duration::from_millis(800)).await;
                }
                last_err = Some(e);
            }
        }
    }
    let primary = primary.ok_or_else(|| last_err.unwrap_or_else(|| anyhow!("connection failed")))?;
    println!("Connected: {} [{}]", primary.name(), primary.address());

    let mut devices = vec![primary.clone()];
    for extra in &cfg.device.group {
        match BLEDOMDevice::connect(extra, timeout).await {
            Ok(d) => {
                println!("  + group member {} [{}]", d.name(), d.address());
                devices.push(Arc::new(d));
            }
            // One unreachable strip in a group should not stop the rest.
            Err(e) => eprintln!("  ! group member '{extra}' unavailable: {e}"),
        }
    }
    Ok((primary, DeviceGroup::new(devices)))
}

/// Report the first failure from a group broadcast without hiding the rest.
fn check(results: Vec<Result<()>>) -> Result<()> {
    let mut first = None;
    for (i, r) in results.into_iter().enumerate() {
        if let Err(e) = r {
            eprintln!("  ! device {i}: {e}");
            first.get_or_insert(e);
        }
    }
    match first {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Turn CLI flags into field overrides for the resolved mode.
fn mode_overrides(m: &ModeArgs) -> Result<Vec<(&'static [&'static str], serde_json::Value)>> {
    use serde_json::json;
    let mut out: Vec<(&'static [&'static str], serde_json::Value)> = Vec::new();

    if let Some(c) = &m.color {
        let (r, g, b) = parse_color(c)?;
        out.push((&["color", "beat", "low"], json!([r, g, b])));
    }
    if let Some(v) = m.brightness {
        out.push((&["brightness", "max_bright"], json!(v)));
    }
    if let Some(v) = m.speed {
        out.push((&["speed"], json!(v)));
    }
    if let Some(v) = m.fps {
        out.push((&["fps"], json!(v)));
    }
    if let Some(v) = m.period {
        out.push((&["period_secs", "cycle_secs"], json!(v)));
    }
    if let Some(v) = m.temp {
        out.push((&["kelvin"], json!(v)));
    }
    if let Some(v) = m.duration {
        out.push((&["duration_secs"], json!(v)));
    }
    if let Some(v) = m.sensitivity {
        out.push((&["sensitivity"], json!(v)));
    }
    Ok(out)
}

/// Run a mode on a `LocalSet`, because audio capture handles are `!Send`.
async fn run_until_stopped(
    mode: ModeConfig,
    device: Arc<BLEDOMDevice>,
    running: Arc<AtomicBool>,
    run_secs: Option<f32>,
) {
    let local = tokio::task::LocalSet::new();
    let stop = running.clone();

    local
        .run_until(async move {
            let task = tokio::task::spawn_local(async move {
                if let Err(e) = run_mode(mode, device, running).await {
                    eprintln!("Mode stopped: {e}");
                }
            });
            match run_secs {
                Some(secs) => {
                    tokio::select! {
                        _ = task => {}
                        _ = tokio::time::sleep(Duration::from_secs_f32(secs)) => {
                            stop.store(false, Ordering::Relaxed);
                        }
                    }
                }
                None => {
                    let _ = task.await;
                }
            }
        })
        .await;
}

// ── Main ──────────────────────────────────────────────────────────────────────

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let cfg_path = cli.config.clone().unwrap_or_else(Config::default_path);
    let mut cfg = Config::load(&cfg_path)?;

    if let Some(mac) = &cli.mac {
        cfg.device.mac.clone_from(mac);
    }
    if let Some(t) = cli.scan_timeout {
        cfg.device.scan_timeout_secs = t;
    }

    // ── Commands that need no connection ──────────────────────────────────────
    match &cli.command {
        Commands::Scan { timeout } => {
            println!("Scanning for {timeout}s…");
            let found = BLEDOMDevice::scan(Duration::from_secs_f32(*timeout)).await?;
            if found.is_empty() {
                println!("No strips found. Make sure the strip is powered and not");
                println!("already connected to a phone — it accepts one connection at a time.");
            } else {
                for d in &found {
                    println!("  {d}");
                }
                println!("\nTo use the first one every time, put this in {}:", cfg_path.display());
                println!("  \"device\": {{ \"mac\": \"{}\" }}", found[0].address);
            }
            return Ok(());
        }
        Commands::Modes { firmware } => {
            print_modes(*firmware);
            return Ok(());
        }
        Commands::Config => {
            println!("Config: {}", cfg_path.display());
            if cfg_path.exists() {
                println!("{}", std::fs::read_to_string(&cfg_path)?);
            } else {
                println!("(not created yet — run 'led init-config')");
                println!("{}", serde_json::to_string_pretty(&Config::default())?);
            }
            return Ok(());
        }
        Commands::InitConfig { force } => {
            if cfg_path.exists() && !force {
                return Err(anyhow!(
                    "{} already exists — pass --force to overwrite it",
                    cfg_path.display()
                ));
            }
            Config::save_default(&cfg_path)?;
            println!("Wrote {}", cfg_path.display());
            return Ok(());
        }
        _ => {}
    }

    // ── Connect ───────────────────────────────────────────────────────────────
    let (device, group) = connect_all(&cfg).await?;

    if let Some([r, g, b]) = cfg.device.pin_order {
        device.set_pin_order(r, g, b).await?;
    }

    let running = Arc::new(AtomicBool::new(true));
    let stop = running.clone();
    ctrlc::set_handler(move || {
        stop.store(false, Ordering::Relaxed);
        println!("\nStopping…");
    })
    .ok();

    let mut ran_a_mode = false;

    match cli.command {
        Commands::On => check(group.power_on().await)?,
        Commands::Off => check(group.power_off().await)?,

        Commands::Color { value } => {
            let (r, g, b) = parse_color(&value)?;
            check(group.power_on().await)?;
            check(group.set_color(r, g, b).await)?;
            println!("Colour set to ({r}, {g}, {b})");
        }

        Commands::Brightness { level, channel } => {
            let ch = match channel.as_deref() {
                Some(name) => LightChannel::from_name(name)
                    .ok_or_else(|| anyhow!("unknown channel '{name}' — try all, rgb, white, cct, laser"))?,
                None => LightChannel::Default,
            };
            device.set_brightness_on(level, ch).await?;
            for d in group.devices.iter().skip(1) {
                let _ = d.set_brightness_on(level, ch).await;
            }
        }

        Commands::Speed { level } => check(group.set_speed(level).await)?,

        Commands::White { warm, cold } => {
            check(group.power_on().await)?;
            device.set_cct(warm.min(100), cold.min(100)).await?;
        }

        Commands::PinOrder { pin1, pin2, pin3 } => {
            device.set_pin_order(pin1, pin2, pin3).await?;
            let name = |c: u8| match c { 1 => "red", 2 => "green", _ => "blue" };
            println!(
                "Pin order set: pin 1 {}, pin 2 {}, pin 3 {}.",
                name(pin1), name(pin2), name(pin3),
            );
            println!("Add \"pin_order\": [{pin1}, {pin2}, {pin3}] under \"device\" in config.json to keep it.");
        }

        Commands::Mic { state, sensitivity, eq } => {
            let on = matches!(state.to_ascii_lowercase().as_str(), "on" | "true" | "1" | "enable");
            if on {
                if let Some(name) = &eq {
                    let profile = MicEq::from_name(name)
                        .ok_or_else(|| anyhow!("unknown eq '{name}' — try classic, soft, dynamic, disco"))?;
                    device.set_mic_eq(profile).await?;
                }
                if let Some(s) = sensitivity {
                    device.set_mic_sensitivity(s).await?;
                }
                device.set_mic(true).await?;
                println!("On-board microphone on — this keeps running after we disconnect.");
            } else {
                device.set_mic(false).await?;
                println!("On-board microphone off.");
            }
        }

        Commands::Raw { bytes } => {
            let parsed: Result<Vec<u8>> = bytes
                .iter()
                .map(|b| {
                    let s = b.trim().trim_start_matches("0x");
                    u8::from_str_radix(s, 16).map_err(|_| anyhow!("'{b}' is not a hex byte"))
                })
                .collect();
            let parsed = parsed?;
            let frame: [u8; 9] = parsed.try_into().map_err(|_| anyhow!("need exactly 9 bytes"))?;
            let packet = Packet::raw(frame);
            device.send(packet).await?;
            println!("Sent {packet}");
        }

        Commands::Status => {
            let fw = device.read_firmware().await;
            println!("Device    : {} [{}]", device.name(), device.address());
            println!("Firmware  : {fw}");
            println!("Connected : {}", device.is_connected().await);
            println!("State     : {}", device.state());
            println!();
            println!("The strip does not report its own state — the line above is what we");
            println!("have told it to do since connecting.");
        }

        Commands::Probe { hold, from } => {
            let start = match &from {
                Some(s) => u8::from_str_radix(s.trim_start_matches("0x"), 16)
                    .map_err(|_| anyhow!("--from wants a hex opcode like 0x88"))?,
                None => 0x80,
            };
            println!("Walking firmware animations from {start:#04x}, {hold}s each.");
            println!("Watch the strip and note which ones do something. Ctrl-C to stop.\n");
            device.power_on().await?;
            device.set_brightness(100).await?;
            for m in HWMode::ALL.iter().filter(|m| m.code() >= start) {
                if !running.load(Ordering::Relaxed) {
                    break;
                }
                println!("  {:#04x}  {:<20} {}", m.code(), m.name(), m.label());
                device.set_hw_mode(*m, 50).await?;
                if !lotus_led::modes::cancellable_sleep(hold, &running).await {
                    break;
                }
            }
            device.set_color(255, 255, 255).await?;
            println!("\nDone. Start one directly with:  led mode <name>");
        }

        Commands::Mode(m) => {
            let base = ModeConfig::from_name(&m.name, &cfg).ok_or_else(|| {
                anyhow!("unknown mode '{}' — run 'led modes' for the list", m.name)
            })?;
            let (mode, ignored) = base.with_overrides(&mode_overrides(&m)?);
            for key in &ignored {
                eprintln!("note: --{} does not apply to '{}', ignoring", key.replace('_', "-"), m.name);
            }

            check(group.power_on().await)?;
            if let Some(b) = m.brightness {
                check(group.set_brightness(b).await)?;
            }

            // Firmware animations and the on-board mic are set-and-forget: the
            // strip keeps going once told, so there is nothing to hold open and
            // powering off on exit would defeat the point.
            let self_running = matches!(
                mode,
                ModeConfig::Hardware { .. } | ModeConfig::MicHardware { .. }
            );
            if self_running {
                run_until_stopped(mode, device.clone(), running.clone(), Some(0.0)).await;
                println!("'{}' is running on the strip and will continue after we disconnect.", m.name);
            } else {
                println!("Running '{}'. Ctrl-C to stop.", m.name);
                ran_a_mode = true;
                run_until_stopped(mode, device.clone(), running.clone(), m.run).await;
            }
        }

        Commands::Scene { name } => {
            let scene = cfg.scenes.get(&name).cloned().ok_or_else(|| {
                let mut names: Vec<_> = cfg.scenes.keys().cloned().collect();
                names.sort();
                anyhow!("unknown scene '{name}' — available: {}", names.join(", "))
            })?;

            check(group.power_on().await)?;
            if let Some(b) = scene.brightness {
                check(group.set_brightness(b).await)?;
            }
            if let Some(s) = scene.speed {
                check(group.set_speed(s).await)?;
            }

            let mode_name = scene.mode.clone().unwrap_or_else(|| "static".into());
            let base = ModeConfig::from_name(&mode_name, &cfg)
                .ok_or_else(|| anyhow!("scene '{name}' names unknown mode '{mode_name}'"))?;

            // Scene colour and period are overrides on whatever mode it names,
            // so a scene can say "pulse, but pink and slow".
            let mut overrides: Vec<(&'static [&'static str], serde_json::Value)> = Vec::new();
            if let Some(c) = scene.color {
                overrides.push((&["color"], serde_json::json!(c)));
            }
            if let Some(p) = scene.period_secs {
                overrides.push((&["period_secs", "cycle_secs"], serde_json::json!(p)));
            }
            if let Some(s) = scene.speed {
                overrides.push((&["speed"], serde_json::json!(s)));
            }
            let (mode, _) = base.with_overrides(&overrides);

            let self_running = matches!(
                mode,
                ModeConfig::Hardware { .. } | ModeConfig::MicHardware { .. }
            );
            if self_running {
                run_until_stopped(mode, device.clone(), running.clone(), Some(0.0)).await;
                println!("Scene '{name}' → {mode_name}, running on the strip itself.");
            } else {
                println!("Scene '{name}' → {mode_name}. Ctrl-C to stop.");
                ran_a_mode = true;
                run_until_stopped(mode, device.clone(), running.clone(), None).await;
            }
        }

        // Handled before connecting.
        Commands::Scan { .. } | Commands::Modes { .. } | Commands::Config | Commands::InitConfig { .. } => {}
    }

    // Only a stopped *mode* powers the strip off; one-shot commands like
    // `led color` are meant to leave the strip lit.
    if ran_a_mode && cfg.defaults.power_off_on_exit && !running.load(Ordering::Relaxed) {
        let _ = check(group.power_off().await);
    }
    group.disconnect_all().await;
    Ok(())
}
