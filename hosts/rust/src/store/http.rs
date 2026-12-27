//! A store behind the DCB HTTP API
//! (https://github.com/dcb-events/dcb-http-api) – one that offers it
//! itself, or a gateway in front of one.
//!
//! The API answers a read in pages; `read` follows them to the end. An
//! event that lands in between is no gap: the API promises that it comes
//! after every event already shown.
//!
//! Positions are the API's own strings, passed on as they come.

use reqwest::{Client, RequestBuilder, Response, StatusCode, Url};
use serde_json::{Value, json};

use super::{AppendCondition, AppendError, Event, Position, QueryItem, SequencedEvent};

/// The version of the API this host speaks. Until 1.0 another minor
/// version may break it, so no other is taken.
const VERSION: &str = "0.1";

/// What a failed append condition's problem is known by.
const CONDITION_FAILED: &str = "https://dcb.events/http-api/problems/append-condition-failed";

/// The most events asked for at once. A server may return fewer.
const PAGE: u64 = 1000;

pub struct Http {
    client: Client,
    /// Without a trailing slash.
    base: String,
    token: Option<String>,
    name: String,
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

fn position(value: &Value) -> Result<Position, String> {
    match value.as_str() {
        Some(position) if !position.is_empty() => Ok(position.to_string()),
        _ => Err(format!("it answered with {value} for a position")),
    }
}

/// The position a member holds; none when it is null, an error when the
/// answer lacks it.
fn position_or_none(answer: &Value, member: &str) -> Result<Option<Position>, String> {
    match answer.get(member) {
        None => Err(format!("it answered without \"{member}\"")),
        Some(Value::Null) => Ok(None),
        Some(value) => position(value).map(Some),
    }
}

fn sequenced(value: &Value) -> Result<SequencedEvent, String> {
    let position = position(&value["position"])?;
    let event = &value["event"];
    let text = |member: &str| event[member].as_str().map(str::to_string);
    let tags = event["tags"].as_array().and_then(|tags| tags.iter().map(|tag| tag.as_str().map(str::to_string)).collect());
    let (Some(event_type), Some(tags)) = (text("type"), tags) else {
        return Err(format!("it answered with a malformed event at position {position}"));
    };
    // `dataBase64` instead is no text, so no payload of a model's.
    let Some(data) = text("data") else {
        return Err(format!("the {event_type} at position {position} holds no text, so no JSON"));
    };
    Ok(SequencedEvent { position, event: Event { event_type, data, tags } })
}

/// A failure, by the problem details that came with it.
fn failure(status: StatusCode, body: &str) -> String {
    let problem = serde_json::from_str::<Value>(body).unwrap_or_default();
    match (problem["title"].as_str(), problem["detail"].as_str()) {
        (Some(title), Some(detail)) => format!("{status}: {title}: {detail}"),
        (Some(title), None) => format!("{status}: {title}"),
        _ => status.to_string(),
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
    serde_json::from_str(&body).map_err(|e| format!("it answered with no JSON: {e}"))
}

impl Http {
    /// Asks what the server is, so that a wrong address, a missing token,
    /// another version and a gateway that only reads fail the start
    /// rather than the first command.
    pub async fn connect(url: &str, token: Option<&str>) -> Result<Self, String> {
        let url = Url::parse(url).map_err(|e| format!("its URL is none: {e}"))?;
        if !url.username().is_empty() || url.password().is_some() {
            return Err("its URL holds credentials – pass the token as --store-token or DCB_STORE_TOKEN".into());
        }
        if url.query().is_some() || url.fragment().is_some() {
            return Err("its URL has a query or a fragment, but the base URL of a DCB HTTP API has none".into());
        }
        let base = url.as_str().trim_end_matches('/').to_string();
        let mut http = Http { client: Client::new(), base: base.clone(), token: token.map(str::to_string), name: String::new() };
        let info = http.send(http.client.get(format!("{base}/"))).await.map_err(|e| format!("{base}: {e}"))?;
        if info["protocol"] != "dcb-http-api" {
            return Err(format!("{base} is no DCB HTTP API"));
        }
        let version = info["version"].as_str().unwrap_or("unknown");
        if version != VERSION {
            return Err(format!("{base} speaks version {version} of the DCB HTTP API, this host {VERSION}"));
        }
        if info["capabilities"]["append"] != true {
            return Err(format!("{base} only reads, but commands append events – a gateway needs --allow-append"));
        }
        http.name = info["store"]["name"].as_str().unwrap_or("unknown").to_string();
        tracing::info!("the event store is {}, at {base}", http.name);
        Ok(http)
    }

    pub fn name(&self) -> &str {
        &self.name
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

    pub async fn head(&self) -> Result<Option<Position>, String> {
        position_or_none(&self.send(self.client.get(format!("{}/head", self.base))).await?, "head")
    }

    pub async fn read(&self, items: &[QueryItem]) -> Result<Vec<SequencedEvent>, String> {
        let mut request = json!({ "query": query_json(items), "limit": PAGE });
        let mut events = Vec::new();
        loop {
            let page = self.send(self.client.post(format!("{}/read", self.base)).json(&request)).await?;
            for event in page["events"].as_array().ok_or("it answered without \"events\"")? {
                events.push(sequenced(event)?);
            }
            let Some(next) = position_or_none(&page, "next")? else { return Ok(events) };
            if request["after"] == next.as_str() {
                return Err("its next page is the one it follows".into());
            }
            request["after"] = json!(next);
        }
    }

    pub async fn append(&self, events: Vec<Event>, condition: Option<AppendCondition>) -> Result<Position, AppendError> {
        let events: Vec<Value> =
            events.into_iter().map(|e| json!({ "type": e.event_type, "tags": e.tags, "data": e.data })).collect();
        let mut request = json!({ "events": events });
        if let Some(condition) = condition {
            request["condition"] = json!({ "failIfEventsMatch": query_json(&condition.fail_if_events_match) });
            if let Some(after) = condition.after {
                request["condition"]["after"] = json!(after);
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use axum::Json;
    use axum::http::{HeaderMap, header};
    use axum::response::IntoResponse;
    use axum::routing::{get, post};

    use super::*;

    fn info() -> Value {
        json!({
            "protocol": "dcb-http-api",
            "version": VERSION,
            "store": { "name": "Fake" },
            "capabilities": { "append": true, "idempotentAppend": false, "readBackwards": false, "subscribe": false },
        })
    }

    async fn serve(router: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async { axum::serve(listener, router).await });
        base
    }

    async fn refusal(info: Value) -> String {
        let base = serve(axum::Router::new().route("/", get(async || Json(info)))).await;
        Http::connect(&base, None).await.err().expect("refused")
    }

    fn anything() -> Vec<QueryItem> {
        vec![QueryItem { types: vec!["A".into()], tags: vec![] }]
    }

    #[tokio::test]
    async fn refuses_a_server_it_cannot_work_with() {
        assert!(refusal(json!({ "hello": "world" })).await.ends_with("is no DCB HTTP API"));
        let mut other = info();
        other["version"] = json!("0.9");
        assert!(refusal(other).await.contains("speaks version 0.9 of the DCB HTTP API, this host 0.1"));
        let mut reading = info();
        reading["capabilities"]["append"] = json!(false);
        assert!(refusal(reading).await.contains("--allow-append"));
    }

    #[tokio::test]
    async fn refuses_credentials_in_the_url_without_repeating_them() {
        let refused = Http::connect("http://secret@127.0.0.1:1", None).await.err().unwrap();
        assert!(refused.contains("--store-token") && !refused.contains("secret"), "{refused}");
    }

    #[tokio::test]
    async fn sends_its_token_with_every_request() {
        let guarded = async |headers: HeaderMap| {
            if headers.get(header::AUTHORIZATION).is_some_and(|given| given == "Bearer t0k") {
                let mut answer = info();
                answer["head"] = json!("x");
                Json(answer).into_response()
            } else {
                (StatusCode::UNAUTHORIZED, Json(json!({ "title": "Unauthorized" }))).into_response()
            }
        };
        let base = serve(axum::Router::new().route("/api/", get(guarded)).route("/api/head", get(guarded))).await;
        // The base URL may have a path, with or without its slash.
        let http = Http::connect(&format!("{base}/api/"), Some("t0k")).await.unwrap();
        assert_eq!((http.name(), http.head().await), ("Fake", Ok(Some("x".into()))));
        let refused = Http::connect(&format!("{base}/api"), None).await.err().unwrap();
        assert!(refused.ends_with("401 Unauthorized: Unauthorized"), "{refused}");
    }

    /// A server answering each `/read` with the next of `pages`, and what it was asked.
    async fn paged(pages: Vec<Value>) -> (Http, Arc<Mutex<Vec<Value>>>) {
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, pages) = (asked.clone(), Arc::new(Mutex::new(pages.into_iter())));
        let read = post(move |Json(request): Json<Value>| async move {
            log.lock().unwrap().push(request);
            Json(pages.lock().unwrap().next().expect("a page"))
        });
        let base = serve(axum::Router::new().route("/", get(async || Json(info()))).route("/read", read)).await;
        (Http::connect(&base, None).await.unwrap(), asked)
    }

    fn event(position: &str) -> Value {
        json!({ "position": position, "event": { "type": "A", "tags": [], "data": "{}" } })
    }

    #[tokio::test]
    async fn follows_the_pages_to_the_end_even_past_an_empty_one() {
        let (http, asked) = paged(vec![
            json!({ "events": [event("z"), event("b")], "next": "b", "head": "q" }),
            json!({ "events": [], "next": "k", "head": "q" }),
            json!({ "events": [event("a")], "next": null, "head": "q" }),
        ])
        .await;
        let positions: Vec<_> = http.read(&anything()).await.unwrap().into_iter().map(|e| e.position).collect();
        assert_eq!(positions, ["z", "b", "a"]);
        let after: Vec<_> = asked.lock().unwrap().iter().map(|request| request["after"].clone()).collect();
        assert_eq!(after, [Value::Null, json!("b"), json!("k")]);
    }

    #[tokio::test]
    async fn fails_on_an_answer_it_cannot_trust() {
        let failed = async |pages| paged(pages).await.0.read(&anything()).await.unwrap_err();
        let same = json!({ "events": [], "next": "b" });
        assert!(failed(vec![same.clone(), same]).await.contains("the one it follows"));
        assert!(failed(vec![json!({ "events": [] })]).await.contains("without \"next\""));
        assert!(failed(vec![json!({ "events": [{ "position": 1, "event": {} }], "next": null })]).await.contains("for a position"));
        let binary = json!({ "position": "a", "event": { "type": "A", "tags": [], "dataBase64": "/w==" } });
        assert!(failed(vec![json!({ "events": [binary], "next": null })]).await.contains("holds no text"));
    }

    #[tokio::test]
    async fn only_a_failed_condition_is_a_lost_race() {
        let answered = async |problem: &str| {
            let body = json!({ "type": problem, "title": "Conflict", "status": 409 });
            let router = axum::Router::new()
                .route("/", get(async || Json(info())))
                .route("/append", post(async || (StatusCode::CONFLICT, Json(body))));
            let http = Http::connect(&serve(router).await, None).await.unwrap();
            http.append(vec![], None).await.unwrap_err()
        };
        assert!(matches!(answered(CONDITION_FAILED).await, AppendError::Integrity));
        assert!(matches!(answered("about:blank").await, AppendError::Other(_)));
    }

    #[test]
    fn leaves_out_what_a_query_does_not_restrict() {
        let item = |types: &[&str], tags: &[&str]| QueryItem {
            types: types.iter().map(|t| t.to_string()).collect(),
            tags: tags.iter().map(|t| t.to_string()).collect(),
        };
        assert_eq!(query_json(&[item(&["A"], &[]), item(&[], &["t"])]), json!({ "items": [{ "types": ["A"] }, { "tags": ["t"] }] }));
        assert_eq!(query_json(&[item(&["A"], &[]), item(&[], &[])]), json!({ "all": true }));
    }
}
