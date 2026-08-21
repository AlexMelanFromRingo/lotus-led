//! C ABI for embedding the controller in a non-Rust application.
//!
//! Built as `cdylib`/`staticlib`, this is what a desktop tray app or an Android
//! app links against. Android specifically: build for
//! `aarch64-linux-android`, load the `.so`, and call these through JNI or a
//! `dlopen`-style binding — the surface is deliberately plain C so it works
//! with JNA, Kotlin/Native cinterop, P/Invoke, ctypes or a hand-written shim.
//!
//! ## Conventions
//!
//! * Every call returns `0` on success and a negative code on failure.
//!   Call [`lotus_last_error`] for the message.
//! * All work happens on one worker thread owned by the handle, so callers do
//!   not need a runtime and calls are serialised — safe to invoke from a UI
//!   thread, though [`lotus_connect`] blocks for the duration of the scan.
//! * Strings in are borrowed, NUL-terminated UTF-8. Strings out are owned by
//!   the caller and must be released with [`lotus_string_free`].
use std::ffi::{c_char, c_int, CStr, CString};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};

use crate::config::Config;
use crate::device::BLEDOMDevice;
use crate::modes::{run_mode, ModeConfig};
use crate::protocol::HWMode;

pub const LOTUS_OK: c_int = 0;
pub const LOTUS_ERR_NULL_HANDLE: c_int = -1;
pub const LOTUS_ERR_BAD_ARGUMENT: c_int = -2;
pub const LOTUS_ERR_NOT_CONNECTED: c_int = -3;
pub const LOTUS_ERR_FAILED: c_int = -4;

thread_local! {
    static LAST_ERROR: std::cell::RefCell<Option<CString>> = const { std::cell::RefCell::new(None) };
}

fn set_error(msg: impl Into<Vec<u8>>) {
    let c = CString::new(msg).unwrap_or_else(|_| CString::new("error").unwrap());
    LAST_ERROR.with(|e| *e.borrow_mut() = Some(c));
}

fn clear_error() {
    LAST_ERROR.with(|e| *e.borrow_mut() = None);
}

/// Last error message on this thread, or `NULL` if the last call succeeded.
///
/// The pointer is valid until the next call on the same thread. Copy it before
/// calling anything else.
///
/// # Safety
/// The returned pointer must not be freed by the caller.
#[unsafe(no_mangle)]
pub extern "C" fn lotus_last_error() -> *const c_char {
    LAST_ERROR.with(|e| {
        e.borrow().as_ref().map(|c| c.as_ptr()).unwrap_or(std::ptr::null())
    })
}

/// Release a string returned by this library.
///
/// # Safety
/// `ptr` must have come from this library and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_string_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        drop(unsafe { CString::from_raw(ptr) });
    }
}

fn out_string(s: String) -> *mut c_char {
    CString::new(s).map(CString::into_raw).unwrap_or(std::ptr::null_mut())
}

// ── Worker ────────────────────────────────────────────────────────────────────

