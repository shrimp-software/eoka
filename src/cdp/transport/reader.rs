//! WebSocket framing, command replies and event dispatch.

use super::interception::{EventAction, FetchInterceptor};
use super::pause_body::{BodyFilter, LARGE_FRAME};
use super::*;

/// The routing fields of a CDP message. A reply's result stays raw text:
/// the command's caller parses it into its own type on its own task, so a
/// large reply (a screenshot, a DOM tree) neither stalls the reader for every
/// other session nor is built twice, and one that can't be parsed fails only
/// its own command.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct Envelope {
    id: Option<u64>,
    method: Option<String>,
    session_id: Option<String>,
    params: Option<Box<RawValue>>,
    result: Option<Box<RawValue>>,
    error: Option<Value>,
}

/// One parsed CDP message: a reply to a command, an event, or neither.
enum Incoming {
    Reply {
        id: u64,
        result: Result<Box<RawValue>>,
    },
    Event(CdpEvent),
    Other,
}

impl Incoming {
    fn from_message(message: Envelope) -> Self {
        if let Some(id) = message.id {
            let result = match message.error {
                // CDP replies omit the method; `CommandResponse::wait` adds it.
                Some(error) => Err(Error::cdp_parts(
                    None,
                    Some(error.get("code").and_then(Value::as_i64).unwrap_or(-1)),
                    error_message(&error),
                )),
                None => Ok(message.result.unwrap_or_else(empty_result)),
            };
            return Self::Reply { id, result };
        }
        let Some(method) = message.method else {
            return Self::Other;
        };
        let params = match message.params {
            None => json!({}),
            Some(params) => match parse_lenient(params.get()) {
                Ok(params) => params,
                // Too deeply nested to build: no consumer could read it.
                Err(error) => {
                    tracing::warn!(%method, %error, "Dropped an unreadable CDP event");
                    return Self::Other;
                }
            },
        };
        if method == "Network.loadingFailed" {
            eprintln!("PROBE {:?} {params}", std::time::SystemTime::now());
        }
        Self::Event(CdpEvent {
            method,
            params,
            session_id: message.session_id.map(crate::SessionId::from),
        })
    }
}

/// The event in `text`, a CDP message that arrived inside another one.
pub(in crate::cdp) fn parse_event(text: &str) -> Option<CdpEvent> {
    match Incoming::from_message(parse_lenient(text).ok()?) {
        Incoming::Event(event) => Some(event),
        _ => None,
    }
}

/// The result of a reply that has none: an empty object.
fn empty_result() -> Box<RawValue> {
    #[expect(clippy::expect_used, reason = "a constant, valid JSON object")]
    RawValue::from_string("{}".to_owned()).expect("{} is valid JSON")
}

