//! Tests for server events.

use super::*;
use crate::serve::test_support::*;

#[test]
fn queue_overflow_resets_every_affected_key_and_stays_bounded() {
    let mut stream = client(&[("s:one", 0), ("s:two", 0)]);
    for index in 0..QUEUE_LIMIT {
        let key = if index % 2 == 0 { "s:one" } else { "s:two" };
        stream.push(Frame::new("rows", json!({"index": index}), Some(key)));
    }
    stream.push(Frame::new("rows", json!({}), Some("s:three")));
    assert!(stream.queue.len() <= QUEUE_LIMIT);
    assert_eq!(stream.queue.len(), 3);
    for key in ["s:one", "s:two", "s:three"] {
        assert!(
            stream
                .queue
                .iter()
                .any(|frame| frame.name == "reset" && frame.key.as_deref() == Some(key))
        );
    }
    for version in 0..2000 {
        stream.push(Frame::new("snapshot", json!({"version": version}), None));
    }
    assert_eq!(stream.queue.len(), 4);
    assert_eq!(
        serde_json::from_str::<Value>(&stream.queue.back().unwrap().data).unwrap()["version"],
        1999
    );
}
#[test]
fn a_stalled_client_keeps_only_the_newest_live_text_of_each_key() {
    let mut stream = client(&[("s:one", 0), ("s:two", 0)]);
    for index in 0..2000 {
        let key = if index % 2 == 0 { "s:one" } else { "s:two" };
        stream.push(Frame::new("live", json!({"text": index}), Some(key)));
    }
    let texts: Vec<_> = stream
        .queue
        .iter()
        .map(|frame| serde_json::from_str::<Value>(&frame.data).unwrap()["text"].clone())
        .collect();
    assert_eq!(texts, [json!(1998), json!(1999)]);
}
#[test]
fn resetting_one_worker_only_invalidates_its_inflight_reads() {
    let fixture = Fixture::new();
    let mut hub = fixture.app.hub.lock().unwrap();
    let old = hub.begin_read("s:worker");
    let other = hub.begin_read("s:other");
    hub.transcript_reads.remove("s:worker");
    let new = hub.begin_read("s:worker");

    assert!(hub.check_read("s:worker", &old).is_err());
    assert!(hub.check_read("s:worker", &new).is_ok());
    assert!(hub.check_read("s:other", &other).is_ok());
}

#[test]
fn cold_row_cache_keeps_only_four_keys() {
    let fixture = Fixture::new();
    let mut hub = fixture.app.hub.lock().unwrap();
    for number in 0..12 {
        hub.cache_rows(format!("chat-{number}"), ReaderRows::empty(0, false));
    }
    assert_eq!(hub.row_cache.len(), 4);
    assert_eq!(hub.row_cache[0].0, "chat-8");
}
#[tokio::test]
async fn show_tells_each_open_page_to_open_the_chat() {
    let fixture = Fixture::new();
    fixture
        .app
        .hub
        .lock()
        .unwrap()
        .streams
        .insert("all".into(), client(&[]));
    let Json(answer) = show(
        State(fixture.app.clone()),
        Ok(Json(Show {
            session: "01a1-b2".into(),
        })),
    )
    .await
    .unwrap();
    assert_eq!(answer["pages"], 1);
    {
        let hub = fixture.app.hub.lock().unwrap();
        let frame = hub.streams["all"].queue.back().unwrap();
        assert_eq!(frame.name, "show");
        assert_eq!(
            serde_json::from_str::<Value>(&frame.data).unwrap()["session"],
            "01a1-b2"
        );
    }
    let bad = show(
        State(fixture.app.clone()),
        Ok(Json(Show {
            session: "../x".into(),
        })),
    )
    .await;
    assert!(bad.is_err());
}