/// Work submitted to the handle's thread. Each carries a reply channel so the
/// C caller can observe the result synchronously.
enum Job {
    Command(Box<dyn FnOnce(Arc<BLEDOMDevice>) -> futures::future::LocalBoxFuture<'static, anyhow::Result<()>> + Send>, mpsc::Sender<anyhow::Result<()>>),
    StartMode(ModeConfig, mpsc::Sender<anyhow::Result<()>>),
    StopMode(mpsc::Sender<anyhow::Result<()>>),
    Shutdown,
}

/// Opaque handle. One connected strip plus the thread driving it.
pub struct LotusHandle {
    tx: mpsc::Sender<Job>,
    thread: Option<std::thread::JoinHandle<()>>,
    config: Arc<Mutex<Config>>,
}

impl LotusHandle {
    fn call(&self, make: impl FnOnce(mpsc::Sender<anyhow::Result<()>>) -> Job) -> c_int {
        let (tx, rx) = mpsc::channel();
        if self.tx.send(make(tx)).is_err() {
            set_error("worker thread has stopped");
            return LOTUS_ERR_NOT_CONNECTED;
        }
        match rx.recv() {
            Ok(Ok(())) => {
                clear_error();
                LOTUS_OK
            }
            Ok(Err(e)) => {
                set_error(e.to_string());
                LOTUS_ERR_FAILED
            }
            Err(_) => {
                set_error("worker thread dropped the reply");
                LOTUS_ERR_FAILED
            }
        }
    }
}

impl Drop for LotusHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(Job::Shutdown);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Run one device on one thread, servicing jobs until told to stop.
fn worker(
    identifier: String,
    scan_timeout: f32,
    ready: mpsc::Sender<Result<(), String>>,
    rx: mpsc::Receiver<Job>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            let _ = ready.send(Err(format!("cannot start runtime: {e}")));
            return;
        }
    };
    let local = tokio::task::LocalSet::new();

    rt.block_on(local.run_until(async move {
        let timeout = std::time::Duration::from_secs_f32(scan_timeout.max(0.5));
        let device = match BLEDOMDevice::connect(&identifier, timeout).await {
            Ok(d) => Arc::new(d),
            Err(e) => {
                let _ = ready.send(Err(e.to_string()));
                return;
            }
        };
        let _ = ready.send(Ok(()));

        let mut mode_stop: Option<Arc<AtomicBool>> = None;
        let stop_mode = |slot: &mut Option<Arc<AtomicBool>>| {
            if let Some(f) = slot.take() {
                f.store(false, Ordering::Relaxed);
            }
        };

        // Poll rather than block: a blocking recv would starve the mode tasks
        // spawned onto this same LocalSet, which only make progress while this
        // loop is awaiting.
        loop {
            let job = match rx.try_recv() {
                Ok(job) => job,
                Err(mpsc::TryRecvError::Empty) => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                    continue;
                }
                Err(mpsc::TryRecvError::Disconnected) => break,
            };

            match job {
                Job::Command(f, reply) => {
                    stop_mode(&mut mode_stop);
                    let result = f(device.clone()).await;
                    let _ = reply.send(result);
                }
                Job::StartMode(mc, reply) => {
                    stop_mode(&mut mode_stop);
                    let flag = Arc::new(AtomicBool::new(true));
                    mode_stop = Some(flag.clone());
                    let fut = run_mode(mc, device.clone(), flag);
                    tokio::task::spawn_local(async move {
                        if let Err(e) = fut.await {
                            eprintln!("[ffi] mode failed: {e}");
                        }
                    });
                    let _ = reply.send(Ok(()));
                }
                Job::StopMode(reply) => {
                    stop_mode(&mut mode_stop);
                    let _ = reply.send(Ok(()));
                }
                Job::Shutdown => {
                    stop_mode(&mut mode_stop);
                    let _ = device.disconnect().await;
                    break;
                }
            }
        }
    }));
}

// ── Lifecycle ─────────────────────────────────────────────────────────────────