impl Transport {
    /// Deliver command replies, route private monitoring and Fetch events, then
    /// broadcast remaining events. When the socket ends, or the writer gives up,
    /// mark the transport closed and fail every pending command.
    pub(super) async fn reader_loop(
        mut source: WsSource,
        pending: Arc<PendingMap>,
        completion_state: ReaderCompletionState,
        event_tx: broadcast::Sender<Arc<CdpEvent>>,
        replies: WriteQueue,
        idle_routes: IdleRoutes,
        interception: Arc<FetchInterceptor>,
    ) {
        let ReaderCompletionState {
            closed,
            reason,
            shutdown,
            lifecycle,
            attach_routes,
            sessions,
            writer_failed,
        } = completion_state;
        // Automatic replies use their own id range, disjoint from commands and
        // within `i32`: Chrome silently drops commands with ids outside it.
        let mut auto_id: u64 = AUTO_ID_MAX;

        let exit_reason = loop {
            let message = match read_frame(&mut source, &writer_failed, &replies).await {
                Ok(Some(message)) => without_unread_body(message, &interception),
                Ok(None) => continue,
                Err(reason) => break reason,
            };
            let mut event = match decode(&message).map(Incoming::from_message) {
                Ok(Incoming::Event(event)) => event,
                Ok(Incoming::Reply { id, result }) => {
                    // A reply for an unknown id answers a command that already gave up.
                    if let Some(request) = pending.lock_unpoisoned().remove(&id) {
                        drop(request.sender.send(result));
                    }
                    continue;
                }
                Ok(Incoming::Other) => continue,
                Err(reason) => break reason,
            };
            let CdpEvent {
                method,
                params,
                session_id,
            } = &mut event;
            let session = session_id.as_ref().map(crate::SessionId::as_str);
            // Before private routing, which consumes monitor-session events.
            session_lifecycle(&pending, &sessions, &lifecycle, method, session, params);
            if network_idle::route_event(&idle_routes, session, method, params) {
                continue;
            }
            match interception.on_event(method, session, params) {
                EventAction::Consumed => {}
                // Ignore "no active receivers" errors.
                EventAction::Forward => {
                    let event = Arc::new(event);
                    if matches!(
                        event.method.as_str(),
                        "Target.attachedToTarget" | "Target.detachedFromTarget"
                    ) {
                        attach_routes
                            .lock_unpoisoned()
                            .retain(|route| route.send(Arc::clone(&event)).is_ok());
                    }
                    drop(event_tx.send(event));
                }
                EventAction::Reply { method, params } => {
                    auto_id = wrapping_next(auto_id, AUTO_ID_MIN, AUTO_ID_MAX);
                    #[expect(clippy::expect_used, reason = "the reply holds only JSON values")]
                    let response = serde_json::to_string(&CdpCommand {
                        id: auto_id,
                        method,
                        params: &params,
                        session_id: session,
                    })
                    .expect("CDP automatic reply contains only serializable JSON values");
                    if !queue_automatic(&replies, Message::Text(response.into())) {
                        break format!("CDP writer stopped before automatic {method}");
                    }
                }
            }
        };
        closed.store(true, Ordering::Release);
        // A stalled writer shuts the socket down; report its reason, not EOF.
        let exit_reason = reason.lock_unpoisoned().clone().unwrap_or(exit_reason);
        // Do not acquire the writer or flush frames on terminal failure: either
        // can be indefinitely blocked while the retained sink owns the socket.
        drop(shutdown);
        lifecycle.lock_unpoisoned().take();
        attach_routes.lock_unpoisoned().clear();
        interception.shutdown();

        // Drain all pending requests so callers fail immediately instead of
        // hanging until the per-command timeout fires.
        network_idle::disconnect(&idle_routes);
        let context = format!("WebSocket connection lost: {exit_reason}");
        let n = fail_pending(&pending, &context);
        if n > 0 {
            tracing::error!(
                "Reader loop exiting ({}), failing {} pending request(s)",
                exit_reason,
                n
            );
        }
        tracing::debug!("CDP reader loop ended ({})", exit_reason);
    }
}

/// The next text or binary frame. `Ok(None)` for control frames the reader
/// has handled; `Err` carries the reason the reader must stop.
async fn read_frame(
    source: &mut WsSource,
    writer_failed: &tokio::sync::Notify,
    replies: &WriteQueue,
) -> std::result::Result<Option<Message>, String> {
    // `next()` is cancel-safe: a partly read frame stays buffered.
    let next = match futures_util::future::select(
        std::pin::pin!(source.next()),
        std::pin::pin!(writer_failed.notified()),
    )
    .await
    {
        futures_util::future::Either::Left((next, _)) => next,
        // The writer recorded its reason; it replaces this after the loop.
        futures_util::future::Either::Right(((), _)) => {
            return Err("CDP writer stopped".to_string());
        }
    };
    match next {
        Some(Ok(message @ (Message::Text(_) | Message::Binary(_)))) => Ok(Some(message)),
        Some(Ok(Message::Ping(payload))) => {
            // Split streams don't auto-pong; the writer sends it first.
            if queue_automatic(replies, Message::Pong(payload)) {
                Ok(None)
            } else {
                Err("CDP writer stopped before a pong".to_string())
            }
        }
        Some(Ok(Message::Pong(_) | Message::Frame(_))) => Ok(None),
        Some(Ok(Message::Close(_))) => Err("WebSocket closed by server".to_string()),
        Some(Err(tokio_tungstenite::tungstenite::Error::Capacity(e))) => {
            let limit_mib = MAX_CDP_MESSAGE_BYTES / (1024 * 1024);
            tracing::error!(limit_mib, error = %e, "CDP message exceeded the size limit");
            Err(format!(
                "CDP message exceeded the {limit_mib} MiB limit ({e})"
            ))
        }
        Some(Err(e)) => Err(format!("WebSocket read error: {e}")),
        None => Err("WebSocket stream ended".to_string()),
    }
}

