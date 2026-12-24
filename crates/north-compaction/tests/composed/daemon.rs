//! Real daemon process control for composed compaction tests.

use super::support::{R, TOKEN};
use std::net::SocketAddr;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

pub(super) struct Daemon {
    child: Child,
    lines: Receiver<String>,
}

pub(super) fn spawn(artifact: &Path, config: &Path) -> R<Daemon> {
    let mut child = Command::new(artifact)
        .arg("--config")
        .arg(config)
        .env("NORTH_DAEMON_TOKEN", TOKEN)
        .env("OPENAI_API_KEY", "fixture-key")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let stderr = child.stderr.take().ok_or("stderr pipe")?;
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        use std::io::{BufRead, BufReader};
        for line in BufReader::new(stderr).lines() {
            match line {
                Ok(text) => {
                    if sender.send(text).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });
    Ok(Daemon {
        child,
        lines: receiver,
    })
}

impl Daemon {
    pub(super) fn ready_address(&mut self) -> R<SocketAddr> {
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(120))
            .ok_or("deadline")?;
        let mut seen = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!("readiness timed out: {}", seen.join(" | ")).into());
            }
            match self.lines.recv_timeout(remaining) {
                Ok(line) => {
                    if let Some((_, address)) = line.split_once("ready http://") {
                        return Ok(address.trim().parse()?);
                    }
                    seen.push(line);
                }
                Err(error) => {
                    seen.extend(self.lines.try_iter());
                    return Err(format!("daemon exited: {error}: {}", seen.join(" | ")).into());
                }
            }
        }
    }

    pub(super) fn terminate(&mut self) -> R<ExitStatus> {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()?;
        if !status.success() {
            return Err("kill failed".into());
        }
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(60))
            .ok_or("deadline")?;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let _ = self.child.kill();
                return Err("daemon did not exit".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(super) fn seed_conversation(
    instance: &north_extension_host::InstanceRoot,
    id: north_conversations::ConversationId,
) -> R {
    use north_conversations::{
        ConversationName, ConversationStore, CreateConversation, OperationId, Wait,
    };
    use north_conversations_jsonl::{StorageBackend, StorageConfig, storage::jsonl::JsonlStore};
    use std::num::{NonZeroU64, NonZeroUsize};
    let dir = instance.extension_dir(&north_extension_api::ExtensionId::new(
        "north.conversations",
    )?);
    let store = JsonlStore::open(
        &dir,
        StorageConfig {
            backend: StorageBackend::Jsonl,
            max_record_bytes: NonZeroUsize::new(8 * 1024 * 1024).ok_or("record bound")?,
            max_transaction_bytes: NonZeroUsize::new(16 * 1024 * 1024).ok_or("tx bound")?,
            max_segment_records: NonZeroU64::new(1024).ok_or("segment bound")?,
        },
    )?;
    store.create(
        CreateConversation {
            id,
            operation_id: OperationId::generate(),
            name: ConversationName::new("compaction-witness")?,
            messages: Vec::new(),
        },
        &Wait::new(Duration::from_secs(5)),
    )?;
    Ok(())
}
