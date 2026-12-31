//! Crash-atomic multi-segment migration plan persistence and startup replay.

use super::filesystem::{
    backend, create_exclusive, entry_names, open_read, sync_dir, write_and_sync,
};
use super::layout::Layout;
use super::locking::acquire_commit;
use north_conversations::{ConversationId, StorageOperation, StoreError, Wait};
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

const PLAN_PREFIX: &str = "migrate-";
const PLAN_SUFFIX: &str = ".plan";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MigrationStep {
    pub(super) staged_name: String,
    pub(super) target_name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct MigrationPlan {
    pub(super) conversation: String,
    pub(super) steps: Vec<MigrationStep>,
}

pub(super) fn plan_path(layout: &Layout, conversation: ConversationId) -> PathBuf {
    layout
        .staging()
        .join(format!("{PLAN_PREFIX}{conversation}{PLAN_SUFFIX}"))
}

pub(super) fn write_plan(
    layout: &Layout,
    conversation: ConversationId,
    plan: &MigrationPlan,
) -> Result<PathBuf, StoreError> {
    let path = plan_path(layout, conversation);
    let _ = std::fs::remove_file(&path);
    let bytes =
        serde_json::to_vec(plan).map_err(|err| backend(StorageOperation::Write, err.into()))?;
    let mut file = create_exclusive(&path)?;
    if let Err(err) = write_and_sync(&mut file, &bytes) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
    drop(file);
    sync_dir(&layout.staging())?;
    Ok(path)
}

/// Applies `plan` when the caller already holds the conversation commit lock.
pub(super) fn apply_plan_locked(
    layout: &Layout,
    conv: ConversationId,
    plan: &MigrationPlan,
) -> Result<(), StoreError> {
    let conv_dir = layout.conversation_dir(conv);
    for step in &plan.steps {
        let staged = layout.staging().join(&step.staged_name);
        let target = conv_dir.join(&step.target_name);
        if staged.exists() {
            std::fs::rename(&staged, &target)
                .map_err(|err| backend(StorageOperation::Rename, err))?;
        }
    }
    sync_dir(&conv_dir)?;
    let _ = std::fs::remove_file(plan_path(layout, conv));
    sync_dir(&layout.staging())?;
    layout.closed_cache().invalidate_conversation(conv);
    Ok(())
}

fn cleanup_plan_and_staged(layout: &Layout, conv: ConversationId, plan: &MigrationPlan) {
    for step in &plan.steps {
        let _ = std::fs::remove_file(layout.staging().join(&step.staged_name));
    }
    let _ = std::fs::remove_file(plan_path(layout, conv));
    let _ = sync_dir(&layout.staging());
}

/// Replays any incomplete `migrate-{conv}.plan` manifests left by a crash
/// during multi-segment rename publication, acquiring each conversation's
/// commit lock non-blockingly and discarding orphaned/retired plans.
pub(crate) fn replay_migration_plans(layout: &Layout) {
    let Ok(names) = entry_names(&layout.staging()) else {
        return;
    };
    let zero_wait = Wait::new(Duration::ZERO);
    for name in names {
        if !name.starts_with(PLAN_PREFIX) || !name.ends_with(PLAN_SUFFIX) {
            continue;
        }
        let path = layout.staging().join(&name);
        let Ok(mut file) = open_read(&path) else {
            continue;
        };
        let mut buf = Vec::new();
        if file.read_to_end(&mut buf).is_err() {
            continue;
        }
        let Ok(plan) = serde_json::from_slice::<MigrationPlan>(&buf) else {
            continue;
        };
        let Ok(conv) = ConversationId::from_str(&plan.conversation) else {
            continue;
        };
        let Ok(_guard) = acquire_commit(&layout.commit_lock(conv), &zero_wait) else {
            continue;
        };
        if layout.retired_marker(conv).exists() || !layout.conversation_dir(conv).exists() {
            cleanup_plan_and_staged(layout, conv, &plan);
            continue;
        }
        let _ = apply_plan_locked(layout, conv, &plan);
    }
}
