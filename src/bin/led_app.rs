#![cfg_attr(all(windows, feature = "tray"), windows_subsystem = "windows")]
//! `led_app` — local web UI for BLEDOM strips.
//!
//! Serves a single self-contained page on `localhost:7483`, plus a JSON API and
//! a WebSocket carrying state changes.
//!
//! Build with everything the UI offers:
//! `cargo build --release --target x86_64-pc-windows-gnu --features app`
//!
//! Built without `audio`/`ambient`/`system`, the corresponding modes cannot
//! run. Rather than letting the user press a button that always fails, the
//! page asks `/api/modes` which reports what this build can actually do, and
//! disables the rest.
use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::{Method, StatusCode},
    response::{Html, IntoResponse, Json},
    routing::{get, post},
    Router,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc, Mutex};
use tower_http::cors::{Any, CorsLayer};

use lotus_led::modes::run_mode;
use lotus_led::{
    BLEDOMDevice, Config, HWMode, ModeConfig, Packet, ShadowState,
};

const PORT: u16 = 7483;
const HTML: &str = include_str!("../gui/index.html");

// ── Mode worker ───────────────────────────────────────────────────────────────

struct ModeCmd {
    config: ModeConfig,
    device: Arc<BLEDOMDevice>,
    flag: Arc<AtomicBool>,
}

/// Modes run on a dedicated thread with a `LocalSet`.
///
/// Audio capture handles are `!Send`, so the mode future cannot live on the
/// multi-threaded axum runtime. Handlers hand work over a channel instead.
fn start_mode_thread(events: broadcast::Sender<WsEvent>) -> mpsc::Sender<ModeCmd> {
    let (tx, mut rx) = mpsc::channel::<ModeCmd>(4);

    std::thread::Builder::new()
        .name("led-mode".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("mode runtime");
            let local = tokio::task::LocalSet::new();
            rt.block_on(local.run_until(async move {
                while let Some(cmd) = rx.recv().await {
                    let events = events.clone();
                    let fut = run_mode(cmd.config, cmd.device, cmd.flag);
                    tokio::task::spawn_local(async move {
                        if let Err(e) = fut.await {
                            let _ = events.send(WsEvent::Error { message: e.to_string() });
                        }
                    });
                }
            }));
        })
        .expect("spawn mode thread");

    tx
}

// ── State ─────────────────────────────────────────────────────────────────────

struct AppState {
    device: Option<Arc<BLEDOMDevice>>,
    config: Config,
    config_path: std::path::PathBuf,
    mode_stop: Option<Arc<AtomicBool>>,
    active_mode: Option<String>,
    mode_tx: mpsc::Sender<ModeCmd>,
    events: broadcast::Sender<WsEvent>,
    ui_state: serde_json::Value,
    ui_state_path: std::path::PathBuf,
}

type Shared = Arc<Mutex<AppState>>;

#[derive(Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
enum WsEvent {
    Connected { mac: String, name: String, firmware: String },
    Disconnected,
    State(ShadowState),
    Mode { name: Option<String> },
    Error { message: String },
}

// ── Wire types ────────────────────────────────────────────────────────────────

#[derive(Deserialize)]
struct ConnectReq {
    mac: Option<String>,
}
#[derive(Deserialize)]
struct ColorReq {
    r: u8,
    g: u8,
    b: u8,
}
#[derive(Deserialize)]
struct LevelReq {
    level: u8,
}
#[derive(Deserialize)]
struct SceneReq {
    name: String,
}
#[derive(Deserialize)]
struct ModeReq {
    name: String,
    #[serde(default)]
    params: serde_json::Value,
}
#[derive(Deserialize)]
struct RawReq {
    bytes: Vec<u8>,
}

#[derive(Serialize)]
struct OkResp {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

#[derive(Serialize)]
struct ErrResp {
    ok: bool,
    error: String,
}

fn ok() -> Json<OkResp> {
    Json(OkResp { ok: true, mac: None })
}

fn ok_mac(mac: String) -> Json<OkResp> {
    Json(OkResp { ok: true, mac: Some(mac) })
}

fn fail(msg: impl Into<String>) -> (StatusCode, Json<ErrResp>) {
    (StatusCode::BAD_REQUEST, Json(ErrResp { ok: false, error: msg.into() }))
}

// ── Main ──────────────────────────────────────────────────────────────────────

/// Build shared state and start the HTTP server on `rt`.
async fn build_state() -> Shared {
    let config_path = Config::default_path();
    let config = match Config::load(&config_path) {
        Ok(c) => c,
        Err(e) => {
            log_line(&format!("config problem: {e} — falling back to defaults"));
            Config::default()
        }
    };
    let ui_state_path = config_path.with_file_name("gui_state.json");
    let ui_state = std::fs::read_to_string(&ui_state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));

