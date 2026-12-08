# Pages, JavaScript and capture

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [Navigation](#navigation)
- [Page info and debugging](#page-info-and-debugging)
- [JavaScript and frames](#javascript-and-frames)
- [Page settings and dialogs](#page-settings-and-dialogs)
- [Viewport and device scale](#viewport-and-device-scale)
- [Typed screenshots](#typed-screenshots)
- [Native recording](#native-recording)

## Navigation

```rust
page.goto("https://example.com").await?;
page.goto("https://example.com")
    .referrer("https://google.com")
    .headers([("X-Request-Id", "42")])     // this navigation only
    .await?;
page.reload().await?;
page.back().await?;
page.forward().await?;
```

`back` and `forward` fail with `history_unavailable` when there is no entry to
go to; nothing is dispatched.

`goto(..).headers(..)` clears extra headers to an empty map after navigation, error,
or cancellation; it does not restore earlier persistent headers. Navigation and
header changes through handles for the same target are serialized. After
cancellation, cleanup runs for up to five seconds and subsequent page commands
wait for it. A cleanup failure remains an error until
`set_extra_headers(HashMap::new())` successfully retries restoration, including on the original attachment session.
Raw transport commands bypass this coordination.

## Page info and debugging

```rust
page.url().await?;
page.title().await?;
page.content().await?;              // full HTML
page.text().await?;                 // visible text
page.screenshot().await?;           // PNG bytes of the viewport
page.screenshot().jpeg(80).await?;  // JPEG at quality 80; see Typed screenshots
let state = page.debug_snapshot("step1").await?; // element counts + a timestamped PNG
println!("{} inputs, saved {}", state.input_count, state.screenshot.display());
```

## JavaScript and frames

```rust
use eoka::Frame;

let count: i32 = page.eval("document.querySelectorAll('li').length").await?;
page.eval("window.scrollTo(0, 1000)").discard().await?;
let title: String = page.eval("document.title").no_await().await?;
let sum: i64 = page.eval_fn("(a, b) => a + b", &[1.into(), 2.into()]).await?;
let title: String = page
    .eval("document.title")
    .frame(Frame::Selector("iframe#widget".into()))
    .await?;

for frame in page.frames().await? {
    let title: String = page
        .eval("document.title")
        .frame(Frame::Id(frame.id.clone()))
        .await?;
    let ancestors = page.frame_ancestor_ids(&frame.id).await?;
}
```

`eval` runs an expression and `eval_fn` calls a function with JSON arguments;
both return an `Eval` builder that runs when awaited. The `Eval` docs say how
its options combine.
`frames()` includes nested out-of-process iframes belonging to this page.
Framed evaluation uses CDP isolated worlds without enabling `Runtime`; it
can access cross-origin frame DOM, but not page-owned JavaScript globals.
`Frame::Selector` requires a CSS selector matching exactly one frame element in
the top document; use `Frame::Id` for nested frames. Bare URLs and numeric indices are
not selectors. Ancestors are ordered from
the immediate parent to the root, excluding the queried frame. These are
snapshot APIs, not stable navigation identities; reacquire IDs after navigation.
Frame ids are `FrameId`s; Chrome gives a page's main frame its target's id,
but a `TargetId` is not accepted where a `FrameId` goes: convert with
`FrameId::from(target_id.as_str())`.
Explicit JavaScript `null` decodes as JSON null (or `None`); `undefined` still errors.

`page.frame_sessions()` returns the same frames, each with `parent_id` and the
CDP session that owns its document (`session()`; `is_out_of_process()` for
cross-site iframes). Send frame-scoped commands such as
`Accessibility.getFullAXTree {frameId}` on that session, and act on a node it
reports with `LocatorSpec::new(LocatorQuery::BackendNode { id }).in_frame(frame.info.id)`. An out-of-process frame's session stays
attached while any `FrameSession` of that process is alive.

`page.frame_element_content_quad(frame_id, selector, index)` returns eight
coordinates in content-corner order, preserving reflections through open and
closed shadow-slot ancestry. Coordinates are relative to the owning CDP
session's viewport, **not necessarily the root page or local iframe**. Selectors
are limited to 4096 bytes and 64 matches; the index must be below 64. Missing,
detached, fragmented and degenerate boxes fail. This is geometry, not a
visibility/hit-test guarantee. Temporary remote objects are released on success;
errors/cancellation schedule bounded best-effort cleanup.

`page.frame_point_to_viewport(frame_id, x, y)` maps frame-local CSS points to the
root viewport through nested/OOPIF borders, padding, scrolling and positive scaling.
Hidden, reflected, rotated or out-of-viewport geometry is rejected, including
closed shadow slots. Wait for rendering after layout changes; this is not a hit test.

For input, `page.frame_point_for_input(frame_id, x, y)` also requires each parent
document to hit the owning iframe at the mapped point. Overlays (including other
iframes) and inaccessible shadow-root hit paths are rejected. Validate the leaf
element separately and use the returned point unchanged; these are snapshot-time
checks, not protection against subsequent page mutation.

`Page::eval_fn` calls a function once with bounded JSON arguments in a fresh lexical scope; non-JSON results fail before CDP can silently coerce them (see the `Eval` docs for limits and options). Plain `eval` stays the raw JavaScript primitive. Actual exception descriptions and navigation error text are retained.

## Page settings and dialogs

```rust
page.set_bypass_csp(true).await?;           // disable CSP
page.set_javascript_enabled(false).await?;  // disable JS entirely (before navigation)
page.set_user_agent("custom UA").await?;
page.ignore_cert_errors(true).await?;
page.handle_dialog(DialogResponse::Accept).await?;                // alert/confirm OK
page.handle_dialog(DialogResponse::Prompt("Ada".into())).await?;  // prompt() text, OK
page.handle_dialog(DialogResponse::Dismiss).await?;               // Cancel
```

`page.ignore_cert_errors` takes effect only for navigations issued after the
call — too late for `new_page(url)`'s own initial navigate. For a bad cert on
the very first load (e.g. an `.onion` service redirecting `http://` →
untrusted `https://`), set `BrowserConfig::ignore_cert_errors` instead,
or use `new_blank_page()` + `ignore_cert_errors(true)` + `goto()`.

## Viewport and device scale

```rust
page.set_viewport(640, 360, 2.0).await?;
let png = page.screenshot().await?;
page.reset_viewport().await?;
```

Dimensions are CSS pixels; 640×360 at device scale factor 2 produces a
1280×720 PNG. Width and height must be positive and fit a signed 32-bit CDP
dimension. Scale must be positive and finite.

Stealth sessions apply `BrowserConfig::viewport` (`width`, `height`,
`device_scale_factor`) at setup. Plain sessions preserves existing metrics until
explicitly changed. Overrides persist across navigation. Reset clears emulation
and restores native window content dimensions/device scale; it does not resize
the window or restore the configured launch override.

Fractional host display scaling can quantize effective CSS dimensions and DPR.
Use measured DOM layout as the authority; Eoka does not mask those native values.
Fractional capture boundaries follow Chrome's native rasterization, including
edge rounding/artifacts. For pixel-aligned exports, align dimensions and DPR with
the host pixel grid and verify the captured frame.
Native capture/reset can refresh Chrome's hidden-tab `outerWidth`/`outerHeight`
readings without changing actual browser window bounds; Eoka does not mask these
native values.
Viewport changes and captures are coordinated across Eoka handles connected
through the same browser endpoint in this process. Independent CDP clients and
other processes are outside that coordination; explicitly set the desired
viewport before capturing a tab they have emulated.

## Typed screenshots

```rust
use eoka::{ScreenshotClip, ScreenshotExtent, ScreenshotFormat};

let webp = page
    .screenshot()
    .format(ScreenshotFormat::Webp)
    .quality(90)
    .extent(ScreenshotExtent::Clip(ScreenshotClip { x: 20.0, y: 100.0, width: 320.0, height: 180.0 }))
    .await?;
let full_png = page.screenshot().full_page().await?;
let full_jpeg = page.screenshot().jpeg(80).full_page().await?;
```

`page.screenshot()` returns a builder: awaited as is, it captures the viewport
as PNG. `.format(..)`, `.quality(..)` (or `.jpeg(quality)`) set the encoding;
`.extent(..)` (or `.full_page()`) sets what it covers, one `ScreenshotExtent`
(viewport, full page or a crop), so a crop and a full page cannot both be asked
for. JPEG/WebP quality must be 0–100; PNG rejects quality. Crop coordinates are
document-relative CSS pixels, including portions outside the visible viewport,
with finite nonnegative positions and finite positive dimensions. Invalid
settings return an `ErrorCode::InvalidArgument` error before contacting Chrome.

Viewport DPR is the only render scale: a 320×180 crop at DPR 2 yields 640×360
pixels. Full-page capture uses Chrome's CSS content bounds without resizing the
viewport; capture preserves viewport metrics and scroll position. Large captures
remain subject to Chrome's renderer/image-size and available-memory limits and
the 64 MiB CDP message/frame budget, including base64 and JSON overhead. They
can fail with a CDP or transport error. For deterministic exports, use a fixed
viewport or crop rather than a full page whose layout dimensions may change.

## Native recording

```rust
use eoka::NativeRecordingOptions;
use std::io::Write;

let mut options = NativeRecordingOptions::default();
options.max_width = Some(1280);
options.max_height = Some(720);
options.fps = Some(30.0);
let recording = page.start_recording(options).await?;
// Drive the page while recording, then explicitly finalize.
recording.stop().await?;
let mut file = std::fs::OpenOptions::new()
    .write(true).create_new(true).open("capture.mp4")?;
loop {
    let chunk = recording.read_chunk().await?;
    file.write_all(&chunk.data)?;
    if chunk.eof { break; }
}
recording.close().await?;
file.flush()?;
```

The experimental native Chrome recorder requires a ready, active page and allows
one recorder per target, shared across Eoka handles. Unsupported commands or native
encoders fail explicitly; there is no alternate recorder or FFmpeg runtime
requirement. Output is MP4 with a Chrome-selected codec, not guaranteed H.264.
Audio is not promised. Maximum dimensions must be positive; FPS must be an integer
from 1 through 120 and is a ceiling, not deterministic fixed-FPS playback.

Chrome for Testing 155.0.8059.39 can emit zero MP4 sample durations and duplicate
decoding timestamps. This also occurs through direct CDP without Eoka. The core
preserves Chrome's original stream; it does not rewrite timestamps or transcode.
A decodable file is not proof of strictly increasing timestamps. Native recording
remains experimental: consumers must inspect packet timestamps and decoder
diagnostics. The paired Node sidecar separately applies bounded MP4 timing
corrections without transcoding before publication and qualifies the resulting
timestamps and diagnostics. This is not an upstream Chrome fix or a guarantee
about the core's raw stream.

`stop()` enters the output stream; `read_chunk()` returns at most 64 KiB decoded
bytes with explicit EOF, and `close()` releases the stream. `cancel()` discards an
unfinished recording with bounded cleanup; Drop attempts best-effort cleanup when
an async runtime is available. `wait_for_failure()` observes target/session/transport
loss without waiting behind recording commands, and always ends: with the loss
error (page close and browser exit included), or with `invalid_state` once the
recording was closed or cancelled without a failure.

Native recording needs the `recording` cargo feature (on by default).
Recording failures are `Error`s whose codes distinguish `unsupported`,
`precondition_failed`, `busy` (a recorder is already active), `invalid_argument`
(options), `invalid_state` and `cleanup_uncertain`, which must not be treated as
permission to restart. Cleanup acknowledgement
is bounded; if it expires, owned cleanup remains scheduled and the target reservation
is retained rather than reporting that resources were released. The core does not
own output-file publication: callers must handle streaming/write failures and cleanup;
the Node sidecar additionally stages and atomically publishes without overwriting,
and its `Recording.stop()` returns only a completed artifact.

Read chunks sequentially: overlapping `read_chunk()` calls fail with
`invalid_state` without consuming another chunk or cancelling the
accepted read. Cancelling a read before its chunk is delivered fails the recording
and schedules cleanup, rather than allowing a silently truncated output stream.

Connection teardown and borrowed-browser close clean up only recordings owned by
that connection, not another connection's recorder on the same target. Explicit
target close cancels the target's recording. Teardown cleanup survives cancellation
of its waiting caller.
