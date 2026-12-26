//! Any store behind the DCB HTTP API
//! (https://github.com/dcb-events/dcb-http-api) – one that offers it
//! itself, or a gateway in front of one. The URL is the API's base URL;
//! its user, when there is one, is the bearer token.
//!
//! The API answers a read in pages; this adapter follows them to the
//! end, or to the limit. An event that lands in between is no gap: it
//! comes after every event before it, or not at all.
//!
//! To the API a position is an opaque string. The component counts and
//! compares positions, so this adapter takes only those that are numbers
//! from 1, as every gateway's are, and refuses a store with others – as
//! it does a page whose positions do not grow, rather than decide on it.

use std::cmp::Ordering;

use base64::Engine;
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::{Value, json};
use wasmtime::format_err;

use super::address::Address;
use super::{Adapter, Answer, AppendCondition, AppendError, Event, Kind, Query, QueryItem, ReadOptions, SequencedEvent, Target};

pub const KIND: Kind = Kind {
    name: "http",
    title: "a store behind the DCB HTTP API",
    schemes: &["http", "https"],
    // Unless the server says it cannot.
    reads_backwards: true,
    reads_tags: true,
    connect,
};

fn connect(target: Target<'_>) -> Answer<'_, Box<dyn Adapter>, wasmtime::Error> {
    Box::pin(async move { Ok(Box::new(Http::connect(target.scheme, target.address).await?) as Box<dyn Adapter>) })
}

/// The version of the API this adapter speaks. Until 1.0, another minor
/// version may break it.
const VERSION: &str = "0.1";

/// What a failed append condition's problem is known by.
const CONDITION_FAILED: &str = "https://dcb.events/http-api/problems/append-condition-failed";

/// The most events asked for at once. A server may return fewer.
const PAGE: u64 = 1000;

struct Http {
    client: Client,
    /// Without a trailing slash.
    base: String,
    token: Option<String>,
    reads_backwards: bool,
}

/// The query in the API's shape, which has no empty lists: a member that
/// restricts nothing is left out, and an item that restricts nothing
/// matches every event.
fn query_json(items: &[QueryItem]) -> Value {
    if items.iter().any(|item| item.types.is_empty() && item.tags.is_empty()) {
        return json!({ "all": true });
    }
    let items: Vec<Value> = items
        .iter()
        .map(|item| {
            let mut json = json!({});
            if !item.types.is_empty() {
                json["types"] = json!(item.types);
            }
            if !item.tags.is_empty() {
                json["tags"] = json!(item.tags);
            }
            json
        })
        .collect();
    json!({ "items": items })
}

/// Only a number spelled the one way it can be sent back.
fn position(value: &Value) -> Result<u64, String> {
    value
        .as_str()
        .and_then(|text| text.parse::<u64>().ok().filter(|p| *p > 0 && p.to_string() == text))
        .ok_or_else(|| format!("the store's position {value} is no number from 1, which this host needs"))
}

fn position_or_none(value: &Value) -> Result<Option<u64>, String> {
    if value.is_null() { Ok(None) } else { position(value).map(Some) }
}

fn sequenced(value: &Value) -> Result<SequencedEvent, String> {
    let malformed = || format!("the store answered with a malformed event: {value}");
    let event = &value["event"];
    let data = match (event["data"].as_str(), event["dataBase64"].as_str()) {
        (Some(data), _) => data.to_string(),
        // No text, so no payload of a model's; the component says so.
        (None, Some(data)) => {
            let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| malformed())?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
        (None, None) => return Err(malformed()),
    };
    let tags = event["tags"].as_array().ok_or_else(malformed)?;
    Ok(SequencedEvent {
        position: position(&value["position"])?,
        event: Event {
            event_type: event["type"].as_str().ok_or_else(malformed)?.to_string(),
            data,
            tags: tags.iter().map(|tag| tag.as_str().map(str::to_string).ok_or_else(malformed)).collect::<Result<_, _>>()?,
        },
    })
}

/// A failure, by the problem details that came with it.
fn failure(status: StatusCode, body: &str) -> String {
    let problem = serde_json::from_str::<Value>(body).unwrap_or_default();
    match (problem["title"].as_str(), problem["detail"].as_str()) {
        (Some(title), Some(detail)) => format!("{status}: {title}: {detail}"),
        (Some(title), None) => format!("{status}: {title}"),
        _ if body.trim().is_empty() => status.to_string(),
        _ => format!("{status}: {}", body.trim()),
    }
}

/// An error with what caused it: reqwest's own says only that sending failed.
fn reason(error: reqwest::Error) -> String {
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

async fn answer(response: Response) -> Result<Value, String> {
    let status = response.status();
    let body = response.text().await.map_err(reason)?;
    if !status.is_success() {
        return Err(failure(status, &body));
    }
    serde_json::from_str(&body).map_err(|e| format!("the store answered with no JSON: {e}"))
}

impl Http {
    /// Asks what the server is, so that a wrong address, a missing token
    /// and a gateway that only reads fail now, not on the first command.
    async fn connect(scheme: &str, address: &str) -> wasmtime::Result<Self> {
        let address = Address::parse(address);
        let base = format!("{scheme}://{}{}{}", address.host, if address.path.is_empty() { "" } else { "/" }, address.path);
        let fail = |e: String| format_err!("connecting to the DCB HTTP API at {base}: {e}");
        let token = address.user.map(|user| percent_encoding::percent_decode_str(user).decode_utf8_lossy().into_owned());
        let mut store = Http { client: Client::new(), base: base.clone(), token, reads_backwards: false };
        let info = store.send(store.client.get(format!("{base}/"))).await.map_err(fail)?;
        if info["protocol"] != "dcb-http-api" {
            return Err(fail("this is no DCB HTTP API".into()));
        }
        if info["capabilities"]["append"] != true {
            return Err(fail("it only reads, but commands append events – a gateway needs --allow-append".into()));
        }
        let name = info["store"]["name"].as_str().unwrap_or("a store");
        let version = info["version"].as_str().unwrap_or("unknown");
        if version != VERSION {
            tracing::warn!("{name} speaks version {version} of the DCB HTTP API, this host {VERSION}");
        }
        store.reads_backwards = info["capabilities"]["readBackwards"] == true;
        tracing::info!("the event store is {name}, at {base}");
        Ok(store)
    }

    fn authorized(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    async fn send(&self, request: RequestBuilder) -> Result<Value, String> {
        answer(self.authorized(request).send().await.map_err(reason)?).await
    }

    async fn head_now(&self) -> Result<Option<u64>, String> {
        let answer = self.send(self.client.get(format!("{}/head", self.base))).await?;
        position_or_none(answer.get("head").ok_or("the store answered without a head")?)
    }

    async fn read_all(&self, query: Query, options: ReadOptions) -> Result<Vec<SequencedEvent>, String> {
        let mut request = json!({
            "query": match &query {
                Query::All => json!({ "all": true }),
                Query::Items(items) => query_json(items),
            }
        });
        if options.backwards {
            request["backwards"] = json!(true);
        }
        let expected = if options.backwards { Ordering::Greater } else { Ordering::Less };
        let mut after = options.after;
        let mut events: Vec<SequencedEvent> = Vec::new();
        loop {
            let left = options.limit.map_or(u64::MAX, |limit| limit.saturating_sub(events.len() as u64));
            if left == 0 {
                return Ok(events);
            }
            request["limit"] = json!(left.min(PAGE));
            if let Some(after) = after {
                request["after"] = json!(after.to_string());
            }
            let page = self.send(self.client.post(format!("{}/read", self.base)).json(&request)).await?;
            for event in page["events"].as_array().ok_or("the store answered without events")? {
                let event = sequenced(event)?;
                if events.last().is_some_and(|last| last.position.cmp(&event.position) != expected) {
                    return Err("the store's positions are not in order, which this host needs".into());
                }
                events.push(event);
            }
            let next = position_or_none(page.get("next").ok_or("the store answered without the next page")?)?;
            match next {
                None => return Ok(events),
                // It would be the same page forever.
                Some(_) if next == after => return Err("the store's next page is the one it follows".into()),
                Some(_) => after = next,
            }
        }
    }

    async fn append_now(&self, events: Vec<Event>, condition: Option<AppendCondition>) -> Result<u64, AppendError> {
        let events: Vec<Value> =
            events.into_iter().map(|e| json!({ "type": e.event_type, "tags": e.tags, "data": e.data })).collect();
        let mut request = json!({ "events": events });
        if let Some(condition) = condition {
            request["condition"] = json!({ "failIfEventsMatch": query_json(&condition.fail_if_events_match) });
            // Nothing is at 0: after it is the whole log.
            if let Some(after) = condition.after.filter(|after| *after > 0) {
                request["condition"]["after"] = json!(after.to_string());
            }
        }
        let request = self.authorized(self.client.post(format!("{}/append", self.base)).json(&request));
        let response = request.send().await.map_err(|e| AppendError::Other(reason(e)))?;
        if response.status() == StatusCode::CONFLICT {
            let body = response.text().await.map_err(|e| AppendError::Other(reason(e)))?;
            let problem = serde_json::from_str::<Value>(&body).unwrap_or_default();
            return Err(if problem["type"] == CONDITION_FAILED {
                AppendError::Integrity
            } else {
                AppendError::Other(failure(StatusCode::CONFLICT, &body))
            });
        }
        position(&answer(response).await.map_err(AppendError::Other)?["position"]).map_err(AppendError::Other)
    }
}

impl Adapter for Http {
    fn head(&self) -> Answer<'_, Option<u64>> {
        Box::pin(self.head_now())
    }

    fn read(&self, query: Query, options: ReadOptions) -> Answer<'_, Vec<SequencedEvent>> {
        Box::pin(self.read_all(query, options))
    }

    fn append(&self, events: Vec<Event>, condition: Option<AppendCondition>) -> Answer<'_, u64, AppendError> {
        Box::pin(self.append_now(events, condition))
    }

    /// The head, as the server may answer for itself while its store is gone.
    fn health(&self) -> Answer<'_, ()> {
        Box::pin(async { self.head_now().await.map(|_| ()) })
    }

    fn reads_backwards(&self) -> bool {
        self.reads_backwards
    }
}
