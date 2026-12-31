use super::handle::decode_chunk;
use super::state::Phase;
use super::*;
use crate::cdp::test_peer::{next_command, send_json, Peer};
use crate::cdp::types::IoReadResult;
use crate::{ErrorCode, Page};
use base64::Engine;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::{atomic::Ordering, Arc};

async fn command(peer: &mut Peer, method: &str) -> Value {
    let command = next_command(peer).await;
    assert_eq!(command["method"], method);
    command
}

async fn reply(peer: &mut Peer, command: &Value, result: Value) {
    send_json(peer, json!({"id":command["id"],"result":result})).await;
}

async fn reject(peer: &mut Peer, command: &Value, code: i64, message: &str) {
    send_json(
        peer,
        json!({"id":command["id"],"error":{"code":code,"message":message}}),
    )
    .await;
}

type Fixture = (Arc<crate::cdp::Connection>, Page, Peer);

async fn fixture() -> Fixture {
    shared_fixtures(1).await.pop().unwrap()
}

async fn shared_fixtures(count: usize) -> Vec<Fixture> {
    // One listener: recordings are admitted per endpoint, so fixtures share its URL.
    let listener = Arc::new(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap());
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let mut fixtures = Vec::new();
    for index in 0..count {
        let listener = Arc::clone(&listener);
        let accepted = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(socket).await.unwrap()
        });
        let connection = Arc::new(crate::cdp::Connection::new(
            crate::cdp::Transport::connect(
                &url,
                Duration::from_secs(1),
                crate::cdp::CommandFilter::AllowAll,
            )
            .await
            .unwrap(),
        ));
        let mut peer = accepted.await.unwrap();
        let connecting = Arc::clone(&connection);
        let attached =
            tokio::spawn(async move { connecting.attach_to_target("recorded-target").await });
        let request = command(&mut peer, "Target.attachToTarget").await;
        let session_id = if index == 0 {
            "recording-session"
        } else {
            "other-session"
        };
        reply(&mut peer, &request, json!({"sessionId":session_id})).await;
        let page = Page::new(
            attached.await.unwrap().unwrap(),
            Arc::new(crate::BrowserConfig::default()),
        );
        fixtures.push((connection, page, peer));
    }
    fixtures
}

