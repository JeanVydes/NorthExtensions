//! Stable wire representations of shell modes, terminal keys and projections.
//!
//! These mirror the public Norte SDK value types used by `north-shell`
//! without linking the SDK or any tool implementation into clients.

#![expect(
    clippy::disallowed_macros,
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "Schemars generates the wire schema for typed boundary DTOs"
)]

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Process I/O backend selected for one shell invocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShellMode {
    /// Separate stdin, stdout, and stderr OS pipes (default).
    #[default]
    Pipes,
    /// Interactive pseudoterminal (PTY) with combined terminal output stream.
    Pty,
}

/// Terminal dimensions in character cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PtySize {
    /// Number of visible terminal rows (clamped to host ceiling, minimum 1).
    pub rows: u16,
    /// Number of visible terminal columns (clamped to host ceiling, minimum 1).
    pub cols: u16,
}

impl Default for PtySize {
    fn default() -> Self {
        Self { rows: 24, cols: 80 }
    }
}

/// How a shell invocation ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ShellCode {
    /// The process exited zero and its output was read whole.
    Success,
    /// The process exited non-zero, of its own accord.
    NonZeroExit,
    /// The process died from a signal the executor did not send.
    Signaled,
    /// The host's time bound was reached and the process group was killed.
    Timeout,
    /// The caller cancelled and the process group was killed.
    Cancelled,
    /// The caller stopped waiting and the process was left running.
    Detached,
    /// The request itself could not be served.
    InvalidInput,
    /// The requested capability is disabled or unsupported here.
    Unsupported,
    /// The process never started.
    SpawnFailed,
    /// The executor could not spawn, wait for, or read the process.
    IoError,
}

/// Canonical interactive keys and control sequences sent to a PTY process.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ShellControlKey {
    /// Carriage return (`\r`).
    Enter,
    /// Horizontal tab (`\t`).
    Tab,
    /// Escape (`\x1b`).
    Escape,
    /// DEL / Backspace (`\x7f`).
    Backspace,
    /// Delete forward (`\x1b[3~`).
    Delete,
    /// Arrow up (`\x1b[A`).
    Up,
    /// Arrow down (`\x1b[B`).
    Down,
    /// Arrow right (`\x1b[C`).
    Right,
    /// Arrow left (`\x1b[D`).
    Left,
    /// Home (`\x1b[H`).
    Home,
    /// End (`\x1b[F`).
    End,
    /// Page up (`\x1b[5~`).
    PageUp,
    /// Page down (`\x1b[6~`).
    PageDown,
    /// Interrupt foreground process group (`\x03`).
    CtrlC,
    /// End-of-transmission (`\x04`).
    CtrlD,
    /// Suspend foreground process group (`\x1a`).
    CtrlZ,
    /// Redraw screen (`\x0c`).
    CtrlL,
    /// Quit foreground process group (`\x1c`).
    CtrlBackslash,
}

/// Which projection of the canonical redacted output stream to read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TerminalView {
    /// Redacted bytes read incrementally from the cursor.
    Raw,
    /// Lossy UTF-8 text view read incrementally from the cursor.
    #[default]
    Text,
    /// Virtual terminal screen state interpreted by `vt100`.
    Screen,
}

/// Bounded projection returned by incremental terminal reads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "view", rename_all = "snake_case")]
pub enum ShellProjection {
    /// Redacted raw byte slice from the canonical output stream.
    Raw {
        /// Bytes returned starting at the requested cursor (or `base` on gap).
        bytes: Vec<u8>,
        /// Cursor to pass on the next incremental read.
        next_cursor: u64,
        /// Whether bytes before the requested cursor had already been evicted.
        gap: bool,
        /// Whether the output stream reached EOF.
        eof: bool,
        /// Whether the reader was aborted or interrupted before clean EOF.
        #[serde(default)]
        interrupted: bool,
    },
    /// Lossy UTF-8 text slice from the canonical output stream.
    Text {
        /// Redacted text starting at the requested cursor (or `base` on gap).
        text: String,
        /// Cursor to pass on the next incremental read.
        next_cursor: u64,
        /// Whether bytes before the requested cursor had already been evicted.
        gap: bool,
        /// Whether the output stream reached EOF.
        eof: bool,
        /// Whether the reader was aborted or interrupted before clean EOF.
        #[serde(default)]
        interrupted: bool,
    },
    /// Interpreted virtual terminal screen grid state.
    Screen {
        /// Plain-text rendering of the visible terminal grid.
        contents: String,
        /// Visible row count.
        rows: u16,
        /// Visible column count.
        cols: u16,
        /// Zero-based cursor row.
        cursor_row: u16,
        /// Zero-based cursor column.
        cursor_col: u16,
        /// Whether the alternate screen buffer is active.
        alternate_screen: bool,
        /// Whether `contents` was truncated to fit the read bound.
        #[serde(default)]
        truncated: bool,
        /// Current total stream cursor.
        next_cursor: u64,
        /// Whether bytes before the requested cursor had already been evicted.
        gap: bool,
        /// Whether the output stream reached EOF.
        eof: bool,
        /// Whether the reader was aborted or interrupted before clean EOF.
        #[serde(default)]
        interrupted: bool,
    },
}