    let (events, _) = broadcast::channel::<WsEvent>(64);
    let mode_tx = start_mode_thread(events.clone());

    Arc::new(Mutex::new(AppState {
        device: None,
        config,
        config_path,
        mode_stop: None,
        active_mode: None,
        mode_tx,
        events,
        ui_state,
        ui_state_path,
    }))
}

fn router(state: Shared) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST])
        .allow_headers(Any);

    Router::new()
        .route("/", get(|| async { Html(HTML) }))
        .route("/ws", get(ws_handler))
        .route("/api/scan", get(api_scan))
        .route("/api/connect", post(api_connect))
        .route("/api/disconnect", post(api_disconnect))
        .route("/api/on", post(api_on))
        .route("/api/off", post(api_off))
        .route("/api/color", post(api_color))
        .route("/api/brightness", post(api_brightness))
        .route("/api/speed", post(api_speed))
        .route("/api/mode", post(api_mode))
        .route("/api/stop", post(api_stop))
        .route("/api/scene", post(api_scene))
        .route("/api/raw", post(api_raw))
        .route("/api/status", get(api_status))
        .route("/api/modes", get(api_modes))
        .route("/api/scenes", get(api_scenes))
        .route("/api/config", get(api_get_config).post(api_set_config))
        .route("/api/state", get(api_get_ui_state).post(api_save_ui_state))
        .with_state(state)
        .layer(cors)
}

/// Append a line to `led_app.log` beside the binary.
///
/// With the tray build there is no console — a background app that fails
/// silently is impossible to diagnose, so failures land here as well as in the
/// web UI.
fn log_line(msg: &str) {
    eprintln!("{msg}");
    let path = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("led_app.log")));
    if let Some(path) = path {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            let _ = writeln!(f, "{msg}");
        }
    }
}

fn main() {
    let rt = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            log_line(&format!("cannot start runtime: {e}"));
            std::process::exit(1);
        }
    };

    let state = rt.block_on(build_state());

    let listener = match rt.block_on(tokio::net::TcpListener::bind(SocketAddr::from((
        [127, 0, 0, 1],
        PORT,
    )))) {
        Ok(l) => l,
        Err(e) => {
            log_line(&format!(
                "cannot listen on port {PORT}: {e} — another copy is probably already running"
            ));
            std::process::exit(1);
        }
    };

    let app = router(state.clone());
    rt.spawn(async move {
        if let Err(e) = axum::serve(listener, app).await {
            log_line(&format!("server stopped: {e}"));
        }
    });

    println!("Lotus LED  →  http://localhost:{PORT}");
    open_browser(PORT);

    #[cfg(feature = "tray")]
    {
        // The tray owns the main thread; the server keeps running on `rt`.
        let handle = rt.handle().clone();
        let tray_state = state.clone();
        let result = lotus_led::tray::run(PORT, move |cmd| {
            use lotus_led::tray::TrayCommand;
            let state = tray_state.clone();
            match cmd {
                TrayCommand::OpenUi => open_browser(PORT),
                TrayCommand::Quit => {}
                TrayCommand::PowerOn => {
                    handle.spawn(async move {
                        if let Some(d) = device_of(&state).await {
                            let _ = d.power_on().await;
                        }
                    });
                }
                TrayCommand::PowerOff => {
                    handle.spawn(async move {
                        stop_mode(&state).await;
                        if let Some(d) = device_of(&state).await {
                            let _ = d.power_off().await;
                        }
                    });
                }
                TrayCommand::StopMode => {
                    handle.spawn(async move { stop_mode(&state).await });
                }
            }
        });
        if let Err(e) = result {
            log_line(&format!("tray unavailable: {e} — the web UI is still running"));
            // Without a tray there is nothing holding the main thread, so park
            // here rather than exiting and killing the server.
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        // Quit selected: drop the connection cleanly before exiting.
        rt.block_on(async {
            if let Some(d) = device_of(&state).await {
                let _ = d.disconnect().await;
            }
        });
    }

    #[cfg(not(feature = "tray"))]
    {
        println!("Ctrl-C to stop.");
        let _ = state;
        rt.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
    }
}