async fn start(page: &Page, peer: &mut Peer) -> NativeRecording {
    let page = page.clone();
    let task = tokio::spawn(async move {
        page.start_recording(NativeRecordingOptions {
            fps: Some(60.0),
            max_width: Some(1280),
            max_height: Some(720),
        })
        .await
    });
    let ready = command(peer, "Runtime.evaluate").await;
    reply(
        peer,
        &ready,
        json!({"result":{"type":"object","value":{"ready":true,"top":true}}}),
    )
    .await;
    let request = command(peer, "Page.startScreenRecording").await;
    assert_eq!(
        request["params"],
        json!({"audio":false,"maxWidth":1280,"maxHeight":720,"frameRate":60})
    );
    reply(peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap()
}

#[test]
fn native_integer_options_and_chunk_boundaries() {
    for fps in [0.0, -1.0, 0.5, 30.5, 121.0, f64::INFINITY, f64::NAN] {
        assert!(matches!(
            NativeRecordingOptions {
                fps: Some(fps),
                ..NativeRecordingOptions::default()
            }
            .params(),
            Err(e) if e.code() == ErrorCode::InvalidArgument
        ));
    }
    for dimension in [0, i32::MAX as u32 + 1] {
        assert!(NativeRecordingOptions {
            max_width: Some(dimension),
            ..NativeRecordingOptions::default()
        }
        .params()
        .is_err());
        assert!(NativeRecordingOptions {
            max_height: Some(dimension),
            ..NativeRecordingOptions::default()
        }
        .params()
        .is_err());
    }
    for size in [0, CHUNK_BYTES - 1, CHUNK_BYTES] {
        let data = vec![0xa5; size];
        let chunk = decode_chunk(IoReadResult {
            data: base64::engine::general_purpose::STANDARD.encode(&data),
            base64_encoded: true,
            eof: true,
        })
        .unwrap();
        assert_eq!(chunk, RecordingChunk { data, eof: true });
    }
    for encoded in [false, true] {
        let data = "x".repeat(CHUNK_BYTES + 1);
        let data = if encoded {
            base64::engine::general_purpose::STANDARD.encode(data)
        } else {
            data
        };
        assert!(decode_chunk(IoReadResult {
            data,
            base64_encoded: encoded,
            eof: false
        })
        .is_err());
    }
    assert!(decode_chunk(IoReadResult {
        data: "not-base64".into(),
        base64_encoded: true,
        eof: false
    })
    .is_err());
}

#[tokio::test]
async fn stop_once_read_bounded_eof_and_close_both_native_handles() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    assert!(matches!(
        page.start_recording(NativeRecordingOptions::default())
            .await,
        Err(e) if e.code() == ErrorCode::Busy
    ));
    assert!(matches!(
        recording.read_chunk().await,
        Err(e) if e.code() == ErrorCode::InvalidState
    ));
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"stop-stream"})).await;
    task.await.unwrap().unwrap();
    recording.stop().await.unwrap();
    let reading = Arc::clone(&recording);
    let task = tokio::spawn(async move { reading.read_chunk().await });
    let request = command(&mut peer, "IO.read").await;
    assert_eq!(
        request["params"],
        json!({"handle":"stop-stream","size":65536})
    );
    reply(
        &mut peer,
        &request,
        json!({"data":"AAEC/w==","base64Encoded":true,"eof":true}),
    )
    .await;
    assert_eq!(
        task.await.unwrap().unwrap(),
        RecordingChunk {
            data: vec![0, 1, 2, 255],
            eof: true
        }
    );
    assert_eq!(
        recording.read_chunk().await.unwrap(),
        RecordingChunk {
            data: Vec::new(),
            eof: true
        }
    );
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.close().await });
    for stream in ["start-stream", "stop-stream"] {
        let request = command(&mut peer, "IO.close").await;
        assert_eq!(request["params"]["handle"], stream);
        reply(&mut peer, &request, json!({})).await;
    }
    task.await.unwrap().unwrap();
    recording.close().await.unwrap();
    let replacement = Arc::new(start(&page, &mut peer).await);
    // Old handles must not accidentally close the target's replacement recording.
    recording.close().await.unwrap();
    drop(recording);
    let cancelling = Arc::clone(&replacement);
    let task = tokio::spawn(async move { cancelling.cancel().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn cancelled_start_retains_target_until_owned_stop_and_close() {
    let (connection, page, mut peer) = fixture().await;
    let starting = page.clone();
    let task = tokio::spawn(async move {
        starting
            .start_recording(NativeRecordingOptions::default())
            .await
    });
    let ready = command(&mut peer, "Runtime.evaluate").await;
    reply(
        &mut peer,
        &ready,
        json!({"result":{"value":{"ready":true,"top":true}}}),
    )
    .await;
    let request = command(&mut peer, "Page.startScreenRecording").await;
    task.abort();
    let _ = task.await;
    assert!(matches!(
        page.start_recording(NativeRecordingOptions::default())
            .await,
        Err(e) if e.code() == ErrorCode::Busy
    ));
    reply(&mut peer, &request, json!({"stream":"abandoned-stream"})).await;
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"abandoned-stream"})).await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    // Await bounded teardown to avoid racing its target release acknowledgement.
    connection.cancel_recordings().await.unwrap();
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn unsupported_and_not_ready_fail_without_fallback_or_stop() {
    let (connection, page, mut peer) = fixture().await;
    for top in [false, true] {
        let starting = page.clone();
        let task = tokio::spawn(async move {
            starting
                .start_recording(NativeRecordingOptions::default())
                .await
        });
        if top {
            // A loading document is polled until it completes.
            let request = command(&mut peer, "Runtime.evaluate").await;
            reply(
                &mut peer,
                &request,
                json!({"result":{"value":{"ready":false,"top":true}}}),
            )
            .await;
        }
        let request = command(&mut peer, "Runtime.evaluate").await;
        reply(
            &mut peer,
            &request,
            json!({"result":{"value":{"ready":true,"top":top}}}),
        )
        .await;
        if top {
            let request = command(&mut peer, "Page.startScreenRecording").await;
            reject(
                &mut peer,
                &request,
                -32601,
                "Page.startScreenRecording wasn't found",
            )
            .await;
            assert!(matches!(
                task.await.unwrap(),
                Err(e) if e.code() == ErrorCode::Unsupported
            ));
        } else {
            assert!(matches!(
                task.await.unwrap(),
                Err(e) if e.code() == ErrorCode::PreconditionFailed
            ));
        }
    }
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn unacknowledged_stop_is_never_repeated_and_retains_reservation() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reject(&mut peer, &request, -32000, "native finalization failed").await;
    assert!(matches!(
        task.await.unwrap(),
        Err(e) if e.code() == ErrorCode::CleanupUncertain
    ));
    assert!(matches!(
        recording.stop().await,
        Err(e) if e.code() == ErrorCode::CleanupUncertain
    ));
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.cancel().await });
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    assert!(matches!(
        task.await.unwrap(),
        Err(e) if e.code() == ErrorCode::CleanupUncertain
    ));
    assert!(matches!(
        page.start_recording(NativeRecordingOptions::default())
            .await,
        Err(e) if e.code() == ErrorCode::Busy
    ));
    assert!(connection.disconnect().await.is_err());
    assert!(connection.transport().is_closed());
}

