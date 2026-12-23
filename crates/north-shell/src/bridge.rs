//! Conversions between the stable shell wire contract and Norte SDK types.
use norte_tools::{
    PtySize as SdkPtySize, ShellCode as SdkCode, ShellControlKey as SdkKey, ShellMode as SdkMode,
    ShellProjection as SdkProjection, TerminalView as SdkView,
};
use north_shell_contract::{
    PtySize, ShellCode, ShellControlKey, ShellMode, ShellProjection, TerminalView,
};

pub(super) fn mode_to_wire(value: SdkMode) -> ShellMode {
    match value {
        SdkMode::Pipes => ShellMode::Pipes,
        SdkMode::Pty => ShellMode::Pty,
    }
}

pub(super) fn code_to_wire(value: SdkCode) -> ShellCode {
    match value {
        SdkCode::Success => ShellCode::Success,
        SdkCode::NonZeroExit => ShellCode::NonZeroExit,
        SdkCode::Signaled => ShellCode::Signaled,
        SdkCode::Timeout => ShellCode::Timeout,
        SdkCode::Cancelled => ShellCode::Cancelled,
        SdkCode::Detached => ShellCode::Detached,
        SdkCode::InvalidInput => ShellCode::InvalidInput,
        SdkCode::Unsupported => ShellCode::Unsupported,
        SdkCode::SpawnFailed => ShellCode::SpawnFailed,
        _ => ShellCode::IoError,
    }
}

pub(super) fn pty_size_to_sdk(value: PtySize) -> SdkPtySize {
    SdkPtySize {
        rows: value.rows,
        cols: value.cols,
    }
}

pub(super) fn key_to_sdk(value: ShellControlKey) -> SdkKey {
    match value {
        ShellControlKey::Enter => SdkKey::Enter,
        ShellControlKey::Tab => SdkKey::Tab,
        ShellControlKey::Escape => SdkKey::Escape,
        ShellControlKey::Backspace => SdkKey::Backspace,
        ShellControlKey::Delete => SdkKey::Delete,
        ShellControlKey::Up => SdkKey::Up,
        ShellControlKey::Down => SdkKey::Down,
        ShellControlKey::Right => SdkKey::Right,
        ShellControlKey::Left => SdkKey::Left,
        ShellControlKey::Home => SdkKey::Home,
        ShellControlKey::End => SdkKey::End,
        ShellControlKey::PageUp => SdkKey::PageUp,
        ShellControlKey::PageDown => SdkKey::PageDown,
        ShellControlKey::CtrlC => SdkKey::CtrlC,
        ShellControlKey::CtrlD => SdkKey::CtrlD,
        ShellControlKey::CtrlZ => SdkKey::CtrlZ,
        ShellControlKey::CtrlL => SdkKey::CtrlL,
        ShellControlKey::CtrlBackslash => SdkKey::CtrlBackslash,
    }
}

pub(super) fn view_to_sdk(value: TerminalView) -> SdkView {
    match value {
        TerminalView::Raw => SdkView::Raw,
        TerminalView::Text => SdkView::Text,
        TerminalView::Screen => SdkView::Screen,
    }
}

pub(super) fn projection_to_wire(value: SdkProjection) -> ShellProjection {
    match value {
        SdkProjection::Raw {
            bytes,
            next_cursor,
            gap,
            eof,
            interrupted,
        } => ShellProjection::Raw {
            bytes,
            next_cursor,
            gap,
            eof,
            interrupted,
        },
        SdkProjection::Text {
            text,
            next_cursor,
            gap,
            eof,
            interrupted,
        } => ShellProjection::Text {
            text,
            next_cursor,
            gap,
            eof,
            interrupted,
        },
        SdkProjection::Screen {
            contents,
            rows,
            cols,
            cursor_row,
            cursor_col,
            alternate_screen,
            truncated,
            next_cursor,
            gap,
            eof,
            interrupted,
        } => ShellProjection::Screen {
            contents,
            rows,
            cols,
            cursor_row,
            cursor_col,
            alternate_screen,
            truncated,
            next_cursor,
            gap,
            eof,
            interrupted,
        },
    }
}
