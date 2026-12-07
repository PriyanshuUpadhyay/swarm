//! Tests for server follow.

use super::*;
use crate::serve::test_support::*;
use view::event::Event;

#[tokio::test]
async fn row_followers_replay_late_subscribers_and_stop_after_the_last_reference() {
    let fixture = Fixture::new();
    let key = format!("{}:chair", fixture.session);
    let size = std::fs::metadata(&fixture.log).unwrap().len();
    for (stream, from) in [("one", size), ("two", 0)] {
        fixture
            .app
            .hub
            .lock()
            .unwrap()
            .streams
            .insert(stream.into(), client(&[]));
        let _ = subscribe(
            State(fixture.app.clone()),
            Json(Subscription {
                stream: stream.into(),
                keys: vec![SubscriptionKey {
                    key: key.clone(),
                    from,
                }],
            }),
        )
        .await
        .unwrap();
        until_cursor(&fixture.app, stream, &key, size).await;
    }
    let mut done = {
        let hub = fixture.app.hub.lock().unwrap();
        assert_eq!(hub.followers.len(), 1);
        assert!(
            !hub.streams["one"]
                .queue
                .iter()
                .any(|frame| frame.name == "rows")
        );
        assert!(
            hub.streams["two"]
                .queue
                .iter()
                .any(|frame| frame.name == "rows")
        );
        hub.followers[&key].done.clone()
    };
    drop(Events {
        app: fixture.app.clone(),
        id: "one".into(),
    });
    assert_eq!(fixture.app.hub.lock().unwrap().followers.len(), 1);
    drop(Events {
        app: fixture.app.clone(),
        id: "two".into(),
    });
    tokio::time::timeout(Duration::from_secs(1), done.wait_for(|value| *value))
        .await
        .unwrap()
        .unwrap();
    let hub = fixture.app.hub.lock().unwrap();
    assert!(hub.followers.is_empty());
    assert_eq!(hub.row_cache.len(), 1);
}

#[tokio::test]
async fn a_page_end_without_a_newline_keeps_the_follower() {
    let fixture = Fixture::new();
    std::fs::write(&fixture.log, "prefix\nline\n").unwrap();
    let source = std::fs::File::open(&fixture.log).unwrap();
    let end = source.metadata().unwrap().len();
    let key = "drifted-chat";
    let generation = "same-follower";
    let (stop, _) = watch::channel(false);
    let (_, done) = watch::channel(false);
    fixture.app.hub.lock().unwrap().followers.insert(
        key.into(),
        Follower {
            generation: generation.into(),
            from: 1,
            stop,
            done,
            rows: Some(ReaderRows::empty(1, false)),
            rendering_rows: false,
            rows_version: 0,
            rows_changed: watch::channel(()).0,
        },
    );
    let event = Event::UserMessageChunk {
        text: "fallback".into(),
    }
    .into();
    let mut batches = vec![(end - 1, vec![event])];
    flush_transcript(
        &Arc::downgrade(&fixture.app),
        key,
        generation,
        &mut batches,
        &source,
    )
    .await
    .unwrap();
    {
        let hub = fixture.app.hub.lock().unwrap();
        let follower = &hub.followers[key];
        assert_eq!(follower.generation, generation);
        assert_eq!(follower.from, end - 1);
        assert!(
            matches!(&follower.rows.as_ref().unwrap().records[&(1, 0)].event.event, Event::UserMessageChunk { text } if text == "fallback")
        );
    }
    let mut batches = vec![(end, vec![])];
    flush_transcript(
        &Arc::downgrade(&fixture.app),
        key,
        generation,
        &mut batches,
        &source,
    )
    .await
    .unwrap();
    std::fs::OpenOptions::new()
        .append(true)
        .open(&fixture.log)
        .unwrap()
        .write_all(b"next\n")
        .unwrap();
    let mut batches = vec![(
        end + 5,
        vec![
            Event::UserMessageChunk {
                text: "next".into(),
            }
            .into(),
        ],
    )];
    flush_transcript(
        &Arc::downgrade(&fixture.app),
        key,
        generation,
        &mut batches,
        &source,
    )
    .await
    .unwrap();
    let hub = fixture.app.hub.lock().unwrap();
    let follower = &hub.followers[key];
    assert_eq!(follower.from, end + 5);
    assert!(
        matches!(&follower.rows.as_ref().unwrap().records[&(end, 0)].event.event, Event::UserMessageChunk { text } if text == "next")
    );
}
