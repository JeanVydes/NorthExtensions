//! Shared functional fixtures for the native loop integration.
#![allow(
    dead_code,
    reason = "one fixture library serves every integration test target"
)]

pub mod agents;
pub mod consumer;
pub mod gate;
pub mod host;
pub mod inference;
mod inference_stream;
pub mod manifests;
pub mod models;
pub mod operations;
pub mod services;
pub mod store;
pub mod tools;

/// Test result type with a boxed diagnostic.
pub type R<T = ()> = Result<T, Box<dyn std::error::Error>>;
