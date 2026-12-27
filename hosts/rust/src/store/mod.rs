//! The event store behind the component's `store` import: any that
//! offers the DCB HTTP API (https://github.com/dcb-events/dcb-http-api),
//! itself or through a gateway in front of it – or one in this process,
//! to try a model out.
//!
//!   http://host[:port][/path]    the API's base URL (`http.rs`)
//!   https://…                    the same over TLS
//!   memory://                    gone when the process ends (`memory.rs`)
//!
//! No store is known by name here, and none gets code of its own: what a
//! store can do is what its API says it can, and what a store needs
//! belongs in its gateway.
//!
//! What DCB says of the edge cases is said here, once, not per backend:
//! a query without items matches nothing, so it is answered without
//! asking the store; a condition without items fails on nothing, so it
//! is dropped. A backend is never handed either.
//!
//! Every call is bounded by a timeout. A store that went away does not
//! always say so – a client may wait on a connection nobody will answer
//! – and a request waiting forever is worse than a 503.
//!
//! Every call is logged at `debug` – the query, the append condition,
//! what came back and how long it took; a failure at `warn`.

use std::future::Future;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wasmtime::{Result, format_err};

use crate::component::dcb::runtime::types::{AppendCondition, AppendError, Event, Position, QueryItem, SequencedEvent};

mod http;
mod memory;

#[cfg(test)]
mod conformance;

enum Backend {
    Memory(memory::Memory),
    Http(http::Http),
}

pub struct EventStore {
    backend: Backend,
    timeout: Duration,
}

impl EventStore {
    /// The store at `url`, asked for with `token` when there is one. No
    /// error names the whole URL: it may hold a password.
    pub async fn connect(url: &str, token: Option<&str>, timeout: Duration) -> Result<Self> {
        let backend = match url.split_once("://") {
            Some(("memory", "")) if token.is_some() => return Err(format_err!("memory:// takes no token")),
            Some(("memory", "")) => Backend::Memory(memory::Memory::default()),
            Some(("http" | "https", _)) => {
                let connecting = tokio::time::timeout(timeout, http::Http::connect(url, token));
                Backend::Http(connecting.await.unwrap_or_else(|_| Err(format!("no answer within {timeout:?}"))).map_err(|e| {
                    format_err!("connecting to the event store: {e}")
                })?)
            }
            Some((scheme, _)) => {
                return Err(format_err!(
                    "no event store can be reached by {scheme}:// – give the http:// or https:// URL of a DCB HTTP API, \
                     such as a gateway in front of the store, or memory:// to try a model out"
                ));
            }
            None => return Err(format_err!("the event store is no URL – give the http:// or https:// one of a DCB HTTP API, or memory://")),
        };
        Ok(Self { backend, timeout })
    }

    /// What the store calls itself.
    pub fn name(&self) -> &str {
        match &self.backend {
            Backend::Memory(_) => "memory",
            Backend::Http(http) => http.name(),
        }
    }

    pub fn in_memory(&self) -> bool {
        matches!(self.backend, Backend::Memory(_))
    }

    async fn bounded<T, E>(&self, what: &str, call: impl Future<Output = std::result::Result<T, E>>, late: impl FnOnce(String) -> E) -> std::result::Result<T, E> {
        match tokio::time::timeout(self.timeout, call).await {
            Ok(result) => result,
            Err(_) => Err(late(format!("{what}: no answer within {:?}", self.timeout))),
        }
    }

    /// The position of the last event; none when the store is empty.
    pub async fn head(&self) -> std::result::Result<Option<Position>, String> {
        let call = async {
            match &self.backend {
                Backend::Memory(memory) => memory.head(),
                Backend::Http(http) => http.head().await,
            }
        };
        let started = Instant::now();
        let result = self.bounded("head", call, |m| m).await;
        match &result {
            Ok(head) => tracing::debug!(target: "store", head, duration_ms = ms(started), "head"),
            Err(reason) => tracing::warn!(target: "store", error = %reason, duration_ms = ms(started), "head failed"),
        }
        result
    }

    /// Every event matching `query`, oldest first.
    pub async fn read(&self, query: Vec<QueryItem>) -> std::result::Result<Vec<SequencedEvent>, String> {
        let call = async {
            match &self.backend {
                // No items match nothing.
                _ if query.is_empty() => Ok(Vec::new()),
                Backend::Memory(memory) => memory.read(&query),
                Backend::Http(http) => http.read(&query).await,
            }
        };
        let started = Instant::now();
        let result = self.bounded("read", call, |m| m).await;
        let query = items_json(&query);
        match &result {
            Ok(events) => tracing::debug!(
                target: "store",
                %query, events = events.len(), last = events.last().map(|e| &e.position), duration_ms = ms(started),
                "read"
            ),
            Err(reason) => tracing::warn!(target: "store", %query, error = %reason, duration_ms = ms(started), "read failed"),
        }
        result
    }

    /// Appends atomically; the position of the last event appended.
    ///
    /// A timed-out append may still have landed; the request reports a
    /// failed store, and a retry by the client is decided afresh – it
    /// sees the events if they did.
    pub async fn append(
        &self,
        events: Vec<Event>,
        condition: Option<AppendCondition>,
    ) -> std::result::Result<Position, AppendError> {
        let events_json = Value::Array(events.iter().map(|e| json!({ "type": e.event_type, "tags": e.tags })).collect());
        let condition_json = condition.as_ref().map_or(Value::Null, |c| {
            json!({ "failIfEventsMatch": items_json(&c.fail_if_events_match), "after": c.after })
        });
        // No items fail on nothing.
        let condition = condition.filter(|c| !c.fail_if_events_match.is_empty());
        let call = async {
            match &self.backend {
                Backend::Memory(memory) => memory.append(events, condition),
                Backend::Http(http) => http.append(events, condition).await,
            }
        };
        let started = Instant::now();
        let result = self.bounded("append", call, AppendError::Other).await;
        let (events, condition) = (&events_json, &condition_json);
        match &result {
            Ok(position) => tracing::debug!(
                target: "store", %events, %condition, position, duration_ms = ms(started), "append"
            ),
            Err(AppendError::Integrity) => tracing::debug!(
                target: "store", %events, %condition, duration_ms = ms(started), "append: condition failed"
            ),
            Err(AppendError::Other(reason)) => tracing::warn!(
                target: "store", %events, %condition, error = %reason, duration_ms = ms(started), "append failed"
            ),
        }
        result
    }
}

/// Query items as the DCB specification spells them, for the log.
fn items_json(items: &[QueryItem]) -> Value {
    Value::Array(items.iter().map(|item| json!({ "types": item.types, "tags": item.tags })).collect())
}

/// Milliseconds since `started`, to the microsecond, for the log.
pub fn ms(started: Instant) -> f64 {
    started.elapsed().as_micros() as f64 / 1000.0
}
