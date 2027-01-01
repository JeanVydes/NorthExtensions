//! Interactive PTY read, wait, write, key, interrupt, and resize operations
//! over existing [`super::JobRegistry`] entries and per-correlation isolation.

use super::super::bridge::{key_to_sdk, projection_to_wire, pty_size_to_sdk, view_to_sdk};
use super::JobRegistry;
use super::control::visible_to;
use super::table::JobState;
use crate::contract::{JobId, PtySize, ShellControlKey, ShellError, ShellProjection, TerminalView};
use norte_core::{Cancellation, CorrelationId};
use norte_tools::TerminalControlError;
use north_tools::context_scope::ToolSessionScope;
use std::time::Duration;

fn map_control_error(error: &TerminalControlError) -> ShellError {
    match error {
        TerminalControlError::NotPty => ShellError::NotPty,
        TerminalControlError::WriteTooLarge { limit } => {
            ShellError::WriteTooLarge { limit: *limit }
        }
        TerminalControlError::Backpressure => ShellError::Backpressure,
        TerminalControlError::Closed => ShellError::Closed,
    }
}

impl JobRegistry {
    /// Reads an incremental bounded projection from a running or retained PTY job.
    pub(crate) fn read_projection(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
        cursor: u64,
        max_bytes: Option<usize>,
        view: TerminalView,
    ) -> Result<ShellProjection, ShellError> {
        let reader = {
            let mut table = self.lock_table()?;
            table.evict(&self.config);
            let entry = table
                .entries
                .get(&id)
                .filter(|e| visible_to(scope, caller, e))
                .ok_or(ShellError::NotFound)?;
            match &entry.state {
                JobState::Running { terminal, .. } | JobState::Finished { terminal, .. } => {
                    terminal.clone().ok_or(ShellError::NotPty)?
                }
            }
        };
        Ok(projection_to_wire(reader.read(
            cursor,
            max_bytes,
            view_to_sdk(view),
        )))
    }

    /// Waits up to `timeout` (or `cancellation`) for bytes past `cursor` or EOF.
    /// Cancelling `cancellation` never cancels the observed job.
    pub(crate) async fn wait_output(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        cancellation: &Cancellation,
        id: JobId,
        cursor: u64,
        timeout: Duration,
    ) -> Result<(bool, u64), ShellError> {
        let reader = {
            let mut table = self.lock_table()?;
            table.evict(&self.config);
            let entry = table
                .entries
                .get(&id)
                .filter(|e| visible_to(scope, caller, e))
                .ok_or(ShellError::NotFound)?;
            match &entry.state {
                JobState::Running { terminal, .. } | JobState::Finished { terminal, .. } => {
                    terminal.clone().ok_or(ShellError::NotPty)?
                }
            }
        };
        let ready = reader.wait_output(cursor, timeout, cancellation).await;
        if !ready && cancellation.is_cancelled() {
            return Err(ShellError::Cancelled);
        }
        Ok((ready, reader.cursor()))
    }

    /// Sends raw bytes to an active PTY job without logging input contents.
    pub(crate) fn write_input(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
        bytes: Vec<u8>,
    ) -> Result<(), ShellError> {
        let control = self.active_control(scope, caller, id)?;
        control
            .write_input(bytes)
            .map_err(|e| map_control_error(&e))
    }

    /// Sends a typed control key to an active PTY job.
    pub(crate) fn send_key(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
        key: ShellControlKey,
    ) -> Result<(), ShellError> {
        let control = self.active_control(scope, caller, id)?;
        control
            .send_key(key_to_sdk(key))
            .map_err(|e| map_control_error(&e))
    }

    /// Sends `Ctrl+C` without cancelling the job handle.
    pub(crate) fn interrupt(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
    ) -> Result<(), ShellError> {
        let control = self.active_control(scope, caller, id)?;
        control.interrupt().map_err(|e| map_control_error(&e))
    }

    /// Resizes an active PTY job and its virtual screen projection.
    pub(crate) fn resize(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
        size: PtySize,
    ) -> Result<(), ShellError> {
        let control = self.active_control(scope, caller, id)?;
        control
            .resize(pty_size_to_sdk(size))
            .map_err(|e| map_control_error(&e))
    }

    fn active_control(
        &self,
        scope: Option<&ToolSessionScope>,
        caller: Option<CorrelationId>,
        id: JobId,
    ) -> Result<norte_tools::TerminalControl, ShellError> {
        let mut table = self.lock_table()?;
        table.evict(&self.config);
        let entry = table
            .entries
            .get(&id)
            .filter(|e| visible_to(scope, caller, e))
            .ok_or(ShellError::NotFound)?;
        match &entry.state {
            JobState::Running { control, .. } => control.clone().ok_or(ShellError::NotPty),
            JobState::Finished { terminal, .. } => {
                if terminal.is_some() {
                    Err(ShellError::Closed)
                } else {
                    Err(ShellError::NotPty)
                }
            }
        }
    }
}