/// Connect to a strip.
///
/// `identifier` may be a MAC address, a fragment of the advertised name, or
/// `NULL`/empty to take the strongest BLEDOM-like device in range. Blocks for
/// up to `scan_timeout_secs` plus connection time.
///
/// Returns `NULL` on failure; see [`lotus_last_error`].
///
/// # Safety
/// `identifier`, if non-NULL, must be a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_connect(
    identifier: *const c_char,
    scan_timeout_secs: f32,
) -> *mut LotusHandle {
    let id = if identifier.is_null() {
        String::new()
    } else {
        match unsafe { CStr::from_ptr(identifier) }.to_str() {
            Ok(s) => s.to_string(),
            Err(_) => {
                set_error("identifier is not valid UTF-8");
                return std::ptr::null_mut();
            }
        }
    };

    let (tx, rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let thread = match std::thread::Builder::new()
        .name("lotus-ffi".into())
        .spawn(move || worker(id, scan_timeout_secs, ready_tx, rx))
    {
        Ok(t) => t,
        Err(e) => {
            set_error(format!("cannot spawn worker: {e}"));
            return std::ptr::null_mut();
        }
    };

    match ready_rx.recv() {
        Ok(Ok(())) => {
            clear_error();
            Box::into_raw(Box::new(LotusHandle {
                tx,
                thread: Some(thread),
                config: Arc::new(Mutex::new(Config::default())),
            }))
        }
        Ok(Err(e)) => {
            set_error(e);
            std::ptr::null_mut()
        }
        Err(_) => {
            set_error("worker exited before connecting");
            std::ptr::null_mut()
        }
    }
}

/// Disconnect and release the handle. Safe to call with `NULL`.
///
/// # Safety
/// `handle` must have come from [`lotus_connect`] and must not be used after.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_free(handle: *mut LotusHandle) {
    if !handle.is_null() {
        drop(unsafe { Box::from_raw(handle) });
    }
}

// ── Commands ──────────────────────────────────────────────────────────────────

macro_rules! with_handle {
    ($handle:expr) => {
        match unsafe { $handle.as_ref() } {
            Some(h) => h,
            None => {
                set_error("handle is NULL");
                return LOTUS_ERR_NULL_HANDLE;
            }
        }
    };
}

/// Turn the strip on (`on != 0`) or off.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_power(handle: *mut LotusHandle, on: c_int) -> c_int {
    let h = with_handle!(handle);
    let on = on != 0;
    h.call(|reply| {
        Job::Command(
            Box::new(move |d| Box::pin(async move {
                if on { d.power_on().await } else { d.power_off().await }
            })),
            reply,
        )
    })
}

/// Set a static colour, stopping any running mode.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_color(handle: *mut LotusHandle, r: u8, g: u8, b: u8) -> c_int {
    let h = with_handle!(handle);
    h.call(|reply| {
        Job::Command(Box::new(move |d| Box::pin(async move { d.set_color(r, g, b).await })), reply)
    })
}

/// Set brightness, 0–100.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_brightness(handle: *mut LotusHandle, level: u8) -> c_int {
    let h = with_handle!(handle);
    h.call(|reply| {
        Job::Command(Box::new(move |d| Box::pin(async move { d.set_brightness(level).await })), reply)
    })
}

/// Set animation speed, 0–100.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_speed(handle: *mut LotusHandle, level: u8) -> c_int {
    let h = with_handle!(handle);
    h.call(|reply| {
        Job::Command(Box::new(move |d| Box::pin(async move { d.set_speed(level).await })), reply)
    })
}

/// Start a firmware animation by opcode (`0x80`–`0x9C`).
///
/// These keep running after the host disconnects, which is what you want on
/// Android when the screen locks.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_hw_mode(handle: *mut LotusHandle, opcode: u8, speed: u8) -> c_int {
    let h = with_handle!(handle);
    let Some(mode) = HWMode::from_code(opcode) else {
        set_error(format!("no firmware animation with opcode {opcode:#04x} (valid: 0x80-0x9C)"));
        return LOTUS_ERR_BAD_ARGUMENT;
    };
    h.call(|reply| {
        Job::Command(Box::new(move |d| Box::pin(async move { d.set_hw_mode(mode, speed).await })), reply)
    })
}

