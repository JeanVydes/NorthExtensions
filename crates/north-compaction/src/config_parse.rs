//! Strict TOML deserialization DTOs for [`CompactionConfig`].

use crate::config::{BackgroundFallback, CompactionAuthority, CompactionConfig, StrategyMode};
use crate::error::CompactionError;
use north_conversations::ConversationId;
use north_extension_api::ExtensionId;
use serde::Deserialize;
use std::num::{NonZeroU32, NonZeroU64, NonZeroUsize};
use std::str::FromStr;
use std::time::Duration;

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RootDoc {
    compaction: Option<CompactionDoc>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct CompactionDoc {
    enabled: Option<bool>,
    strategy: Option<StrategyMode>,
    model_binding: Option<String>,
    keep_recent_messages: Option<usize>,
    background: Option<BackgroundDoc>,
    boundary: Option<BoundaryDoc>,
    budget: Option<BudgetDoc>,
    limits: Option<LimitsDoc>,
    authority: Option<AuthorityDoc>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct AuthorityDoc {
    #[serde(default)]
    manager_consumers: Vec<String>,
    #[serde(default)]
    allow_all_conversations: bool,
    #[serde(default)]
    conversations: Vec<String>,
    #[serde(default)]
    allow_global_status: bool,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackgroundDoc {
    prepare_at: Option<f64>,
    apply_at: Option<f64>,
    fallback: Option<BackgroundFallback>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BoundaryDoc {
    trigger_at: Option<f64>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct BudgetDoc {
    host_context_ceiling: Option<u64>,
    default_output_reserve: Option<u64>,
    conservative_bytes_per_token: Option<u64>,
    per_message_overhead_tokens: Option<u64>,
    multimodal_part_tokens: Option<u64>,
    max_summary_ratio_bps: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsDoc {
    max_concurrent_preparations: Option<usize>,
    max_preparations_per_conversation: Option<usize>,
    max_retained_candidates: Option<usize>,
    max_retained_bytes: Option<usize>,
    max_summary_bytes: Option<usize>,
    max_input_bytes: Option<usize>,
    preparation_timeout_ms: Option<u64>,
    max_attempts: Option<u32>,
    retry_cooldown_ms: Option<u64>,
}

pub(super) fn parse_toml(text: &str) -> Result<CompactionConfig, CompactionError> {
    let de = toml::Deserializer::parse(text)
        .map_err(|err| CompactionError::Config(format!("invalid TOML: {err}")))?;
    let mut ignored = Vec::new();
    let root: RootDoc = serde_ignored::deserialize(de, |path| {
        ignored.push(path.to_string());
    })
    .map_err(|err| CompactionError::Config(format!("invalid schema: {err}")))?;
    if let Some(first) = ignored.first() {
        return Err(CompactionError::Config(format!("unknown field: {first}")));
    }
    let mut cfg = CompactionConfig::default();
    if let Some(doc) = root.compaction {
        apply_doc(&mut cfg, doc)?;
    }
    Ok(cfg)
}

fn nz_usize(
    val: Option<usize>,
    current: NonZeroUsize,
    name: &str,
) -> Result<NonZeroUsize, CompactionError> {
    match val {
        Some(v) => NonZeroUsize::new(v)
            .ok_or_else(|| CompactionError::Config(format!("{name} must be > 0"))),
        None => Ok(current),
    }
}

fn apply_doc(cfg: &mut CompactionConfig, doc: CompactionDoc) -> Result<(), CompactionError> {
    if let Some(v) = doc.enabled {
        cfg.enabled = v;
    }
    if let Some(v) = doc.strategy {
        cfg.strategy = v;
    }
    if let Some(v) = doc.model_binding {
        cfg.model_binding = Some(v);
    }
    if let Some(v) = doc.keep_recent_messages {
        cfg.keep_recent_messages = v;
    }
    if let Some(bg) = doc.background {
        if let Some(v) = bg.prepare_at {
            cfg.prepare_at = v;
        }
        if let Some(v) = bg.apply_at {
            cfg.apply_at = v;
        }
        if let Some(v) = bg.fallback {
            cfg.fallback = v;
        }
    }
    if let Some(bd) = doc.boundary
        && let Some(v) = bd.trigger_at
    {
        cfg.boundary_trigger_at = v;
    }
    if let Some(b) = doc.budget {
        apply_budget(cfg, &b)?;
    }
    if let Some(l) = doc.limits {
        apply_limits(cfg, &l)?;
    }
    if let Some(a) = doc.authority {
        apply_authority(&mut cfg.authority, a)?;
    }
    Ok(())
}

fn apply_authority(out: &mut CompactionAuthority, a: AuthorityDoc) -> Result<(), CompactionError> {
    if a.manager_consumers.len() > 256 || a.conversations.len() > 256 {
        return Err(CompactionError::Config(
            "authority list exceeds 256 entries".into(),
        ));
    }
    for raw in a.manager_consumers {
        let id = ExtensionId::new(raw).map_err(|_| {
            CompactionError::Config("invalid manager_consumers extension id".into())
        })?;
        out.manager_consumers.insert(id);
    }
    for raw in a.conversations {
        let id = ConversationId::from_str(&raw)
            .map_err(|_| CompactionError::Config("invalid authority conversation id".into()))?;
        out.conversations.insert(id);
    }
    out.allow_all_conversations = a.allow_all_conversations;
    out.allow_global_status = a.allow_global_status;
    Ok(())
}

fn apply_budget(cfg: &mut CompactionConfig, b: &BudgetDoc) -> Result<(), CompactionError> {
    if let Some(v) = b.host_context_ceiling {
        cfg.host_context_ceiling = Some(v);
    }
    if let Some(v) = b.default_output_reserve {
        cfg.default_output_reserve = v;
    }
    if let Some(v) = b.conservative_bytes_per_token {
        cfg.conservative_bytes_per_token = NonZeroU64::new(v).ok_or_else(|| {
            CompactionError::Config("conservative_bytes_per_token must be > 0".into())
        })?;
    }
    if let Some(v) = b.per_message_overhead_tokens {
        cfg.per_message_overhead_tokens = v;
    }
    if let Some(v) = b.multimodal_part_tokens {
        cfg.multimodal_part_tokens = v;
    }
    if let Some(v) = b.max_summary_ratio_bps {
        cfg.max_summary_ratio_bps = v;
    }
    Ok(())
}

fn apply_limits(cfg: &mut CompactionConfig, l: &LimitsDoc) -> Result<(), CompactionError> {
    cfg.max_concurrent_preparations = nz_usize(
        l.max_concurrent_preparations,
        cfg.max_concurrent_preparations,
        "max_concurrent_preparations",
    )?;
    cfg.max_preparations_per_conversation = nz_usize(
        l.max_preparations_per_conversation,
        cfg.max_preparations_per_conversation,
        "max_preparations_per_conversation",
    )?;
    cfg.max_retained_candidates = nz_usize(
        l.max_retained_candidates,
        cfg.max_retained_candidates,
        "max_retained_candidates",
    )?;
    cfg.max_retained_bytes = nz_usize(
        l.max_retained_bytes,
        cfg.max_retained_bytes,
        "max_retained_bytes",
    )?;
    cfg.max_summary_bytes = nz_usize(
        l.max_summary_bytes,
        cfg.max_summary_bytes,
        "max_summary_bytes",
    )?;
    cfg.max_input_bytes = nz_usize(l.max_input_bytes, cfg.max_input_bytes, "max_input_bytes")?;
    if let Some(ms) = l.preparation_timeout_ms {
        cfg.preparation_timeout = Duration::from_millis(ms);
    }
    if let Some(a) = l.max_attempts {
        cfg.max_attempts = NonZeroU32::new(a)
            .ok_or_else(|| CompactionError::Config("max_attempts must be > 0".into()))?;
    }
    if let Some(ms) = l.retry_cooldown_ms {
        cfg.retry_cooldown = Duration::from_millis(ms);
    }
    Ok(())
}
