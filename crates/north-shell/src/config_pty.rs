//! Strict TOML configuration for the optional `[pty]` section of `north-shell`.

use norte_tools::{PtyLimits, PtySize};
use north_extension_api::ExtensionError;
use serde::Deserialize;

const MAX_ROWS: u16 = 200;
const MAX_COLS: u16 = 400;
const MAX_SCROLLBACK: usize = 10_000;
const MAX_WRITE_BYTES: usize = 1024 * 1024;
const MAX_PENDING_WRITE_BYTES: usize = 4 * 1024 * 1024;
const MAX_READ_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RawPty {
    enabled: Option<bool>,
    default_rows: Option<u16>,
    default_cols: Option<u16>,
    max_rows: Option<u16>,
    max_cols: Option<u16>,
    max_scrollback: Option<usize>,
    max_write_bytes: Option<usize>,
    max_pending_write_bytes: Option<usize>,
    max_read_chunk_bytes: Option<usize>,
}

fn bounded_u16(value: u16, max: u16, name: &str) -> Result<u16, ExtensionError> {
    if value == 0 || value > max {
        return Err(ExtensionError::message(format!(
            "{name} must be in 1..={max}"
        )));
    }
    Ok(value)
}

pub(super) fn apply(
    raw: &RawPty,
    max_output_bytes: usize,
    bounded_usize: fn(usize, usize, &str) -> Result<usize, ExtensionError>,
) -> Result<PtyLimits, ExtensionError> {
    let mut pty = PtyLimits::default();
    if let Some(enabled) = raw.enabled {
        pty.enabled = enabled;
    }
    if let Some(rows) = raw.max_rows {
        pty.max_rows = bounded_u16(rows, MAX_ROWS, "pty.max_rows")?;
    }
    if let Some(cols) = raw.max_cols {
        pty.max_cols = bounded_u16(cols, MAX_COLS, "pty.max_cols")?;
    }
    let default_rows = match raw.default_rows {
        Some(rows) => bounded_u16(rows, MAX_ROWS, "pty.default_rows")?,
        None => pty.default_size.rows.min(pty.max_rows),
    };
    let default_cols = match raw.default_cols {
        Some(cols) => bounded_u16(cols, MAX_COLS, "pty.default_cols")?,
        None => pty.default_size.cols.min(pty.max_cols),
    };
    if default_rows > pty.max_rows || default_cols > pty.max_cols {
        return Err(ExtensionError::message(
            "pty default dimensions must not exceed pty.max_rows/max_cols",
        ));
    }
    pty.default_size = PtySize {
        rows: default_rows,
        cols: default_cols,
    };
    if let Some(scrollback) = raw.max_scrollback {
        pty.max_scrollback = bounded_usize(scrollback, MAX_SCROLLBACK, "pty.max_scrollback")?;
    }
    if let Some(bytes) = raw.max_write_bytes {
        pty.max_write_bytes = bounded_usize(bytes, MAX_WRITE_BYTES, "pty.max_write_bytes")?;
    }
    if let Some(bytes) = raw.max_pending_write_bytes {
        pty.max_pending_write_bytes = bounded_usize(
            bytes,
            MAX_PENDING_WRITE_BYTES,
            "pty.max_pending_write_bytes",
        )?;
    }
    if pty.max_write_bytes > pty.max_pending_write_bytes {
        return Err(ExtensionError::message(
            "pty.max_write_bytes must not exceed pty.max_pending_write_bytes",
        ));
    }
    if let Some(bytes) = raw.max_read_chunk_bytes {
        pty.max_read_chunk_bytes =
            bounded_usize(bytes, MAX_READ_CHUNK_BYTES, "pty.max_read_chunk_bytes")?;
    }
    // C8.1-R07: only constrain PTY read chunk against capture cap when PTY is enabled,
    // so traditional pipe configs with max_capture_bytes < 64 KiB remain valid.
    if pty.enabled && pty.max_read_chunk_bytes > max_output_bytes {
        return Err(ExtensionError::message(
            "pty.max_read_chunk_bytes must not exceed output.max_capture_bytes",
        ));
    }
    Ok(pty)
}
