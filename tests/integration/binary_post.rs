use crate::support;
use serde_json::{json, Value};
use std::time::Duration;
use support::{HttpFixture, Response};

const SIZES: [usize; 3] = [256, 18_000, 32_768];

async fn post_fixture() -> HttpFixture {
    HttpFixture::start(|request| async move {
        let Some(case) = request.target.strip_prefix("/post/") else {
            return Response::html("<!doctype html><title>POST fixture</title>");
        };
        let (kind, size) = case.split_once('/').unwrap();
        let expected = payload(kind, size.parse().unwrap());
        Response {
            status: if request.body == expected {
                "200 OK"
            } else {
                "422 Unprocessable Content"
            },
            headers: vec![("Content-Type".into(), "application/octet-stream".into())],
            // Echo the actual bytes, not the expected body, for an independent JS comparison.
            body: request.body,
            body_gate: None,
        }
    })
    .await
}

fn payload(kind: &str, size: usize) -> Vec<u8> {
    (0..size)
        .map(|index| {
            if kind == "text" {
                ((index * 17 + 31) % 95 + 32) as u8
            } else {
                // Every 256 bytes includes all byte values, including invalid UTF-8.
                ((index * 73 + 19) % 256) as u8
            }
        })
        .collect()
}

const POST_SCRIPT: &str = r"async ({ api, kind, size }) => {
    const expected = Uint8Array.from({ length: size }, (_, index) =>
        kind === 'text' ? (index * 17 + 31) % 95 + 32 : (index * 73 + 19) % 256);
    const body = kind === 'text'
        ? Array.from(expected, byte => String.fromCharCode(byte)).join('')
        : expected;
    const url = `/post/${kind}/${size}`;
    let status, received;
    if (api === 'fetch') {
        const controller = new AbortController();
        const deadline = setTimeout(() => controller.abort(), 3000);
        try {
            const response = await fetch(url, {
                method: 'POST', body, signal: controller.signal,
            });
            status = response.status;
            received = new Uint8Array(await response.arrayBuffer());
        } finally {
            clearTimeout(deadline);
        }
    } else {
        const response = await new Promise((resolve, reject) => {
            const xhr = new XMLHttpRequest();
            xhr.open('POST', url);
            xhr.responseType = 'arraybuffer';
            xhr.timeout = 3000;
            xhr.onload = () => resolve({ status: xhr.status, body: xhr.response });
            xhr.onerror = () => reject(new Error('XHR network error'));
            xhr.ontimeout = () => reject(new Error('XHR deadline exceeded'));
            xhr.onabort = () => reject(new Error('XHR aborted'));
            xhr.send(body);
        });
        status = response.status;
        received = new Uint8Array(response.body);
    }
    return {
        status,
        length: received.length,
        matches: received.length === expected.length &&
            received.every((byte, index) => byte === expected[index]),
    };
}";

#[tokio::test]
#[ignore = "requires Chrome; local binary POST integrity fixture"]
async fn interception_preserves_text_and_binary_posts_for_xhr_and_fetch() {
    let fixture = post_fixture().await;
    // Proxy credentials turn on Fetch interception; the loopback fixture
    // bypasses the (unreachable) proxy.
    for intercept in [false, true] {
        let browser = support::pinned(|config| {
            if intercept {
                config.proxy =
                    Some(eoka::Proxy::new("http://127.0.0.1:9").with_credentials("user", "pass"));
            }
            config.cdp_timeout = Duration::from_secs(5);
        })
        .await
        .unwrap();
        let outcome = async {
            let page = browser
                .new_page(&fixture.url)
                .await
                .map_err(|error| format!("opening fixture: {error}"))?;
            for api in ["xhr", "fetch"] {
                for kind in ["text", "binary"] {
                    for size in SIZES {
                        let case = json!({ "api": api, "kind": kind, "size": size });
                        let script = format!("({POST_SCRIPT})({case})");
                        let result: Value = page
                            .eval(&script)
                            .await
                            .map_err(|error| format!("intercept={intercept}, {case}: {error}"))?;
                        let expected = json!({ "status": 200, "length": size, "matches": true });
                        if result != expected {
                            return Err(format!(
                                "intercept={intercept}, {case}: expected {expected}, got {result}"
                            ));
                        }
                    }
                }
            }
            Ok::<(), String>(())
        }
        .await;
        // A failing request must not leave Chrome running while the test panics.
        let closed = browser.close().await;
        assert!(outcome.is_ok(), "{}", outcome.unwrap_err());
        closed.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; JavaScript UTF-16 result regression"]
async fn javascript_lone_surrogates_return_without_stalling_the_transport() {
    let browser = support::pinned(|config| {
        config.cdp_timeout = Duration::from_secs(5);
    })
    .await
    .unwrap();
    let outcome = async {
        let page = browser.new_page("about:blank").await?;
        let value: Value = page
            .eval(
                r#"({
                    high: "\uD800",
                    low: "\uDC00",
                    paired: "\uD834\uDD1E",
                    literal: "\\uD800",
                    nested: ["before\uD800after", "\uD800A"]
                })"#,
            )
            .await?;
        let next: i32 = page.eval("6 * 7").await?;
        Ok::<_, eoka::Error>((value, next))
    }
    .await;
    let closed = browser.close().await;
    let (value, next) = outcome.unwrap();
    assert_eq!(
        value,
        json!({
            "high": "\u{fffd}",
            "low": "\u{fffd}",
            "paired": "\u{1d11e}",
            "literal": "\\uD800",
            "nested": ["before\u{fffd}after", "\u{fffd}A"]
        })
    );
    assert_eq!(next, 42);
    closed.unwrap();
}