fn open_browser(port: u16) {
    let url = format!("http://localhost:{port}");
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd").args(["/C", "start", "", &url]).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(&url).spawn();
}

// ── WebSocket ─────────────────────────────────────────────────────────────────

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Shared>) -> impl IntoResponse {
    let (rx, snapshot) = {
        let s = state.lock().await;
        let snapshot = s.device.as_ref().map(|d| {
            (d.address(), d.name().to_string(), d.state())
        });
        (s.events.subscribe(), snapshot)
    };
    ws.on_upgrade(move |socket| ws_task(socket, rx, snapshot))
}

async fn ws_task(
    mut socket: WebSocket,
    mut rx: broadcast::Receiver<WsEvent>,
    snapshot: Option<(String, String, ShadowState)>,
) {
    // Send current state immediately: a page that reloads mid-session should
    // not sit blank until something happens to change.
    if let Some((mac, name, state)) = snapshot {
        for event in [
            WsEvent::Connected { mac, name, firmware: String::new() },
            WsEvent::State(state),
        ] {
            if let Ok(json) = serde_json::to_string(&event) {
                if socket.send(Message::Text(json.into())).await.is_err() {
                    return;
                }
            }
        }
    }

    loop {
        tokio::select! {
            event = rx.recv() => match event {
                Ok(event) => {
                    let Ok(json) = serde_json::to_string(&event) else { continue };
                    if socket.send(Message::Text(json.into())).await.is_err() {
                        break;
                    }
                }
                // Lagged: a burst of state changes outran this client. Skipping
                // is correct — only the latest state matters.
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
}

// ── Device lifecycle ──────────────────────────────────────────────────────────

async fn api_scan(State(state): State<Shared>) -> impl IntoResponse {
    let timeout = Duration::from_secs_f32(state.lock().await.config.device.scan_timeout_secs);
    match BLEDOMDevice::scan(timeout).await {
        Ok(found) => Json(serde_json::json!({ "devices": found })).into_response(),
        Err(e) => fail(e.to_string()).into_response(),
    }
}

async fn api_connect(
    State(state): State<Shared>,
    body: Option<Json<ConnectReq>>,
) -> impl IntoResponse {
    let (mac, timeout) = {
        let s = state.lock().await;
        let mac = body
            .and_then(|b| b.mac.clone())
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| s.config.device.mac.clone());
        (mac, Duration::from_secs_f32(s.config.device.scan_timeout_secs))
    };

    match BLEDOMDevice::connect(&mac, timeout).await {
        Ok(dev) => {
            let dev = Arc::new(dev);
            let firmware = dev.read_firmware().await;
            let (address, name) = (dev.address(), dev.name().to_string());

            let events = {
                let mut s = state.lock().await;
                if let Some([r, g, b]) = s.config.device.pin_order {
                    let _ = dev.set_pin_order(r, g, b).await;
                }
                s.device = Some(dev.clone());
                s.events.clone()
            };

            // Relay shadow-state changes to every open page. Without this the
            // UI has no way to learn what a running mode is doing.
            let mut state_rx = dev.state_receiver();
            let relay = events.clone();
            tokio::spawn(async move {
                loop {
                    match state_rx.recv().await {
                        Ok(s) => {
                            if relay.send(WsEvent::State(s)).is_err() {
                                break;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });

            let _ = events.send(WsEvent::Connected {
                mac: address.clone(),
                name,
                firmware,
            });
            ok_mac(address).into_response()
        }
        Err(e) => fail(e.to_string()).into_response(),
    }
}

async fn api_disconnect(State(state): State<Shared>) -> impl IntoResponse {
    let (device, events) = {
        let mut s = state.lock().await;
        stop_mode_locked(&mut s);
        (s.device.take(), s.events.clone())
    };
    if let Some(dev) = device {
        let _ = dev.disconnect().await;
    }
    let _ = events.send(WsEvent::Disconnected);
    ok()
}

// ── Simple commands ───────────────────────────────────────────────────────────

async fn device_of(state: &Shared) -> Option<Arc<BLEDOMDevice>> {
    state.lock().await.device.clone()
}

/// Report a failed command, and drop the device if the link is actually gone.
///
/// Leaving a dead device in place makes every later request fail one at a time;
/// the page should learn once that it needs to reconnect.
async fn command_failed(state: &Shared, error: anyhow::Error) -> axum::response::Response {
    let message = error.to_string();
    let dead = {
        let s = state.lock().await;
        match &s.device {
            Some(d) => !d.is_connected().await,
            None => false,
        }
    };
    if dead {
        let events = {
            let mut s = state.lock().await;
            stop_mode_locked(&mut s);
            s.device = None;
            s.events.clone()
        };
        let _ = events.send(WsEvent::Disconnected);
    }
    fail(message).into_response()
}

macro_rules! device_or_fail {
    ($state:expr) => {
        match device_of(&$state).await {
            Some(d) => d,
            None => return fail("Not connected — press Connect first").into_response(),
        }
    };
}

async fn api_on(State(state): State<Shared>) -> impl IntoResponse {
    let dev = device_or_fail!(state);
    match dev.power_on().await {
        Ok(()) => ok().into_response(),
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_off(State(state): State<Shared>) -> impl IntoResponse {
    stop_mode(&state).await;
    let dev = device_or_fail!(state);
    match dev.power_off().await {
        Ok(()) => ok().into_response(),
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_color(State(state): State<Shared>, Json(req): Json<ColorReq>) -> impl IntoResponse {
    // A static colour replaces whatever mode is running; leaving the mode alive
    // would have it overwrite the colour on its next frame.
    stop_mode(&state).await;
    let dev = device_or_fail!(state);
    let result = async {
        dev.power_on().await?;
        dev.set_color(req.r, req.g, req.b).await
    }
    .await;
    match result {
        Ok(()) => {
            set_active_mode(&state, None).await;
            ok().into_response()
        }
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_brightness(State(state): State<Shared>, Json(req): Json<LevelReq>) -> impl IntoResponse {
    let dev = device_or_fail!(state);
    match dev.set_brightness(req.level).await {
        Ok(()) => ok().into_response(),
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_speed(State(state): State<Shared>, Json(req): Json<LevelReq>) -> impl IntoResponse {
    let dev = device_or_fail!(state);
    match dev.set_speed(req.level).await {
        Ok(()) => ok().into_response(),
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_raw(State(state): State<Shared>, Json(req): Json<RawReq>) -> impl IntoResponse {
    let dev = device_or_fail!(state);
    let Ok(frame) = <[u8; 9]>::try_from(req.bytes.as_slice()) else {
        return fail("a frame is exactly 9 bytes").into_response();
    };
    match dev.send(Packet::raw(frame)).await {
        Ok(()) => ok().into_response(),
        Err(e) => command_failed(&state, e).await,
    }
}

async fn api_status(State(state): State<Shared>) -> impl IntoResponse {
    let s = state.lock().await;
    match &s.device {
        Some(d) => Json(serde_json::json!({
            "connected": true,
            "mac": d.address(),
            "name": d.name(),
            "mode": s.active_mode,
            "state": d.state(),
        })),
        None => Json(serde_json::json!({ "connected": false })),
    }
}

// ── Mode control ──────────────────────────────────────────────────────────────

fn stop_mode_locked(s: &mut AppState) {
    if let Some(flag) = s.mode_stop.take() {
        flag.store(false, Ordering::Relaxed);
    }
    s.active_mode = None;
}

async fn stop_mode(state: &Shared) {
    let mut s = state.lock().await;
    stop_mode_locked(&mut s);
}

async fn set_active_mode(state: &Shared, name: Option<String>) {
    let mut s = state.lock().await;
    s.active_mode.clone_from(&name);
    let _ = s.events.send(WsEvent::Mode { name });
}

async fn api_stop(State(state): State<Shared>) -> impl IntoResponse {
    stop_mode(&state).await;
    set_active_mode(&state, None).await;
    ok()
}

/// Everything the UI needs to build its mode grid, including which modes this
/// binary can actually run.
async fn api_modes(State(state): State<Shared>) -> impl IntoResponse {
    let cfg = state.lock().await.config.clone();
    let mut out = Vec::new();

    for name in ModeConfig::NAMES {
        let (available, missing) = match ModeConfig::from_name(name, &cfg) {
            Some(m) => match m.required_feature() {
                Some(f) => (false, Some(f)),
                None => (true, None),
            },
            None => (false, None),
        };
        out.push(serde_json::json!({
            "name": name,
            "label": pretty_label(name),
            "description": ModeConfig::describe(name),
            "kind": "software",
            "available": available,
            "missing_feature": missing,
            "params": params_for(name),
        }));
    }
    for m in HWMode::ALL {
        out.push(serde_json::json!({
            "name": m.name(),
            "label": m.label(),
            "description": format!("Firmware animation {:#04x} — runs on the strip itself", m.code()),
            "kind": "firmware",
            "opcode": m.code(),
            "available": true,
            "missing_feature": serde_json::Value::Null,
            "params": [{"key": "speed", "label": "Speed", "min": 0, "max": 100, "step": 1, "default": cfg.modes.hardware.speed}],
        }));
    }
    Json(serde_json::json!({ "modes": out }))
}

async fn api_scenes(State(state): State<Shared>) -> impl IntoResponse {
    let cfg = state.lock().await.config.clone();
    let mut names: Vec<String> = cfg.scenes.keys().cloned().collect();
    names.sort();
    let scenes: Vec<_> = names
        .into_iter()
        .map(|name| {
            let s = &cfg.scenes[&name];
            serde_json::json!({
                "name": name,
                "mode": s.mode,
                "color": s.color,
                "brightness": s.brightness,
            })
        })
        .collect();
    Json(serde_json::json!({ "scenes": scenes }))
}

fn pretty_label(name: &str) -> String {
    let mut out = String::new();
    for (i, word) in name.split('_').enumerate() {
        if i > 0 {
            out.push(' ');
        }
        let mut chars = word.chars();
        if let Some(c) = chars.next() {
            out.extend(c.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    out
}

/// Sliders the UI should offer for a mode. Kept beside the mode list so the
/// page never has to hardcode which knobs exist.
fn params_for(name: &str) -> serde_json::Value {
    use serde_json::json;
    let fps = json!({"key": "fps", "label": "FPS", "min": 1, "max": 20, "step": 1, "default": 20});
    let period = |d: f32, max: f32| {
        json!({"key": "period", "label": "Period", "min": 0.5, "max": max, "step": 0.5, "default": d, "unit": "s"})
    };
    let duration = |d: u32, max: u32| {
        json!({"key": "duration", "label": "Duration", "min": 30, "max": max, "step": 30, "default": d, "unit": "s"})
    };
    let sensitivity =
        json!({"key": "sensitivity", "label": "Sensitivity", "min": 0.1, "max": 5.0, "step": 0.1, "default": 1.0});

    match name {
        "pulse" => json!([period(3.0, 20.0), fps]),
        "rainbow" => json!([period(10.0, 60.0), fps]),
        "wave" => json!([period(5.0, 60.0), fps]),
        "fire" => json!([fps, {"key": "intensity", "label": "Intensity", "min": 0.1, "max": 2.0, "step": 0.1, "default": 0.85}]),
        "meteor" | "comet" => json!([period(2.0, 10.0), fps]),
        "sunrise" | "sunset" => json!([duration(1200, 3600)]),
        "sleep_timer" => json!([duration(1800, 7200)]),
        "cct" => json!([{"key": "temp", "label": "Colour temp", "min": 1800, "max": 10000, "step": 100, "default": 4000, "unit": "K"}]),
        "audio" | "music" => json!([sensitivity, fps]),
        "ambient" => json!([fps, {"key": "smoothing", "label": "Smoothing", "min": 0.0, "max": 0.9, "step": 0.05, "default": 0.6}]),
        "system" => json!([{"key": "fps", "label": "Refresh", "min": 1, "max": 10, "step": 1, "default": 2}]),
        "mic_hw" => json!([{"key": "sensitivity", "label": "Mic sensitivity", "min": 0, "max": 100, "step": 1, "default": 70}]),
        _ => json!([]),
    }
}

async fn api_mode(State(state): State<Shared>, Json(req): Json<ModeReq>) -> impl IntoResponse {
    let cfg = { state.lock().await.config.clone() };
    let Some(base) = ModeConfig::from_name(&req.name, &cfg) else {
        return fail(format!("Unknown mode '{}'", req.name)).into_response();
    };
    if let Some(feat) = base.required_feature() {
        return fail(format!(
            "'{}' needs the '{feat}' feature, which this build does not have. \
             Rebuild with --features app.",
            req.name
        ))
        .into_response();
    }

    let (mode, _ignored) = base.with_overrides(&overrides_from_json(&req.params));
    launch(&state, mode, req.name.clone()).await
}

async fn api_scene(State(state): State<Shared>, Json(req): Json<SceneReq>) -> impl IntoResponse {
    let cfg = { state.lock().await.config.clone() };
    let Some(scene) = cfg.scenes.get(&req.name).cloned() else {
        return fail(format!("Unknown scene '{}'", req.name)).into_response();
    };
    let Some(dev) = device_of(&state).await else {
        return fail("Not connected — press Connect first").into_response();
    };

    let mode_name = scene.mode.clone().unwrap_or_else(|| "static".into());
    // Scenes name their mode directly, firmware animations included — there is
    // no separate hardware flag to fall out of sync with.
    let Some(base) = ModeConfig::from_name(&mode_name, &cfg) else {
        return fail(format!("Scene '{}' names unknown mode '{mode_name}'", req.name)).into_response();
    };

    let _ = dev.power_on().await;
    if let Some(b) = scene.brightness {
        let _ = dev.set_brightness(b).await;
    }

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

    launch(&state, mode, req.name.clone()).await
}

/// Map the flat `{fps: 20, period: 3}` the UI sends onto mode fields.
fn overrides_from_json(params: &serde_json::Value) -> Vec<(&'static [&'static str], serde_json::Value)> {
    let mut out: Vec<(&'static [&'static str], serde_json::Value)> = Vec::new();
    let Some(obj) = params.as_object() else { return out };

    let mapping: &[(&str, &'static [&'static str])] = &[
        ("fps", &["fps"]),
        ("period", &["period_secs", "cycle_secs"]),
        ("duration", &["duration_secs"]),
        ("temp", &["kelvin"]),
        ("sensitivity", &["sensitivity"]),
        ("intensity", &["intensity"]),
        ("smoothing", &["smoothing"]),
        ("speed", &["speed"]),
        ("brightness", &["brightness"]),
        ("color", &["color"]),
    ];
    for (ui_key, fields) in mapping {
        if let Some(v) = obj.get(*ui_key) {
            out.push((fields, v.clone()));
        }
    }
    out
}

async fn launch(state: &Shared, mode: ModeConfig, label: String) -> axum::response::Response {
    let (dev, tx) = {
        let mut s = state.lock().await;
        let Some(dev) = s.device.clone() else {
            return fail("Not connected — press Connect first").into_response();
        };
        stop_mode_locked(&mut s);
        let tx = s.mode_tx.clone();
        (dev, tx)
    };

    // Sunset and sleep_timer leave the strip off; make sure the next mode has
    // something to light up.
    let _ = dev.power_on().await;

    let flag = Arc::new(AtomicBool::new(true));
    {
        let mut s = state.lock().await;
        s.mode_stop = Some(flag.clone());
    }

    if tx.send(ModeCmd { config: mode, device: dev, flag }).await.is_err() {
        return fail("Mode worker is not running").into_response();
    }
    set_active_mode(state, Some(label)).await;
    ok().into_response()
}

// ── Config & UI state ─────────────────────────────────────────────────────────

async fn api_get_config(State(state): State<Shared>) -> impl IntoResponse {
    Json(state.lock().await.config.clone())
}

async fn api_set_config(
    State(state): State<Shared>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    match serde_json::from_value::<Config>(body) {
        Ok(cfg) => {
            let mut s = state.lock().await;
            let path = s.config_path.clone();
            if let Err(e) = cfg.save(&path) {
                return fail(format!("cannot save config: {e}")).into_response();
            }
            s.config = cfg;
            ok().into_response()
        }
        Err(e) => fail(format!("invalid config: {e}")).into_response(),
    }
}

async fn api_get_ui_state(State(state): State<Shared>) -> impl IntoResponse {
    Json(state.lock().await.ui_state.clone())
}

async fn api_save_ui_state(
    State(state): State<Shared>,
    Json(body): Json<serde_json::Value>,
) -> impl IntoResponse {
    let path = {
        let mut s = state.lock().await;
        s.ui_state = body.clone();
        s.ui_state_path.clone()
    };
    if let Ok(json) = serde_json::to_string_pretty(&body) {
        let _ = std::fs::write(&path, json);
    }
    ok()
}