/// Start a named mode (`"rainbow"`, `"music"`, `"ambient"`, `"strobe_7_color"`, …).
///
/// Replaces any running mode. Returns immediately; the mode runs until
/// [`lotus_stop_mode`] or another call replaces it.
///
/// # Safety
/// `handle` must be live and `name` a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_start_mode(
    handle: *mut LotusHandle,
    name: *const c_char,
) -> c_int {
    let h = with_handle!(handle);
    if name.is_null() {
        set_error("mode name is NULL");
        return LOTUS_ERR_BAD_ARGUMENT;
    }
    let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
        set_error("mode name is not valid UTF-8");
        return LOTUS_ERR_BAD_ARGUMENT;
    };
    let cfg = h.config.lock().map(|c| c.clone()).unwrap_or_default();
    let Some(mc) = ModeConfig::from_name(name, &cfg) else {
        set_error(format!("unknown mode '{name}'"));
        return LOTUS_ERR_BAD_ARGUMENT;
    };
    if let Some(feat) = mc.required_feature() {
        set_error(format!("mode '{name}' needs the '{feat}' feature, which this build lacks"));
        return LOTUS_ERR_BAD_ARGUMENT;
    }
    h.call(|reply| Job::StartMode(mc, reply))
}

/// Stop the running mode, leaving the strip as it is.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_stop_mode(handle: *mut LotusHandle) -> c_int {
    let h = with_handle!(handle);
    h.call(Job::StopMode)
}

/// Replace the configuration used to resolve mode names, as a JSON document
/// with the same shape as `config.json`.
///
/// # Safety
/// `handle` must be live and `json` a valid NUL-terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_set_config_json(
    handle: *mut LotusHandle,
    json: *const c_char,
) -> c_int {
    let h = with_handle!(handle);
    if json.is_null() {
        set_error("config JSON is NULL");
        return LOTUS_ERR_BAD_ARGUMENT;
    }
    let Ok(text) = (unsafe { CStr::from_ptr(json) }).to_str() else {
        set_error("config JSON is not valid UTF-8");
        return LOTUS_ERR_BAD_ARGUMENT;
    };
    match serde_json::from_str::<Config>(text) {
        Ok(cfg) => {
            if let Ok(mut slot) = h.config.lock() {
                *slot = cfg;
            }
            clear_error();
            LOTUS_OK
        }
        Err(e) => {
            set_error(format!("invalid config JSON: {e}"));
            LOTUS_ERR_BAD_ARGUMENT
        }
    }
}

// ── Introspection ─────────────────────────────────────────────────────────────

/// Scan for strips and return a JSON array of `{name, address, rssi}`.
///
/// Blocks for `timeout_secs`. Returns `NULL` on failure. Free with
/// [`lotus_string_free`].
#[unsafe(no_mangle)]
pub extern "C" fn lotus_scan_json(timeout_secs: f32) -> *mut c_char {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(e) => {
            set_error(format!("cannot start runtime: {e}"));
            return std::ptr::null_mut();
        }
    };
    let found = rt.block_on(BLEDOMDevice::scan(std::time::Duration::from_secs_f32(
        timeout_secs.max(0.5),
    )));
    match found.and_then(|f| Ok(serde_json::to_string(&f)?)) {
        Ok(json) => {
            clear_error();
            out_string(json)
        }
        Err(e) => {
            set_error(e.to_string());
            std::ptr::null_mut()
        }
    }
}

/// Current shadow state as JSON. Free with [`lotus_string_free`].
///
/// Reflects what we have sent the strip; the hardware does not report back.
///
/// # Safety
/// `handle` must be a live handle from [`lotus_connect`].
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lotus_state_json(handle: *mut LotusHandle) -> *mut c_char {
    // State lives on the device, which lives on the worker thread; ask for it
    // through the same job channel so there is no shared-mutable access here.
    let h = match unsafe { handle.as_ref() } {
        Some(h) => h,
        None => {
            set_error("handle is NULL");
            return std::ptr::null_mut();
        }
    };
    let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let sink = slot.clone();
    let rc = h.call(|reply| {
        Job::Command(
            Box::new(move |d| {
                Box::pin(async move {
                    let json = serde_json::to_string(&d.state())?;
                    *sink.lock().unwrap() = Some(json);
                    Ok(())
                })
            }),
            reply,
        )
    });
    if rc != LOTUS_OK {
        return std::ptr::null_mut();
    }
    let json = slot.lock().ok().and_then(|mut s| s.take());
    json.map(out_string).unwrap_or(std::ptr::null_mut())
}

