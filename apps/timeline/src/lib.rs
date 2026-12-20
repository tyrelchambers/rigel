//! Rigel's change timeline, shared by the in-cluster recorder (the
//! `rigel-timeline` binary) and the app that reads it.
//!
//! The recorder watches the recorded kinds and Warning events, keeps every
//! change as a JSON line per day on its volume (store.rs), and serves the
//! index and entries over HTTP (api.rs), which the app reaches through the
//! Kubernetes API server's service proxy.

pub mod api;
pub mod clean;
pub mod engine;
pub mod record;
pub mod store;