/// A large pause without the body nobody reads. A pipe drops it on arrival;
/// a WebSocket message arrives whole, but need not be parsed whole.
fn without_unread_body(message: Message, interception: &FetchInterceptor) -> Message {
    match &message {
        Message::Text(text)
            if text.len() > LARGE_FRAME && interception.ignores_body(text.as_bytes()) =>
        {
            let mut filter = BodyFilter::default();
            filter.feed(text.as_bytes());
            // Cut only at quotes and brackets, so still valid text.
            String::from_utf8(filter.finish()).map_or(message, |kept| Message::Text(kept.into()))
        }
        _ => message,
    }
}

/// Parse a frame as JSON. An unreadable frame may own a paused request or a
/// native completion, so it stops the reader rather than being dropped.
fn decode(message: &Message) -> std::result::Result<Envelope, String> {
    let Ok(text) = message.to_text() else {
        tracing::warn!(
            bytes = message.len(),
            "Invalid UTF-8 in CDP message; payload omitted"
        );
        return Err("Invalid UTF-8 in CDP message".to_string());
    };
    parse_lenient(text).map_err(|e| {
        tracing::warn!(
            line = e.line(),
            column = e.column(),
            bytes = text.len(),
            "Failed to parse CDP message; payload omitted"
        );
        format!(
            "Invalid CDP JSON at line {}, column {}",
            e.line(),
            e.column()
        )
    })
}

/// Queue an automatic reply on the writer's priority lane without waiting;
/// false once the writer has stopped.
pub(super) fn queue_automatic(replies: &WriteQueue, message: Message) -> bool {
    replies
        .send(WriteItem {
            message,
            claim: None,
            ack: None,
        })
        .is_ok()
}

/// CDP error text, keeping the optional `data` detail Chrome attaches.
fn error_message(error: &Value) -> String {
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("unknown");
    match error.get("data") {
        None | Some(Value::Null) => message.to_owned(),
        Some(Value::String(data)) if data.is_empty() => message.to_owned(),
        Some(Value::String(data)) => format!("{message}: {data}"),
        Some(data) => format!("{message}: {data}"),
    }
}