#[tokio::test]
async fn borrowed_disconnect_stops_owned_recording_without_browser_close() {
    let (connection, page, mut peer) = fixture().await;
    let recording = start(&page, &mut peer).await;
    let closing = Arc::clone(&connection);
    let task = tokio::spawn(async move { closing.disconnect().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    assert!(connection.transport().is_closed());
    assert!(matches!(
        recording.stop().await,
        Err(e) if e.code() == ErrorCode::Transport || e.code() == ErrorCode::CdpError
    ));
}

#[tokio::test]
async fn wait_for_failure_ends_after_close_and_after_disconnect() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.close().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(1), recording.wait_for_failure())
        .await
        .unwrap();
    assert_eq!(ended.code(), ErrorCode::InvalidState);

    let recording = start(&page, &mut peer).await;
    drop(peer);
    let ended = tokio::time::timeout(Duration::from_secs(2), recording.wait_for_failure())
        .await
        .unwrap();
    assert!(matches!(
        ended.code(),
        ErrorCode::Transport | ErrorCode::PreconditionFailed
    ));
    drop(recording);
    drop(connection);
}

#[tokio::test]
async fn partial_stream_cleanup_retries_only_the_unacknowledged_handle() {
    for failed_stream in ["start-stream", "stop-stream"] {
        let (connection, page, mut peer) = fixture().await;
        let recording = Arc::new(start(&page, &mut peer).await);
        let closing = Arc::clone(&recording);
        let task = tokio::spawn(async move { closing.cancel().await });
        let request = command(&mut peer, "Page.stopScreenRecording").await;
        reply(&mut peer, &request, json!({"stream":"stop-stream"})).await;
        for stream in ["start-stream", "stop-stream"] {
            let request = command(&mut peer, "IO.close").await;
            assert_eq!(request["params"]["handle"], stream);
            if stream == failed_stream {
                reject(&mut peer, &request, -32000, "stream cleanup failed").await;
            } else {
                reply(&mut peer, &request, json!({})).await;
            }
        }
        assert!(matches!(
            task.await.unwrap(),
            Err(e) if e.code() == ErrorCode::CleanupUncertain
        ));
        assert!(matches!(
            page.start_recording(NativeRecordingOptions::default())
                .await,
            Err(e) if e.code() == ErrorCode::Busy
        ));
        let closing = Arc::clone(&recording);
        let task = tokio::spawn(async move { closing.close().await });
        let request = command(&mut peer, "IO.close").await;
        assert_eq!(request["params"]["handle"], failed_stream);
        reply(&mut peer, &request, json!({})).await;
        task.await.unwrap().unwrap();
        assert!(recording.state.finished.load(Ordering::Acquire));
        recording.close().await.unwrap();
        connection.disconnect().await.unwrap();
    }
}

