//! Diagnostics that survive a windowless build.
//!
//! `led_app` built with the tray runs under the Windows GUI subsystem, so it
//! has no console and anything written to stderr is discarded. A background app
//! nobody can diagnose is worse than a noisy one, so messages also go to a file
//! when one is configured.
//!
//! Nothing here is on a hot path — these are link-level events, a handful per
//! session — so a mutex and an unbuffered write are the right trade.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

static LOG_FILE: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Start appending diagnostics to `path` as well as stderr.
///
/// Call once at startup. Failing to open the file is not worth reporting —
/// stderr still works wherever it goes.
pub fn set_log_file(path: impl AsRef<Path>) {
    if let Ok(mut slot) = LOG_FILE.lock() {
        *slot = Some(path.as_ref().to_path_buf());
    }
}

/// Record one diagnostic line.
pub fn write(message: &str) {
    eprintln!("{message}");

    let path = match LOG_FILE.lock() {
        Ok(slot) => slot.clone(),
        Err(_) => None,
    };
    let Some(path) = path else { return };
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(file, "{message}");
    }
}

/// `log!("thing happened: {e}")` — same formatting as `println!`.
#[macro_export]
macro_rules! log {
    ($($arg:tt)*) => {
        $crate::log::write(&format!($($arg)*))
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_reach_the_configured_file() {
        let path = std::env::temp_dir().join("lotus_led_log_test.log");
        std::fs::remove_file(&path).ok();
        set_log_file(&path);

        crate::log!("link dropped: {}", 42);
        let written = std::fs::read_to_string(&path).expect("log file");
        assert!(written.contains("link dropped: 42"), "got: {written}");

        // Leave the global clean for any other test in this binary.
        if let Ok(mut slot) = LOG_FILE.lock() {
            *slot = None;
        }
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn writing_without_a_file_configured_does_not_panic() {
        crate::log::write("no file configured, stderr only");
    }
}