/// Fail commands whose session can no longer answer, and tell the connection
/// about detached or destroyed targets.
fn session_lifecycle(
    pending: &PendingMap,
    sessions: &Sessions,
    lifecycle: &LifecycleSink,
    method: &str,
    session: Option<&str>,
    params: &Value,
) {
    let notify = |event: TargetLifecycle| {
        if let Some(sender) = lifecycle.lock_unpoisoned().as_ref() {
            drop(sender.send(event));
        }
    };
    match method {
        "Target.detachedFromTarget" => {
            if let Some(detached) = params["sessionId"].as_str() {
                forget_session(pending, sessions, detached);
            }
            if let Some(target_id) = params["targetId"].as_str() {
                notify(TargetLifecycle::Detached {
                    target_id: target_id.to_owned(),
                });
            }
        }
        "Target.targetDestroyed" => {
            if let Some(target_id) = params["targetId"].as_str() {
                notify(TargetLifecycle::Destroyed {
                    target_id: target_id.to_owned(),
                });
            }
        }
        // Chrome detaches the inspector of a crashed tab once it disposes of
        // the dead renderer (often when another tab navigates), but the
        // session lives on and navigation still recovers it: keep it crashed.
        "Inspector.detached" => {
            if let Some(session) = session {
                if !sessions.lock_unpoisoned().is_crashed(session) {
                    forget_session(pending, sessions, session);
                }
            }
        }
        // The target and session survive a crash, but the renderer that
        // answers page commands is gone: fail them now, not at the deadline.
        // Navigation still works and loads a new renderer.
        "Inspector.targetCrashed" => {
            if let Some(session) = session {
                crash_session(pending, sessions, session);
            }
        }
        "Inspector.targetReloadedAfterCrash" => {
            if let Some(session) = session {
                sessions.lock_unpoisoned().recovered(session);
            }
        }
        // Commands the renderer answers wait while a dialog is open; actions
        // watch for one rather than wait out their deadline.
        "Page.javascriptDialogOpening" => {
            if let Some(session) = session {
                sessions
                    .lock_unpoisoned()
                    .dialog_opened(session, crate::JavaScriptDialog::from_event(params));
            }
        }
        "Page.javascriptDialogClosed" => {
            if let Some(session) = session {
                sessions.lock_unpoisoned().dialog_closed(session);
            }
        }
        // A new main-frame document, perhaps in a new renderer that reuses
        // the old one's node ids. Read before any reply that follows it.
        "Page.frameNavigated" => {
            if let (Some(session), Some(frame)) = (session, params["frame"]["id"].as_str()) {
                let mut sessions = sessions.lock_unpoisoned();
                sessions.navigation_ended(session, frame);
                sessions.request_ended(session, frame);
                if params["frame"]["parentId"].is_null() {
                    sessions.new_document(session);
                }
            }
        }
        // The page asked for another document, by a form or a link, say. Chrome
        // starts on it a few ms later, and answers from the old one until then.
        // It says nothing for a `javascript:` URL, a fragment or a download link.
        "Page.frameRequestedNavigation" if params["disposition"] == "currentTab" => {
            if let (Some(session), Some(frame)) = (session, params["frameId"].as_str()) {
                sessions
                    .lock_unpoisoned()
                    .navigation_requested(session, frame);
            }
        }
        // Sent after the start too. Without one, the user stayed on the page.
        "Page.frameClearedScheduledNavigation" => {
            if let (Some(session), Some(frame)) = (session, params["frameId"].as_str()) {
                sessions.lock_unpoisoned().request_ended(session, frame);
            }
        }
        // A navigation waits on its server until it commits, and Chrome holds
        // the frame's renderer-side commands meanwhile.
        "Page.frameStartedNavigating" => {
            if let (Some(session), Some(frame)) = (session, params["frameId"].as_str()) {
                let url = params["url"].as_str().unwrap_or_default();
                sessions
                    .lock_unpoisoned()
                    .navigation_started(session, frame, url);
            }
        }
        "Page.navigatedWithinDocument" | "Page.frameStoppedLoading" | "Page.frameDetached" => {
            if let (Some(session), Some(frame)) = (session, params["frameId"].as_str()) {
                let mut sessions = sessions.lock_unpoisoned();
                sessions.navigation_ended(session, frame);
                // One that stopped may have made way for the one asked for.
                if method == "Page.frameDetached" {
                    sessions.request_ended(session, frame);
                }
            }
        }
        _ => {}
    }
}

/// A detached session answers nothing more: fail its commands, then drop
/// what the reader knew about its renderer.
fn forget_session(pending: &PendingMap, sessions: &Sessions, session: &str) {
    fail_session_pending(pending, session);
    sessions.lock_unpoisoned().forget(session);
}

/// Chrome can serialize binary postData as ill-formed UTF-16 escapes. Repair
/// only after strict parsing fails; ordinary CDP traffic pays no extra scan.
pub(super) fn parse_lenient<T: DeserializeOwned>(text: &str) -> serde_json::Result<T> {
    match serde_json::from_str(text) {
        Ok(message) => Ok(message),
        Err(error) => match sanitize_unicode_escapes(text) {
            Some(repaired) => serde_json::from_str(&repaired),
            None => Err(error),
        },
    }
}

