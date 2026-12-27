//! When a page that answers nothing is waited for, and for how long. Time is
//! paused, so the seconds below do not depend on the machine.

use super::lost_link::paused_peer;
use super::*;

/// A Chrome whose page is busy or stuck.
#[derive(Clone, Copy)]
struct Page {
    /// Seconds until it answers; `None` for never.
    answers_after: Option<u64>,
    /// Whether a script is running on it until then.
    runs_script: bool,
    /// Share of a processor its renderer gets.
    share: f64,
    /// Share the renderer of another tab gets.
    other_share: f64,
}

const ENDLESS_LOOP: Page = Page {
    answers_after: None,
    runs_script: true,
    share: 1.0,
    other_share: 0.0,
};

const FROZEN: Page = Page {
    runs_script: false,
    share: 0.0,
    ..ENDLESS_LOOP
};

/// How a call on `page` ends, and after how many seconds.
async fn call(page: Page) -> (Result<Value>, u64) {
    let (transport, mut peer) = paused_peer().await;
    let params = json!({});
    let started = tokio::time::Instant::now();
    let call = async {
        let result = transport.send_to_session_str("page", "DOM.getDocument", &params);
        (result.await, started.elapsed().as_secs())
    };
    let chrome = async {
        let answer_at = async {
            match page.answers_after {
                Some(seconds) => tokio::time::sleep(Duration::from_secs(seconds)).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(answer_at);
        let mut document = Value::Null;
        loop {
            let command = tokio::select! {
                () = &mut answer_at => break,
                message = peer.next() => message.unwrap().unwrap(),
            };
            let Message::Text(command) = command else {
                peer.flush().await.unwrap();
                continue;
            };
            let command: Value = serde_json::from_str(&command).unwrap();
            let id = &command["id"];
            let reply = match command["method"].as_str().unwrap() {
                "DOM.getDocument" => {
                    document = id.clone();
                    continue;
                }
                "Browser.getVersion" => json!({"id":id,"result":{}}),
                "Performance.getMetrics" if page.runs_script => {
                    json!({"id":id,"result":{"metrics":[]}})
                }
                "SystemInfo.getProcessInfo" => {
                    let seconds = started.elapsed().as_secs_f64();
                    json!({"id":id,"result":{"processInfo":[
                        {"type":"browser","id":1,"cpuTime":seconds},
                        {"type":"renderer","id":2,"cpuTime":7.0 + seconds * page.share},
                        {"type":"renderer","id":3,"cpuTime":seconds * page.other_share},
                    ]}})
                }
                _ => continue,
            };
            send_json(&mut peer, reply).await;
        }
        send_json(&mut peer, json!({"id":document,"result":{"ok":true}})).await;
        std::future::pending::<()>().await;
    };
    tokio::select! {
        ended = call => ended,
        () = chrome => unreachable!(),
    }
}

async fn answered(page: Page) {
    let (reply, after) = call(page).await;
    assert_eq!(reply.unwrap()["ok"], true, "after {after}s");
}

async fn hung(page: Page, between: std::ops::RangeInclusive<u64>) {
    let (reply, after) = call(page).await;
    let error = reply.unwrap_err();
    assert_eq!(error.code(), crate::ErrorCode::Unresponsive, "{error}");
    assert!(between.contains(&after), "{after}");
}

#[tokio::test]
async fn a_script_that_gets_a_quarter_of_a_processor_is_waited_for() {
    answered(Page {
        answers_after: Some(18),
        share: 0.25,
        ..ENDLESS_LOOP
    })
    .await;
}

#[tokio::test]
async fn an_endless_loop_with_a_processor_to_itself_fails_as_soon_as_ever() {
    hung(ENDLESS_LOOP, 10..=12).await;
}

#[tokio::test]
async fn an_endless_loop_on_a_small_machine_fails_once_it_had_the_same_processor_time() {
    // 4 processor seconds from the probe on, at 5s.
    hung(
        Page {
            share: 0.25,
            ..ENDLESS_LOOP
        },
        20..=24,
    )
    .await;
}

#[tokio::test]
async fn a_frozen_page_fails_as_soon_as_ever_beside_a_busy_tab_on_a_small_machine() {
    hung(
        Page {
            other_share: 0.25,
            ..FROZEN
        },
        10..=12,
    )
    .await;
}

#[tokio::test]
async fn a_chrome_that_reports_no_processor_time_gets_no_longer_wait() {
    hung(
        Page {
            share: 0.0,
            ..ENDLESS_LOOP
        },
        10..=12,
    )
    .await;
}
