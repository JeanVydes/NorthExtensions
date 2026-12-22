//! Helper builders for scripted streaming inference fixtures.

use super::inference::{Gate, ObserveDrop, Response};
use norte_core::{Accumulated, FinishReason, Part, StreamEvent, ToolCallPart, Usage};
use north_inference_api::{
    ContinuityProof, EvidenceError, InferenceError, InferenceFailure, InferenceResult,
    InferenceStream,
};
use north_runtime::ExecutionId;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

pub(super) fn build_stream(
    execution: ExecutionId,
    response: Response,
) -> Result<InferenceStream, InferenceError> {
    let cancel = CancellationToken::new();
    let dropped = Arc::new(AtomicBool::new(false));
    let (tx, rx) = mpsc::channel(64);
    let finish_exec = execution.clone();

    match response {
        Response::Error(error) => Err(error),
        Response::ErrorWithPartial(error, partial) => Ok(failed_stream(
            execution, rx, tx, dropped, cancel, error, partial,
        )),
        Response::ErrorWithUsage(error, usage) => Ok(failed_stream(
            execution,
            rx,
            tx,
            dropped,
            cancel,
            error,
            Accumulated {
                usage,
                ..Accumulated::default()
            },
        )),
        Response::StreamEvents {
            events,
            result,
            gap,
        } => {
            dropped.store(gap, Ordering::Relaxed);
            for event in events {
                let _ = tx.try_send(event);
            }
            drop(tx);
            Ok(InferenceStream::new(
                execution,
                rx,
                dropped,
                cancel,
                CancellationToken::new(),
                async move {
                    Ok(InferenceResult {
                        execution: finish_exec,
                        accumulated: result,
                        continuity: Ok(None),
                    })
                },
            ))
        }
        Response::Gate(gate) => Ok(spawn_gated(
            execution,
            rx,
            tx,
            dropped,
            cancel,
            gate,
            None,
            "released".to_owned(),
        )),
        Response::GateWithUsage {
            gate,
            partial_usage,
            text,
        } => Ok(spawn_gated(
            execution,
            rx,
            tx,
            dropped,
            cancel,
            gate,
            Some(partial_usage),
            text,
        )),
        Response::Delay(delay, text) => Ok(spawn_delayed(
            execution, rx, tx, dropped, cancel, delay, text,
        )),
        other => {
            let (accumulated, continuity) = immediate_response(other)?;
            drop(tx);
            Ok(InferenceStream::new(
                execution,
                rx,
                dropped,
                cancel,
                CancellationToken::new(),
                async move {
                    Ok(InferenceResult {
                        execution: finish_exec,
                        accumulated,
                        continuity,
                    })
                },
            ))
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "spawns one deterministic gated inference stream fixture"
)]
fn spawn_gated(
    execution: ExecutionId,
    rx: mpsc::Receiver<StreamEvent>,
    tx: mpsc::Sender<StreamEvent>,
    dropped: Arc<AtomicBool>,
    cancel: CancellationToken,
    gate: Arc<Gate>,
    partial_usage: Option<Usage>,
    text: String,
) -> InferenceStream {
    let cancel_clone = cancel.clone();
    let finish_exec = execution.clone();
    let (out_tx, out_rx) = oneshot::channel();
    tokio::spawn(async move {
        if partial_usage.is_some() {
            let _ = tx
                .send(StreamEvent::TextDelta {
                    index: 0,
                    text: text.clone(),
                })
                .await;
        }
        let partial = partial_usage.as_ref().map(|u| {
            Box::new(Accumulated {
                parts: vec![Part::text(text.clone())],
                finish_reason: None,
                usage: u.clone(),
            })
        });
        let _observer = ObserveDrop(Arc::clone(&gate));
        gate.started.notify_one();
        let result = tokio::select! {
            () = cancel_clone.cancelled() => Err(InferenceFailure {
                error: InferenceError::Cancelled,
                partial,
            }),
            () = gate.release.notified() => Ok(InferenceResult {
                execution: finish_exec,
                accumulated: Accumulated {
                    parts: vec![Part::text(text)],
                    finish_reason: Some(FinishReason::Stop),
                    usage: partial_usage.unwrap_or_default(),
                },
                continuity: Ok(None),
            }),
        };
        drop(tx);
        let _ = out_tx.send(result);
    });
    InferenceStream::new(
        execution,
        rx,
        dropped,
        cancel,
        CancellationToken::new(),
        async move {
            out_rx.await.unwrap_or(Err(InferenceFailure {
                error: InferenceError::Cancelled,
                partial: None,
            }))
        },
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "spawns one delayed inference stream fixture"
)]
fn spawn_delayed(
    execution: ExecutionId,
    rx: mpsc::Receiver<StreamEvent>,
    tx: mpsc::Sender<StreamEvent>,
    dropped: Arc<AtomicBool>,
    cancel: CancellationToken,
    delay: std::time::Duration,
    text: String,
) -> InferenceStream {
    let cancel_clone = cancel.clone();
    let finish_exec = execution.clone();
    let (out_tx, out_rx) = oneshot::channel();
    tokio::spawn(async move {
        let sender = tx;
        let result = tokio::select! {
            () = cancel_clone.cancelled() => Err(InferenceFailure {
                error: InferenceError::Cancelled,
                partial: None,
            }),
            () = tokio::time::sleep(delay) => Ok(InferenceResult {
                execution: finish_exec,
                accumulated: settled(vec![Part::text(text)], FinishReason::Stop),
                continuity: Ok(None),
            }),
        };
        drop(sender);
        let _ = out_tx.send(result);
    });
    InferenceStream::new(
        execution,
        rx,
        dropped,
        cancel,
        CancellationToken::new(),
        async move {
            out_rx.await.unwrap_or(Err(InferenceFailure {
                error: InferenceError::Cancelled,
                partial: None,
            }))
        },
    )
}

fn immediate_response(
    response: Response,
) -> Result<(Accumulated, Result<Option<ContinuityProof>, EvidenceError>), InferenceError> {
    let mut continuity = Ok(None);
    let accumulated = match response {
        Response::EvidenceFailure(parts) => {
            continuity = Err(EvidenceError);
            settled(parts, FinishReason::ToolCalls)
        }
        Response::Text(text) => settled(vec![Part::text(text)], FinishReason::Stop),
        Response::TextWithUsage(text, usage) => Accumulated {
            parts: vec![Part::text(text)],
            finish_reason: Some(FinishReason::Stop),
            usage,
        },
        Response::Calls(calls) => {
            let mut parts = Vec::with_capacity(calls.len());
            for call in calls {
                parts.push(Part::ToolCall(ToolCallPart {
                    call_id: norte_core::CallId::new(),
                    name: norte_core::ToolName::new(call.name)
                        .map_err(|_| InferenceError::InvalidRequest)?,
                    arguments: call.arguments,
                    continuity: None,
                }));
            }
            settled(parts, FinishReason::ToolCalls)
        }
        Response::Finish(reason) => settled(vec![Part::text("settled")], reason),
        Response::Parts(parts) => settled(parts, FinishReason::ToolCalls),
        Response::Native(parts, reason) => settled(parts, reason),
        Response::NoFinish => Accumulated {
            parts: vec![Part::text("unfinished")],
            finish_reason: None,
            usage: Usage::default(),
        },
        _ => return Err(InferenceError::InvalidRequest),
    };
    Ok((accumulated, continuity))
}

fn failed_stream(
    execution: ExecutionId,
    rx: mpsc::Receiver<StreamEvent>,
    tx: mpsc::Sender<StreamEvent>,
    dropped: Arc<AtomicBool>,
    cancel: CancellationToken,
    error: InferenceError,
    partial: Accumulated,
) -> InferenceStream {
    drop(tx);
    let partial = Some(Box::new(partial));
    let fut = async move { Err(InferenceFailure { error, partial }) };
    InferenceStream::new(
        execution,
        rx,
        dropped,
        cancel,
        CancellationToken::new(),
        fut,
    )
}

fn settled(parts: Vec<Part>, finish_reason: FinishReason) -> Accumulated {
    Accumulated {
        parts,
        finish_reason: Some(finish_reason),
        usage: Usage::default(),
    }
}