/// Replace invalid Unicode escapes inside JSON strings, without changing JSON
/// structure. No allocation unless an escape needs repair. The result is still
/// parsed strictly: never guess routing metadata from an unparseable message.
fn sanitize_unicode_escapes(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut repaired: Option<String> = None;
    let mut copied = 0;
    let mut i = 0;
    let mut in_string = false;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            in_string = !in_string;
            i += 1;
            continue;
        }
        if !in_string || bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        if bytes.get(i + 1) != Some(&b'u') {
            // Skip escaped quotes and backslashes together. In particular,
            // a literal \\u is not a Unicode escape.
            i += 2;
            continue;
        }

        let start = i;
        let (unit, digits) = unicode_unit(&bytes[i + 2..]);
        i += 2 + digits;
        if digits == 4 {
            if (0xd800..=0xdbff).contains(&unit) {
                if bytes.get(i..i + 2) == Some(b"\\u") {
                    let (low, digits) = unicode_unit(&bytes[i + 2..]);
                    if digits == 4 && (0xdc00..=0xdfff).contains(&low) {
                        i += 6;
                        continue;
                    }
                }
            } else if !(0xdc00..=0xdfff).contains(&unit) {
                continue;
            }
        }

        let output = repaired.get_or_insert_with(|| String::with_capacity(text.len()));
        output.push_str(text.get(copied..start).unwrap_or_default());
        output.push('\u{fffd}');
        copied = i;
    }
    if let Some(output) = &mut repaired {
        output.push_str(text.get(copied..).unwrap_or_default());
    }
    repaired
}

/// Read at most four hex digits, leaving a truncating quote/backslash untouched.
fn unicode_unit(bytes: &[u8]) -> (u16, usize) {
    let mut unit = 0;
    let mut digits = 0;
    for &byte in bytes.iter().take(4) {
        let nibble = match byte {
            b'0'..=b'9' => byte - b'0',
            b'a'..=b'f' => byte - b'a' + 10,
            b'A'..=b'F' => byte - b'A' + 10,
            _ => break,
        };
        unit = (unit << 4) | u16::from(nibble);
        digits += 1;
    }
    (unit, digits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_large_unread_body_is_not_parsed() {
        let pause = |size: usize| {
            let body = "x".repeat(size);
            Message::Text(format!(r#"{{"method":"Fetch.requestPaused","params":{{"requestId":"r","request":{{"postData":"{body}"}}}}}}"#).into())
        };
        let interception = FetchInterceptor::default();
        assert_eq!(
            without_unread_body(pause(2 * LARGE_FRAME), &interception)
                .to_text()
                .unwrap(),
            r#"{"method":"Fetch.requestPaused","params":{"requestId":"r","request":{"postData":null}}}"#
        );
        let small = pause(1024);
        assert_eq!(without_unread_body(small.clone(), &interception), small);
    }

    #[test]
    fn valid_unicode_and_literal_escapes_need_no_repair() {
        for text in [
            r#"{"text":"λ 🦀 \u0000 \uFFFF \uD83E\uDD80"}"#,
            r#"{"text":"\\uD800 \\\\u00 \"quoted\""}"#,
        ] {
            assert!(sanitize_unicode_escapes(text).is_none());
            assert_eq!(
                parse_lenient::<Value>(text).unwrap(),
                serde_json::from_str::<Value>(text).unwrap()
            );
        }
    }

    #[test]
    fn malformed_unicode_preserves_string_and_object_boundaries() {
        for (escaped, expected) in [
            (r"\uD800", "\u{fffd}"),
            (r"\uDC00", "\u{fffd}"),
            (r"\uD800\u0041", "\u{fffd}A"),
            (r"\uD800\uD83E\uDD80", "\u{fffd}🦀"),
            (r"\uDC00\uD800", "\u{fffd}\u{fffd}"),
            (r"\u", "\u{fffd}"),
            (r"\u0", "\u{fffd}"),
            (r"\u00", "\u{fffd}"),
            (r"\u00F", "\u{fffd}"),
            (r"\u00\u0041", "\u{fffd}A"),
            (r"\u00λ", "\u{fffd}λ"),
            (r#"\"\\uD800\uDC00"#, "\"\\uD800\u{fffd}"),
        ] {
            let text = format!(r#"{{"body":"λ {escaped}","sessionId":"original"}}"#);
            assert_eq!(
                parse_lenient::<Value>(&text).unwrap(),
                json!({"body": format!("λ {expected}"), "sessionId": "original"}),
                "{text}"
            );
        }
    }

    #[test]
    fn unicode_repair_does_not_accept_broken_json_structure() {
        for text in [
            r#"{"body":"\uD800""sessionId":"other"}"#,
            r#"{"body":"\u00"#,
            r#"{"body":"\q"}"#,
            r#"{"body":\u00}"#,
        ] {
            assert!(parse_lenient::<Value>(text).is_err(), "{text}");
        }
    }
}
