//! What a store must do, checked through `EventStore` – the interface
//! the rest of the host has.
//!
//! The in-memory store is checked always; a DCB HTTP API when
//! `DCB_TEST_STORE` names one, with `DCB_TEST_STORE_TOKEN` when it asks
//! for a token. CI names the memory server of the API's own repository,
//! whose positions are no numbers; the API's conformance suite is what
//! holds each gateway to the rest.
//!
//! The store may hold events already: each run writes types and tags of
//! its own and reads only those. Nothing else may write while it runs.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::Value;

use super::{AppendCondition, AppendError, Event, EventStore, QueryItem, SequencedEvent};

/// A word no earlier run wrote.
fn fresh() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    format!("{:x}{:x}", nanos, std::process::id())
}

fn item(types: &[&str], tags: &[&str]) -> QueryItem {
    QueryItem {
        types: types.iter().map(|t| t.to_string()).collect(),
        tags: tags.iter().map(|t| t.to_string()).collect(),
    }
}

fn event(event_type: &str, tags: &[&str], n: u32) -> Event {
    Event {
        event_type: event_type.to_string(),
        data: format!(r#"{{"n":{n}}}"#),
        tags: tags.iter().map(|t| t.to_string()).collect(),
    }
}

fn condition(items: Vec<QueryItem>, after: Option<&String>) -> Option<AppendCondition> {
    Some(AppendCondition { fail_if_events_match: items, after: after.cloned() })
}

/// What a read returned, by the `n` in each event's data.
fn ns(events: &[SequencedEvent]) -> Vec<u64> {
    events
        .iter()
        .map(|e| serde_json::from_str::<Value>(&e.event.data).unwrap()["n"].as_u64().unwrap())
        .collect()
}

async fn suite(url: &str, token: Option<&str>) {
    let store = EventStore::connect(url, token, Duration::from_secs(10)).await.expect("connect");

    let run = fresh();
    let (a, b, c) = (format!("Alpha{run}"), format!("Beta{run}"), format!("Gamma{run}"));
    let (one, two) = (format!("Run{run}:one"), format!("Run{run}:two"));
    let (a, b, c, one, two) = (a.as_str(), b.as_str(), c.as_str(), one.as_str(), two.as_str());
    let ours = || vec![item(&[a, b, c], &[])];
    let read = async |query: Vec<QueryItem>| store.read(query).await.expect("read");

    // 1: a [one]; 2: b [one, two]; 3: a [two] – the last two in one append.
    let first = store.append(vec![event(a, &[one], 1)], None).await.expect("append");
    assert_eq!(store.head().await.expect("head").as_ref(), Some(&first), "head is the last position");
    let last = store.append(vec![event(b, &[one, two], 2), event(a, &[two], 3)], None).await.expect("append");
    assert_eq!(store.head().await.expect("head").as_ref(), Some(&last), "head is the last position");

    let all = read(ours()).await;
    assert_eq!(ns(&all), [1, 2, 3], "oldest first");
    assert_eq!(all[0].position, first, "the first event is where its append said");
    assert_eq!(all[2].position, last, "the last event is where its append said");
    assert_eq!(all[1].event.event_type, b, "types round-trip");
    let mut tags = all[1].event.tags.clone();
    tags.sort();
    assert_eq!(tags, [one, two], "tags round-trip");
    let (p1, p2, p3) = (&all[0].position, &all[1].position, &all[2].position);

    assert_eq!(ns(&read(vec![]).await), [] as [u64; 0], "no items match nothing");
    assert_eq!(ns(&read(vec![item(&[a], &[])]).await), [1, 3], "by type");
    assert_eq!(ns(&read(vec![item(&[a, b], &[])]).await), [1, 2, 3], "any of the types");
    assert_eq!(ns(&read(vec![item(&[], &[one])]).await), [1, 2], "by tag");
    assert_eq!(ns(&read(vec![item(&[], &[one, two])]).await), [2], "every one of the tags");
    assert_eq!(ns(&read(vec![item(&[a], &[two])]).await), [3], "by type and tag");
    assert_eq!(ns(&read(vec![item(&[b], &[]), item(&[a], &[two])]).await), [2, 3], "items are ORed");

    let appended = |result: Result<String, AppendError>, what: &str| match result {
        Ok(position) => position,
        Err(AppendError::Integrity) => panic!("{what}: the condition failed"),
        Err(AppendError::Other(e)) => panic!("{what}: {e}"),
    };
    let refused = |result: Result<String, AppendError>, what: &str| match result {
        Err(AppendError::Integrity) => {}
        Ok(position) => panic!("{what}: appended at {position}"),
        Err(AppendError::Other(e)) => panic!("{what}: {e}"),
    };
    let gamma = |n| vec![event(c, &[], n)];
    let delta = format!("Delta{run}");
    let delta = || item(&[&delta], &[]);
    refused(store.append(gamma(9), condition(vec![item(&[a], &[])], None)).await, "a match, no after: the whole log");
    refused(store.append(gamma(9), condition(vec![item(&[a], &[])], Some(p1))).await, "a match after `after`");
    refused(store.append(gamma(9), condition(vec![item(&[b], &[]), item(&[], &[two])], Some(p2))).await, "items are ORed");
    let p4 = appended(store.append(gamma(4), condition(vec![item(&[a], &[])], Some(p3))).await, "no match after `after`");
    appended(store.append(gamma(5), condition(vec![item(&[], &[one])], Some(p2))).await, "a match only at `after`");
    appended(store.append(gamma(6), condition(vec![delta()], None)).await, "no match");
    let p7 = appended(store.append(gamma(7), condition(vec![], None)).await, "no items fail on nothing");
    assert_eq!(ns(&read(ours()).await), [1, 2, 3, 4, 5, 6, 7], "refused appends left nothing");
    assert_eq!(store.head().await.expect("head"), Some(p7), "head is the last position");

    // `after` holds for every item, wherever it is in the query.
    let either = |first: QueryItem, second: QueryItem| condition(vec![first, second], Some(&p4));
    refused(store.append(gamma(99), either(item(&[c], &[]), delta())).await, "the first item matches after `after`");
    refused(store.append(gamma(99), either(delta(), item(&[c], &[]))).await, "the last item matches after `after`");
    appended(store.append(gamma(8), either(item(&[a], &[]), item(&[], &[two]))).await, "matches only before `after`");

    // On a new server, the positions of these go from one digit to two.
    store.append((9..=20).map(|n| event(c, &[], n)).collect(), None).await.expect("append");
    assert_eq!(ns(&read(ours()).await), (1..=20).collect::<Vec<_>>(), "in the order they were appended");

    // Tags are any text.
    for (n, special) in (21..).zip(["\"", "\\", "\\u0007", "\n\r\t", "\u{7}", "\u{8}\u{c}", "ä 😀"]) {
        let tag = format!("Run{run}:{special}:x");
        store.append(vec![event(c, &[&tag], n)], None).await.expect("append");
        let query = || vec![item(&[], &[&tag])];
        assert_eq!(ns(&read(query()).await), [u64::from(n)], "by the tag {tag:?}");
        refused(store.append(gamma(99), condition(query(), None)).await, "a match by a special tag");
    }

    // More than a page holds.
    let many = format!("Many{run}");
    for from in (0..2500).step_by(500) {
        store.append((from..from + 500).map(|n| event(&many, &[], n)).collect(), None).await.expect("append");
    }
    assert_eq!(ns(&read(vec![item(&[&many], &[])]).await), (0..2500).collect::<Vec<_>>(), "all pages, in order");
}

#[tokio::test]
async fn memory() {
    suite("memory://", None).await;
}

#[tokio::test]
async fn http() {
    match std::env::var("DCB_TEST_STORE") {
        Ok(url) => suite(&url, std::env::var("DCB_TEST_STORE_TOKEN").ok().as_deref()).await,
        Err(_) => eprintln!("skipped: DCB_TEST_STORE names no store"),
    }
}

#[tokio::test]
async fn names_no_password_of_a_url_it_refuses() {
    for url in ["postgres://user:pw@localhost:5432/db", "http://user:pw@localhost:1", "user:pw@localhost"] {
        let refused = EventStore::connect(url, None, Duration::from_secs(1)).await.err().expect("refused").to_string();
        assert!(!refused.contains("pw"), "{refused}");
    }
}