#[tokio::test]
async fn read_error_closes_storage_and_never_reissues_stop() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap();
    let reading = Arc::clone(&recording);
    let task = tokio::spawn(async move { reading.read_chunk().await });
    let request = command(&mut peer, "IO.read").await;
    reject(&mut peer, &request, -32000, "backing storage read failed").await;
    assert!(
        matches!(task.await.unwrap(), Err(e) if e.code() == ErrorCode::Transport || e.code() == ErrorCode::CdpError)
    );
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    recording.close().await.unwrap();
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn target_loss_health_signal_does_not_wait_for_native_command_completion() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    send_json(
        &mut peer,
        json!({"method":"Target.targetDestroyed","params":{"targetId":"recorded-target"}}),
    )
    .await;
    assert!(matches!(
        tokio::time::timeout(Duration::from_millis(500), recording.wait_for_failure())
            .await
            .unwrap(),
        e if e.code() == ErrorCode::PreconditionFailed
    ));
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    assert!(matches!(
        task.await.unwrap(),
        Err(e) if e.code() == ErrorCode::PreconditionFailed
    ));
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.close().await });
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    connection.disconnect().await.unwrap();
}

/// Regression: the video of a crashed tab was given up, though Chrome's
/// browser process still had it.
#[tokio::test]
async fn a_crashed_tab_still_gives_its_video() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    // Chrome detaches the inspector once it disposes of the dead renderer.
    for method in ["Inspector.targetCrashed", "Inspector.detached"] {
        send_json(
            &mut peer,
            json!({"method":method,"sessionId":"recording-session","params":{}}),
        )
        .await;
    }
    let failure = tokio::time::timeout(Duration::from_millis(300), recording.wait_for_failure());
    assert!(failure.await.is_err(), "the recording goes on");
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap();
    let reading = Arc::clone(&recording);
    let task = tokio::spawn(async move { reading.read_chunk().await });
    let request = command(&mut peer, "IO.read").await;
    reply(&mut peer, &request, json!({"data":"video","eof":true})).await;
    assert_eq!(task.await.unwrap().unwrap().data, b"video");
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.close().await });
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    connection.disconnect().await.unwrap();
}

/// Regression: Chrome drops the pictures on their way to its recorder, so a
/// click right before the stop was missing from the video.
#[tokio::test]
async fn a_stop_first_lets_the_last_change_reach_the_video() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let asked = std::time::Instant::now();
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    assert!(asked.elapsed() >= Duration::from_millis(90));
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap();
    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.close().await });
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    connection.disconnect().await.unwrap();
}