/// JSON array of every mode name this build can run. Free with
/// [`lotus_string_free`].
#[unsafe(no_mangle)]
pub extern "C" fn lotus_modes_json() -> *mut c_char {
    let cfg = Config::default();
    let mut names: Vec<serde_json::Value> = Vec::new();
    for name in ModeConfig::NAMES {
        let available = ModeConfig::from_name(name, &cfg)
            .map(|m| m.required_feature().is_none())
            .unwrap_or(false);
        names.push(serde_json::json!({
            "name": name,
            "description": ModeConfig::describe(name),
            "kind": "software",
            "available": available,
        }));
    }
    for m in HWMode::ALL {
        names.push(serde_json::json!({
            "name": m.name(),
            "description": m.label(),
            "kind": "firmware",
            "available": true,
            "opcode": m.code(),
        }));
    }
    match serde_json::to_string(&names) {
        Ok(json) => out_string(json),
        Err(e) => {
            set_error(e.to_string());
            std::ptr::null_mut()
        }
    }
}

/// Library version string, e.g. `"3.0.0"`. Statically allocated; do not free.
#[unsafe(no_mangle)]
pub extern "C" fn lotus_version() -> *const c_char {
    concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr() as *const c_char
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn null_handles_are_rejected_not_dereferenced() {
        unsafe {
            assert_eq!(lotus_power(std::ptr::null_mut(), 1), LOTUS_ERR_NULL_HANDLE);
            assert_eq!(lotus_color(std::ptr::null_mut(), 1, 2, 3), LOTUS_ERR_NULL_HANDLE);
            assert_eq!(lotus_brightness(std::ptr::null_mut(), 50), LOTUS_ERR_NULL_HANDLE);
            assert_eq!(lotus_stop_mode(std::ptr::null_mut()), LOTUS_ERR_NULL_HANDLE);
            assert!(lotus_state_json(std::ptr::null_mut()).is_null());
            // Freeing NULL must be a no-op, not a crash.
            lotus_free(std::ptr::null_mut());
            lotus_string_free(std::ptr::null_mut());
        }
    }

    #[test]
    fn error_messages_are_readable_after_a_failure() {
        unsafe {
            assert_eq!(lotus_power(std::ptr::null_mut(), 1), LOTUS_ERR_NULL_HANDLE);
            let msg = lotus_last_error();
            assert!(!msg.is_null());
            assert!(CStr::from_ptr(msg).to_str().unwrap().contains("NULL"));
        }
    }

    #[test]
    fn version_is_a_valid_c_string() {
        let v = unsafe { CStr::from_ptr(lotus_version()) }.to_str().unwrap();
        assert_eq!(v, env!("CARGO_PKG_VERSION"));
    }

    /// The mode list is what a GUI builds its buttons from, so it must be
    /// valid JSON and must cover both mode families.
    #[test]
    fn mode_list_is_valid_json_covering_both_families() {
        let ptr = lotus_modes_json();
        assert!(!ptr.is_null());
        let json = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned();
        unsafe { lotus_string_free(ptr) };

        let parsed: Vec<serde_json::Value> = serde_json::from_str(&json).expect("valid JSON");
        assert!(parsed.iter().any(|m| m["kind"] == "software"));
        assert!(parsed.iter().any(|m| m["kind"] == "firmware"));
        assert!(parsed.iter().any(|m| m["name"] == "rainbow"));
        assert!(parsed.iter().any(|m| m["name"] == "strobe_7_color"));
        // Every firmware entry carries the opcode a caller needs for lotus_hw_mode.
        for m in parsed.iter().filter(|m| m["kind"] == "firmware") {
            let op = m["opcode"].as_u64().expect("opcode present");
            assert!((0x80..=0x9C).contains(&op), "opcode {op:#x} out of range");
        }
    }
}
