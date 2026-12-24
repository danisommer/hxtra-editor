//! Protocol, preset and backup library for the HX Stomp running HXtra.
//!
//! Layers, bottom up: [`link`] (USB bulk endpoints), [`transport`] (packet
//! framing), [`stream`] (sequence, window, heartbeat), [`session`] (channels
//! multiplexed on one link), [`msg`] (MessagePack requests and replies),
//! [`stomp`] (the editor and librarian commands), [`preset`], [`snapshot`]
//! and [`backup`].

pub mod backup;
pub mod catalog;
pub mod chain;
pub mod demo;
pub mod device;
pub mod error;
pub mod extract;
pub mod globals;
pub mod link;
pub mod midi;
pub mod msg;
pub mod nam;
pub mod notify;
pub mod preset;
pub mod propagate;
pub mod restore;
pub mod session;
pub mod sim;
pub mod snapshot;
pub mod stomp;
pub mod stream;
pub mod transport;

pub use error::{Error, Result};

static TRACE_FILE: std::sync::OnceLock<std::fs::File> = std::sync::OnceLock::new();

/// Send the trace to a new file at `path` from now on, creating its folder. Only the first
/// call takes effect.
pub fn trace_to(path: &std::path::Path) -> std::io::Result<()> {
    path.parent().map_or(Ok(()), std::fs::create_dir_all)?;
    let file = std::fs::File::create(path)?;
    TRACE_FILE.get_or_init(|| file);
    Ok(())
}

/// Whether there is a trace file or `HXS_TRACE` is set: connection steps and requests are
/// then recorded.
pub fn tracing() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    TRACE_FILE.get().is_some() || *ON.get_or_init(|| std::env::var_os("HXS_TRACE").is_some())
}

/// Write a line to the trace file, else to stderr. A failed write is dropped: tracing must
/// not stop the work it records.
#[doc(hidden)]
pub fn emit_trace(line: std::fmt::Arguments) {
    use std::io::Write;
    match TRACE_FILE.get() {
        Some(mut file) => drop(writeln!(file, "{line}")),
        None => eprintln!("{line}"),
    }
}

/// Record a timestamped line when [`tracing`] is on.
#[macro_export]
macro_rules! trace {
    ($($arg:tt)*) => {
        if $crate::tracing() {
            let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            $crate::emit_trace(format_args!("[hxs {}.{:03}] {}", t.as_secs() % 100_000, t.subsec_millis(), format_args!($($arg)*)));
        }
    };
}