/// Regression: the close waited until the page answered or 10 seconds passed.
#[tokio::test]
async fn closing_the_tab_gives_up_a_start_that_waits_for_the_page() {
    let (connection, page, mut peer) = fixture().await;
    let starting = page.clone();
    let start = tokio::spawn(async move {
        starting
            .start_recording(NativeRecordingOptions::default())
            .await
    });
    command(&mut peer, "Runtime.evaluate").await;
    let closing = Arc::clone(&connection);
    let close = tokio::spawn(async move { closing.close_target("recorded-target").await });
    let request = tokio::time::timeout(
        Duration::from_secs(4),
        command(&mut peer, "Target.closeTarget"),
    )
    .await
    .expect("the close waited for the page");
    reply(&mut peer, &request, json!({"success":true})).await;
    close.await.unwrap().unwrap();
    let error = start.await.unwrap().map(drop).unwrap_err();
    assert_eq!(error.code(), ErrorCode::InvalidState);
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn explicit_target_close_preserves_cleanup_error_but_still_closes_only_the_target() {
    let (connection, page, mut peer) = fixture().await;
    let recording = start(&page, &mut peer).await;
    let closing = Arc::clone(&connection);
    let task = tokio::spawn(async move { closing.close_target("recorded-target").await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reject(&mut peer, &request, -32000, "native finalization failed").await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    let request = command(&mut peer, "Target.closeTarget").await;
    assert_eq!(request["params"]["targetId"], "recorded-target");
    reply(&mut peer, &request, json!({"success":true})).await;
    let error = task.await.unwrap().unwrap_err();
    assert!(error.to_string().contains("native finalization failed"));
    assert!(!connection.transport().is_closed());
    drop(recording);
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn cancelled_enqueued_read_cleans_up_instead_of_silently_losing_final_bytes() {
    let (connection, page, mut peer) = fixture().await;
    let recording = Arc::new(start(&page, &mut peer).await);
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap();

    let mut read = Box::pin(recording.read_chunk());
    assert!(
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(Future::poll(read.as_mut(), cx).is_pending())
        })
        .await
    );
    let request = command(&mut peer, "IO.read").await;
    reply(
        &mut peer,
        &request,
        json!({"data":"final bytes","eof":true}),
    )
    .await;
    // Wait until the worker has enqueued its result, without polling the caller's receiver.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if recording.state.lifecycle.lock().await.phase == Phase::Eof {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        recording.read_chunk().await,
        Err(e) if e.code() == ErrorCode::InvalidState && e.message().contains("awaiting delivery")
    ));
    assert!(!recording.state.cleanup_requested.load(Ordering::Acquire));
    drop(read);
    assert!(recording.state.cleanup_requested.load(Ordering::Acquire));
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    recording.close().await.unwrap();
    assert!(matches!(
        recording.read_chunk().await,
        Err(e) if e.code() == ErrorCode::InvalidState
    ));
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn another_connection_shares_admission_but_cannot_cancel_the_recording_on_disconnect() {
    let mut fixtures = shared_fixtures(2).await;
    let (other, other_page, mut other_peer) = fixtures.pop().unwrap();
    let (owner, owner_page, mut owner_peer) = fixtures.pop().unwrap();
    let recording = Arc::new(start(&owner_page, &mut owner_peer).await);
    assert!(matches!(
        other_page
            .start_recording(NativeRecordingOptions::default())
            .await,
        Err(e) if e.code() == ErrorCode::Busy
    ));

    let session = other_page.session.clone();
    let detach = tokio::spawn(async move { session.detach().await });
    let request = command(&mut other_peer, "Target.detachFromTarget").await;
    assert_eq!(request["params"]["sessionId"], "other-session");
    reply(&mut other_peer, &request, json!({})).await;
    detach.await.unwrap().unwrap();
    other.disconnect().await.unwrap();
    assert!(!owner.transport().is_closed());
    assert!(!recording.state.cleanup_requested.load(Ordering::Acquire));

    let closing = Arc::clone(&recording);
    let task = tokio::spawn(async move { closing.cancel().await });
    let request = command(&mut owner_peer, "Page.stopScreenRecording").await;
    assert_eq!(request["sessionId"], "recording-session");
    reply(&mut owner_peer, &request, json!({"stream":"start-stream"})).await;
    let request = command(&mut owner_peer, "IO.close").await;
    reply(&mut owner_peer, &request, json!({})).await;
    task.await.unwrap().unwrap();
    owner.disconnect().await.unwrap();
}

#[tokio::test]
async fn cancelled_disconnect_waiter_still_admits_cleanup_and_closes_transport() {
    let (connection, page, mut peer) = fixture().await;
    let recording = start(&page, &mut peer).await;
    let mut disconnect = Box::pin(connection.disconnect());
    // Poll only once, then cancel before the owned teardown/JoinSet tasks can run.
    assert!(
        std::future::poll_fn(|cx| {
            std::task::Poll::Ready(Future::poll(disconnect.as_mut(), cx).is_pending())
        })
        .await
    );
    drop(disconnect);
    let request = command(&mut peer, "Page.stopScreenRecording").await;
    reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
    let request = command(&mut peer, "IO.close").await;
    reply(&mut peer, &request, json!({})).await;
    tokio::time::timeout(Duration::from_secs(2), async {
        while !connection.transport().is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        recording.stop().await,
        Err(e) if e.code() == ErrorCode::Transport || e.code() == ErrorCode::CdpError
    ));
}

/// Starts and stops a recording on a scripted peer, ready to be read.
async fn stopped(page: &Page, peer: &mut Peer) -> Arc<NativeRecording> {
    let recording = Arc::new(start(page, peer).await);
    let stopping = Arc::clone(&recording);
    let task = tokio::spawn(async move { stopping.stop().await });
    let request = command(peer, "Page.stopScreenRecording").await;
    reply(peer, &request, json!({"stream":"start-stream"})).await;
    task.await.unwrap().unwrap();
    recording
}

/// Every chunk until EOF or an error.
fn read_all(
    recording: &Arc<NativeRecording>,
) -> tokio::task::JoinHandle<(Vec<u8>, Option<crate::Error>)> {
    let recording = Arc::clone(recording);
    tokio::spawn(async move {
        let mut bytes = Vec::new();
        loop {
            match recording.read_chunk().await {
                Ok(chunk) => {
                    bytes.extend(chunk.data);
                    if chunk.eof {
                        return (bytes, None);
                    }
                }
                Err(error) => return (bytes, Some(error)),
            }
        }
    })
}

/// The commands already sent: what a distant Chrome receives together, one
/// round trip after its last replies.
async fn round_trip(peer: &mut Peer) -> Vec<Value> {
    let mut commands = Vec::new();
    while let Ok(Some(message)) =
        tokio::time::timeout(Duration::from_millis(100), peer.next()).await
    {
        commands.push(serde_json::from_str(message.unwrap().to_text().unwrap()).unwrap());
    }
    commands
}

/// A stream position answering `IO.read` as Chrome does: in order, from where
/// the last read ended, with chunks as short as `sizes` says.
struct Stream {
    bytes: Vec<u8>,
    position: usize,
    sizes: Vec<usize>,
    reads: usize,
}

impl Stream {
    fn new(length: usize, sizes: &[usize]) -> Self {
        Self {
            bytes: std::iter::repeat_with(|| fastrand::u8(..))
                .take(length)
                .collect(),
            position: 0,
            sizes: sizes.to_vec(),
            reads: 0,
        }
    }

    async fn answer(&mut self, peer: &mut Peer, request: &Value) {
        assert_eq!(request["method"], "IO.read");
        // An explicit offset would skip or repeat bytes after a short chunk.
        assert_eq!(
            request["params"],
            json!({"handle":"start-stream","size":CHUNK_BYTES})
        );
        let size = self.sizes[self.reads % self.sizes.len()];
        self.reads += 1;
        let end = (self.position + size).min(self.bytes.len());
        let data = &self.bytes[self.position..end];
        self.position = end;
        let result = json!({
            "data":base64::engine::general_purpose::STANDARD.encode(data),
            "base64Encoded":true,
            "eof":end == self.bytes.len(),
        });
        reply(peer, request, result).await;
    }
}

#[tokio::test]
async fn draining_a_stream_takes_few_round_trips_and_keeps_every_byte() {
    let short = [CHUNK_BYTES, 1, 40_000, 7, 0, CHUNK_BYTES - 1, 12_345];
    // Full chunks, short ones, and a stream that ends in the first reply.
    for (length, sizes, chunks) in [
        (6_000_000, &[CHUNK_BYTES][..], 92),
        (2_000_000, &short[..], 76),
        (10, &[CHUNK_BYTES][..], 1),
    ] {
        let (connection, page, mut peer) = fixture().await;
        let recording = stopped(&page, &mut peer).await;
        let mut stream = Stream::new(length, sizes);
        let reading = read_all(&recording);
        let (mut trips, mut widest) = (0, 0);
        while !reading.is_finished() {
            let requests = round_trip(&mut peer).await;
            trips += usize::from(!requests.is_empty());
            widest = widest.max(requests.len());
            for request in &requests {
                stream.answer(&mut peer, request).await;
            }
        }
        let (bytes, error) = reading.await.unwrap();
        assert!(error.is_none(), "{error:?}");
        assert!(bytes == stream.bytes, "{length} bytes differ");
        assert!(stream.reads >= chunks, "{} reads", stream.reads);
        assert!(widest <= 16, "{widest} reads in flight");
        // One per chunk when reads wait for each other.
        assert!(trips <= 4 + chunks / 8, "{trips} round trips");
        let closing = Arc::clone(&recording);
        let task = tokio::spawn(async move { closing.close().await });
        let request = command(&mut peer, "IO.close").await;
        reply(&mut peer, &request, json!({})).await;
        task.await.unwrap().unwrap();
        connection.disconnect().await.unwrap();
    }
}

/// Reads until the full window of 16 reads is waiting, unanswered; returns
/// it with the task still reading.
async fn full_window(
    recording: &Arc<NativeRecording>,
    peer: &mut Peer,
    stream: &mut Stream,
) -> (
    tokio::task::JoinHandle<(Vec<u8>, Option<crate::Error>)>,
    Vec<Value>,
) {
    let reading = read_all(recording);
    let mut waiting = Vec::new();
    while waiting.len() < 16 {
        assert!(!reading.is_finished(), "the window never filled");
        for request in &waiting {
            stream.answer(peer, request).await;
        }
        waiting = round_trip(peer).await;
    }
    (reading, waiting)
}

#[tokio::test]
async fn a_failed_read_delivers_the_chunks_before_it_and_closes_once() {
    let (connection, page, mut peer) = fixture().await;
    let recording = stopped(&page, &mut peer).await;
    let mut stream = Stream::new(6_000_000, &[CHUNK_BYTES]);
    let (reading, waiting) = full_window(&recording, &mut peer, &mut stream).await;
    // Replies come out of order: the failure of the fourth read is not
    // reported before the three chunks ahead of it.
    reject(&mut peer, &waiting[3], -32000, "Read failed").await;
    for request in &waiting[..3] {
        stream.answer(&mut peer, request).await;
    }
    let mut sent = round_trip(&mut peer).await;
    let close = sent.pop().unwrap();
    assert_eq!(close["method"], "IO.close");
    assert!(sent.iter().all(|command| command["method"] == "IO.read"));
    // Replies nobody waits for any more change nothing.
    for request in &waiting[4..] {
        stream.answer(&mut peer, request).await;
    }
    reply(&mut peer, &close, json!({})).await;
    let delivered = stream.position - 12 * CHUNK_BYTES;
    let (bytes, error) = reading.await.unwrap();
    assert!(bytes == stream.bytes[..delivered]);
    assert!(error.unwrap().message().contains("Read failed"));
    recording.close().await.unwrap();
    assert!(round_trip(&mut peer).await.is_empty());
    connection.disconnect().await.unwrap();
}

#[tokio::test]
async fn closing_or_cancelling_with_reads_in_flight_closes_the_stream_once() {
    for cancelled in [false, true] {
        let (connection, page, mut peer) = fixture().await;
        let recording = stopped(&page, &mut peer).await;
        let mut stream = Stream::new(6_000_000, &[CHUNK_BYTES]);
        let (reading, waiting) = full_window(&recording, &mut peer, &mut stream).await;
        if cancelled {
            reading.abort();
        }
        // A caller that could not write a chunk (a full disk) closes early.
        let closing = Arc::clone(&recording);
        let closed = tokio::spawn(async move { closing.close().await });
        stream.answer(&mut peer, &waiting[0]).await;
        let sent = round_trip(&mut peer).await;
        let close = sent.last().unwrap();
        assert_eq!(close["method"], "IO.close");
        for request in &waiting[1..] {
            stream.answer(&mut peer, request).await;
        }
        reply(&mut peer, close, json!({})).await;
        closed.await.unwrap().unwrap();
        assert!(round_trip(&mut peer).await.is_empty());
        let error = recording.read_chunk().await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidState);
        // The target can record again, and nothing keeps the connection open.
        drop(start(&page, &mut peer).await);
        let request = command(&mut peer, "Page.stopScreenRecording").await;
        reply(&mut peer, &request, json!({"stream":"start-stream"})).await;
        let request = command(&mut peer, "IO.close").await;
        reply(&mut peer, &request, json!({})).await;
        connection.disconnect().await.unwrap();
    }
}

