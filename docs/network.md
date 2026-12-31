# Network, cookies and downloads

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Network and cookies](#network-and-cookies)
- [Requests through Chrome](#requests-through-chrome)
- [Downloads](#downloads)
- [Frame response capture](#frame-response-capture)
- [Low-level request ownership](#low-level-request-ownership)

## Network and cookies

```rust
let cookies = page.cookies().await?;        // for the current URL
let every_site = page.all_cookies().await?; // whole browser context

// Like Playwright's storageState: cookies for every site in this page's browser
// context, so protect it like a password. This includes a browser you attached to.
// Storage covers the current origin only. Restoring replaces all cookies, except
// in `Mode::Plain`, where saved cookies are merged in and nothing is deleted.
let state = page.capture_state().await?;
state.save("state.json")?;                      // 0600, atomic
let state = eoka::BrowserState::load("state.json")?;
page.restore_state(&state).await?;

// One setter for one cookie or many; an empty domain means this page's host.
page.set_cookies([eoka::SessionCookie::new("name", "value", "example.com")]).await?;
page.delete_cookie("name", None).await?;
page.clear_all_cookies().await?;
page.set_cookies(every_site).await?;

// Extra headers for every request of the page itself. Iframes of other sites and
// workers do not send them.
page.set_extra_headers(headers).await?;
page.set_extra_headers(std::collections::HashMap::new()).await?;   // clear

// Page-scoped, bounded capture; oldest requests are evicted first.
let capture = page.capture_requests(eoka::RequestCaptureOptions::default()).await?;
page.goto("https://example.com").await?;
for request in capture.requests() {
    println!("{} {}", request.method, request.url);
}
let first = capture.requests().into_iter().next().unwrap();
let body = capture.response_body(&first.request_id).await?;
let retained = capture.stop().await;
```

Any capture on a page reads the body of any of its requests by CDP request
id, including requests another capture saw. After the page's last capture
stops, a new one still reads them until the page has loaded about 16 MiB more.
Then Chrome stops keeping bodies, and stops reporting the page's requests and
socket messages unless extra headers, a `Network` command of your own or a
subscription to all events (`Transport::subscribe`) need them. In a distant
Chrome, a page whose socket messages are many ends this sooner, and if they fill
the connection, a subscription alone no longer keeps them coming. To be sure of
the bodies or the events, keep a capture running or send `Network.enable`
yourself: then eoka leaves the domain alone.

`BrowserSession` is for replaying cookies over plain HTTP, outside the
browser; restore a browser from a `BrowserState`. It scopes cookies to a URL
by RFC 6265 rules, with exact values. An ambiguous URL fails with
`invalid_url`; `save` writes the file `0600` atomically.

```rust
let session = eoka::BrowserSession::load("session.json")?;
let header = session.cookie_header_for("https://example.com/account")?;
let cookies = session.cookies_for_url("https://example.com/account")?;
```

## Requests through Chrome

`browser.fetch` sends a request through Chrome's own network stack without
opening a page of the site: the TLS, HTTP/2 and header fingerprints are this
Chrome's, the browser's cookies go with it, and `Set-Cookie` on the response
lands in the same jar. Cookies a page earns (say, a bot challenge it cleared)
serve later calls for free.

```rust
let mut request = eoka::FetchRequest::get("https://api.example.com/v1/items?page=2");
request.referrer = Some("https://www.example.com/items".into());
let response = browser.fetch(&request).await?;
println!("{} {}", response.status, response.body);
```

The request leaves from a hidden tab at the referrer's origin (or the URL's own,
without one). eoka serves that tab an empty document itself, so the site sees
no page load and nothing renders: the first request to an origin opens a tab
(~0.1 s), later ones cost only the round trip (1.6 ms against a local server,
where loading a 5,000-item page takes 82 ms). The 16 origins used last keep
their tabs; others close once idle, and a return to one opens a tab again, with
the same cookies. Requests that go round more origins, up to 160, keep a tab
(~11 MB) for each from the second round on, until it is unused for 3 minutes.
`Origin`, `Referer` and
`Sec-Fetch-Site` are what that page's own requests would carry, and CORS
applies when the two origins differ. A cross-origin request carries cookies
(`FetchCredentials::Include`, the default), so the response must name the
origin and allow credentials; public APIs that answer
`Access-Control-Allow-Origin: *` need `request.credentials =
FetchCredentials::SameOrigin`. Chrome reports a refusal only as
"Failed to fetch". Service workers are bypassed. The hidden
tabs are not in `tabs()` and close with the browser. `context.fetch` does the
same with a context's cookies, proxy and identity. Chrome treats the hidden
document as public, so its cross-origin requests to local-network hosts are
refused; same-origin ones work.

To fetch from inside a page, with its cookies:

```rust
let mut request = eoka::FetchRequest::get("/api/me");
request.max_bytes = 8192;
let response = page.fetch(&request).await?;
assert!(response.bytes_read <= 8192);
```

`max_bytes` (default 1 MiB) accepts zero (headers only) through
`MAX_TEXT_FETCH_BYTES` (16 MiB). Known binary MIME bodies are omitted. Reading
cancels at the limit and reports conservative truncation; incomplete trailing
UTF-8 is omitted. This bounds retained text, not Chrome's native buffers. For
several URLs, join several `fetch` futures. Dropping the future, as a
`tokio::time::timeout` around it does, aborts a GET or HEAD; other methods run on
for up to 25 s. `page.fetch` runs in an eoka
isolated world, so page scripts that wrap `fetch` neither see nor change it.

## Downloads

For native files, `browser.watch_downloads(&staging_directory)` exclusively configures
`allowAndName` and subscribes before the caller triggers input. `DownloadWatch`
exposes beginning/progress events, cancellation, popup ancestry, and explicit
`stop()` cleanup. Only owned browsers are supported; on a connected browser use
`context.watch_downloads(&dir)`, which configures and reports only that
context's downloads (Chrome tells every client about every download). Target discovery is enabled
for the watch and stays enabled afterwards; `stop()` restores only the download
behavior. This assumes no competing owner of the browser's download settings. Event loss/disconnection fails:
`next_event()` returns a `transport` error within about a second of the browser
closing, and `next_event_timeout(duration)` returns `Ok(None)` when no event
arrives in time. Both are cancel-safe. Failed restoration prevents further watchers on that browser. Drop schedules
bounded restoration but cannot confirm it to the caller.

Navigate to an attachment with
`page.goto(url).expect(Expectation::DownloadStarted)`, which proves the download
began (its GUID is `receipt.download_guid`); that alone never proves a file
downloaded. Wait for native
completion and verify the regular file under its GUID. Untrusted suggested names
must not determine filesystem paths. A click with that expectation also takes a
download from a frame or tab that the page opened since; for a new tab in
`Mode::Plain`, Chrome reports it only while a `DownloadWatch` runs. Destination handling, jobs and no-overwrite
publication live in the sister `eoka-tools` repository. Core regression:
`cargo test --lib download::`.

## Frame response capture

`page.capture_frame_responses(frame_id, options)` captures responses for exactly
one frame, surviving its removal. Use `snapshot()` for retained records and
`stop().await` for cleanup and loss/error counters; Drop does not wait.
Bodies and headers are opt-in. Defaults: 128 records, 64 KiB/body, 1 MiB total.
Up to 16 responses are captured at a time and recorded as each finishes, so an
endless body (held back for up to 5s) does not delay the others.
Limits bound retention, not transient CDP payloads; Debug omits body/header values.
Fetch headers do not prove which cookies were sent on the wire.

## Low-level request ownership

`eoka::cdp::Transport` provides an opt-in request-stage Fetch route per session:

- `install_request_route(session, bounded_sender, dropped_counter)` claims
  ownership; a duplicate owner is rejected. Delivered `RequestPause` values
  belong to the consumer and must be resolved once, including on shutdown.
- `set_request_interception(session, Some(patterns))` configures interception.
  `None` restores the base policy (proxy authentication only). Proxy
  authentication requires wildcard request interception; consumers then filter
  URLs themselves.
- `remove_request_route(session)` removes **future** ownership only. Unowned,
  full-queue and closed-queue events are auto-continued; queue failures increment
  the supplied counter. Already-delivered pauses still need resolution.

`RequestPause::continue_request()` continues the request unchanged. For
cancellable work, use `continue_request_with_dispatch()` or
`Transport::send_to_session_with_dispatch()` with a fresh
`eoka::cdp::CommandDispatch` token. `may_have_been_sent()` is
irreversible uncertainty, **not** acknowledgment: never replay a possibly sent
resolution after an error/timeout. A false observation permits handoff only
after the originating future has terminated or been dropped. Tokens cannot be
reused. Cancellation removes the local pending waiter, not the remote command.
Raw pause payloads can contain sensitive request metadata; avoid logging them.