#[tokio::test]
async fn a_dropped_connection_ends_the_reads_at_once() {
    let (_connection, page, mut peer) = fixture().await;
    let recording = stopped(&page, &mut peer).await;
    let mut stream = Stream::new(6_000_000, &[CHUNK_BYTES]);
    let (reading, _waiting) = full_window(&recording, &mut peer, &mut stream).await;
    drop(peer);
    let (bytes, error) = tokio::time::timeout(Duration::from_secs(2), reading)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(error.unwrap().code(), ErrorCode::Transport);
    assert!(bytes == stream.bytes[..bytes.len()]);
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn chrome_reads_ahead_the_same_bytes_as_one_read_at_a_time() {
    let browser = crate::test_support::launch_chrome().await;
    let page = browser.new_page("about:blank").await.unwrap();
    page.eval(
        "const c=document.body.appendChild(document.createElement('canvas'));c.width=c.height=600;\
         const g=c.getContext('2d');window.drawn=0;(function draw(){drawn++;for(let i=0;i<400;i++){\
         g.fillStyle=`hsl(${Math.random()*360} 90% 50%)`;\
         g.fillRect(Math.random()*600,Math.random()*600,40,40)}requestAnimationFrame(draw)})()",
    )
    .discard()
    .await
    .unwrap();
    let recording = Arc::new(
        page.start_recording(NativeRecordingOptions::default())
            .await
            .unwrap(),
    );
    // Counted in frames, not seconds: a slow machine draws fewer a second.
    tokio::time::timeout(Duration::from_secs(60), async {
        while page.eval::<u32>("drawn").await.unwrap() < 200 {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    recording.stop().await.unwrap();
    let (bytes, error) = read_all(&recording).await.unwrap();
    assert!(error.is_none(), "{error:?}");
    let stream = recording.state.lifecycle.lock().await.streams[0]
        .clone()
        .unwrap();
    let mut expected: Vec<u8> = Vec::new();
    loop {
        let result: IoReadResult = page
            .session
            .send(
                "IO.read",
                &json!({"handle":stream,"offset":expected.len(),"size":CHUNK_BYTES}),
            )
            .await
            .unwrap();
        let chunk = decode_chunk(result).unwrap();
        expected.extend(&chunk.data);
        if chunk.eof {
            break;
        }
    }
    assert!(
        expected.len() > 4 * CHUNK_BYTES,
        "only {} bytes were recorded",
        expected.len()
    );
    assert!(bytes == expected, "{} vs {}", bytes.len(), expected.len());
    recording.close().await.unwrap();
    browser.close().await.unwrap();
}
