# Actions and input

Part of the [eoka](../README.md) guide. Snippets assume `use eoka::*;` and an async context returning `eoka::Result`.

- [How actions work](#how-actions-work)
- [Finding elements](#finding-elements)
- [Clicking](#clicking)
- [Typing](#typing)
- [Waiting](#waiting)
- [Elements](#elements)
- [Keyboard, hover, select and upload](#keyboard-hover-select-and-upload)
- [Horizontal dragging and cleanup](#horizontal-dragging-and-cleanup)
- [Retry](#retry)

## How actions work

Every action method returns one builder, `ActionCall`, and awaiting it
returns an `ActionReceipt`:

```rust
page.locator("#email").fill("user@example.com").await?;
page.locator("role:button:Log in")
    .click()
    .human()                                            // a person's pace in Mode::Plain too
    .expect(Expectation::text_contains("#welcome", "Welcome back"))
    .timeout(Duration::from_secs(10))                   // one deadline for the whole action
    .await?;
```

Element actions live on `Locator` (and on a pinned `Element`); `Page` keeps
only `page.goto(..)` and `page.act(..)` for the rest: `back`, `forward`,
`reload`, a key press, or typing into the focused control are
`page.act(Action::back())` and so on.

Actions use strict locators, visibility/enabled checks, stable hit-tested
pointer positions and one deadline. The receipt (and `Error::receipt()` on
failure) distinguishes not dispatched, unknown outcome and verified completion.
No action is replayed after dispatch. Durable operation IDs and download
recovery are provided by eoka-tools.

Fill, select, upload, focus, hover, scroll and navigation verify their own
result. A click, typing, key press, submit or drag cannot know what the page
should do, so without `.expect(..)` a successful await proves dispatch only
and the outcome is `OutcomeUnknown`; always inspect the receipt. `.strict()`
refuses those actions without an expectation instead. `Page::act(action)`
runs a serialized `Action` (from an agent's JSON, say) through the same
builder, so `.expect(..)`, `.strict()`, `.human()` and `.options(..)` apply
to it too.

If the input makes the page leave, as a code box that submits its form after the
last digit does, there is no value left to verify. Such a fill fails with
`target_stale`, unless it has an expectation: then that alone decides. A `select`
in a drop-down that submits its form, or that the page draws anew, succeeds if the
drop-down held the choice once the page had handled it, and is `target_stale` too
if that could not be read. If the drop-down drawn in its place still holds
something else after a second, the page may have turned the choice down: the
outcome is then `OutcomeUnknown`, without evidence.

An "Actions..." menu acts on a choice and goes back to its first option. A `select`
there gives the page the choice once and succeeds with the outcome
`OutcomeUnknown` and no evidence, as a click does: name an expectation to prove
what it did. That goes for a drop-down which then holds nothing, or its first
option: at once if that is empty, disabled, hidden, or titled like a prompt
(`Actions`, `Select ...`, `-- Go to --`, `More…`), and after a second if it was
chosen before too, such as `Aktionen`. A page that turns a choice down may do the
same, so `OutcomeUnknown` is no proof that it was taken. It looks like a refusal if
the drop-down goes back to any other option or to a number among numbers, such as a
quantity of 1, or if the page marks it with `aria-invalid` or a custom validity
message. Without an expectation, `select` then waits for the choice to show and
fails with `action_timeout`. The page got it once then too, so do not simply
repeat it.

The same goes for a click at a person's pace whose target the page replaces with
another like it while the button is down, as a list that is rebuilt twice a second
may: the page got a press and a release, but no click event. eoka does not click
again by itself.

A receipt is typed: `action` is an `ActionKind`, `verification` the `Evidence`
that proved completion (`Some` exactly when the outcome is `VerifiedComplete`),
`effect` a plain click's `ClickEffect` (or `ValueChange` for a filled value
the page [reformatted](#fields-that-format-their-text)), `started_at`/`finished_at` are
`SystemTime`s and `elapsed` a `Duration`. Serialized, each enum is its
`snake_case` name and the times are `started_at_ms`, `finished_at_ms` and
`elapsed_ms`.

```rust
let receipt = page.locator("#save").click().expect(Expectation::visible("#saved")).await?;
assert_eq!(receipt.action, ActionKind::Click);
assert_eq!(receipt.verification, Some(Evidence::Visible));
println!("took {:?}", receipt.elapsed);
```

Errors branch on `Error::code()`, which is derived from `Error::detail()`, so
the two never disagree: `Detail::Code(code)` carries no more context, and every
other variant owns its codes (`Detail::JavaScript` is `javascript_error`, a page
exception with its line and column, apart from `cdp_error` protocol failures).
eoka raises its errors itself; a crate built on it wraps `eoka::Error` in its own
error type rather than constructing one. A `DispatchObserver` refuses a command by
returning any boxed error, which the action reports as a `transport` error whose
`source()` is that error.

A click that opens a new tab or popup window is verified there: with
`.destination(Destination::NewTab)` the expectation must hold in the new
page, and the receipt names it. (The default, `CurrentOrNew`, accepts the
current page or one new child page; only a unique match counts.) A new tab
still on the empty `about:blank` that a script opened first does not count yet.
`network_idle` cannot be told for a new tab, whose first requests went unseen:
with `NewTab` it is refused before the click, and otherwise only the current page
counts.

```rust
let receipt = page.locator("text:Open report").click()
    .destination(Destination::NewTab)
    .expect(Expectation::visible("#report"))
    .await?;
if let Some(id) = &receipt.destination_target_id {
    let popup = browser.attach_page(id).await?;
    println!("{}", popup.title().await?);
}
```

`Locator::state` reads connected/visible/enabled state without converting
backend references to CSS.

The action types (`Action`, `ActionOptions`, `ActionReceipt`, `ActionOutcome`,
`DispatchState`, `Destination`, `Expectation`, `InputMode`, `LocatorQuery`,
`LocatorSpec`) are `#[non_exhaustive]`, so new fields and variants arrive in
minor releases: build actions with `Action::click`/`fill`/`select`/...,
expectations with `Expectation::visible`/`text_contains`/..., options with
`ActionOptions::expecting`/`default` and the `with_*` methods, specs with
`LocatorSpec::new`/`css`/`text`/`role`/`label` plus `in_frame` and `nth`, and
give a `match` on these enums a wildcard arm.

A serialized `Action` is a `kind`-tagged object: `click`, `hover`, `fill`,
`type`, `select`, `upload`, `press_key`, `submit`, `focus`,
`scroll_into_view`, `drag`, `navigate` and `history`. Pointer actions take
`pace` (`native` or `human`) and a click `count` (`single` or `double`);
`fill` and `type` take `input_mode` (`sequential`, `bulk` or `human`). Left
out, pace and input mode are a person's in `Mode::Stealth` and machine speed in
`Mode::Plain` (see below for long text);
`select` takes `by` (`value`, `label` or `value_or_label`); `type` without a
`target` types into the focused control; `navigate` takes optional `referrer`
and `headers`; `history` takes a `delta` (-1 back, 1 forward, 0 reload).
`submit` focuses its target and presses Enter, so name a field of the form: the
`<form>` itself takes no focus and fails with `unsupported_input`.
The kinds and fields of eoka 0.26 and earlier (`back`, `reload`,
`select_option`, `insert_text`, `navigate_with_headers`, `human`, `double`,
...) still deserialize.

A `LocatorSpec` also has a one-line form, the same one eoka-tools' CLI, MCP
server, SDKs and YAML runner take: `css:#save`, `text:Save`,
`role:button` or `role:button:Save`, `label:Email`, `placeholder:Search` and
`id:login`. `"css:#save".parse::<LocatorSpec>()` reads it, `Display` writes
it, and JSON or YAML accepts it wherever a locator object goes, so an
expectation can say `{"kind":"text","target":"css:#status","value":"Saved"}`.
A string without one of these prefixes is refused rather than guessed.

One rule covers every surface: a prefixed string means its locator
everywhere, and a bare string keeps the meaning of the parameter it is passed
to. Selector parameters (`page.locator(..)`, `Expectation::visible(..)`, the Node
and Go SDKs' `click`/`fill`) read a bare string as CSS; agent targets
(eoka-tools' CLI and MCP tools and `step`) read it as text. A prefixed string
passed to a selector parameter is read as that locator when it is converted
(`From<&str>`), before anything runs: `page.locator("text:Log in").click()` clicks by
text. `label` and `text` also name elements, so `label:hover`,
`label:not(.x)` or `text::before` (the rest a lowercase CSS pseudo-class or a
pseudo-element, not followed by a space) keeps its CSS meaning; write `css:`
to be explicit. `LocatorSpec::css` is always CSS and never guesses.
A role that no element can have (`role:buton`) fails with `invalid_argument`
instead of matching nothing.

## Finding elements

```rust
page.locator("#button").element().await?;                 // CSS selector, first match
page.locator("#email, [name='email']").element().await?;  // selector list: first match in the document
page.locator(".item").all().await?;                       // all matches, as pinned Element handles
page.locator("text:Sign In").element().await?;            // by visible text, interactive first
page.locator("text:Apple").nth(1);                        // 2nd match (interactive ones first, see below)
page.locator("#popup").exists().await?;                   // Ok(false) on a miss; errors propagate

// What a person or screen reader sees: implicit ARIA roles and accessible names.
page.locator("role:button:save")                  // <button>Save draft</button>
    .click()
    .expect(Expectation::visible("#saved"))
    .await?;
page.locator(LocatorSpec::role("link")).count().await?;        // every exposed link
page.locator("label:email").fill("a@b.c").await?;              // <label>, aria-label(ledby)
```

To search inside one element, scope a locator to it. The scope is strict
like any locator; the match is among its descendants (through its shadow
roots) in its frame. Scoped to an `iframe` or `frame`, it searches the
document that frame shows: `page.locator("#checkout").locator("role:button:Pay")`. A scope written out reads `css:.row [match 2] >>
role:button:Cancel`; in JSON it is the `within` field, itself a locator.

```rust
for row in page.locator(".product").all().await? {   // each row's own link and price
    let name = row.locator("a").element().await?.text().await?;
    let price = row.locator(".price").element().await?.text().await?;
    println!("{name}: {price}");
}
page.locator("tr.order").nth(2).locator("role:button:Cancel").click().await?;
```

Locators, finders and expectations see into shadow roots and frames: CSS,
text, role, label and placeholder queries search the document and every
shadow root, open or closed, in composed order (a host's shadow matches
follow the host). A CSS selector is matched within one root at a time, so a
combinator cannot cross a shadow boundary.

The search widens only when it finds nothing, so a page whose top document
matches pays for nothing more:

1. the top document and its open shadow roots;
2. the same with its closed shadow roots, which eoka hands to its isolated
   world through CDP;
3. each child frame in tree order, same-process and out-of-process alike,
   searched the same two ways. The first frame with a match answers alone.

So `page.locator("text:Claim coupon")` reaches a button inside an iframe, and
`Expectation::visible("text:Claimed!")` verifies a click there. A strict query is ambiguous only within the frame that answers: a
match in the top document hides any in a frame. Use `in_frame(frame_id)` to
search one frame only (no fallback to others), and `Page::frames` to
list them. An `Element` found in a frame stays pinned to that frame.

Several matches of a strict query fail with `ambiguous_target`. Actions and
expectations first look again, for up to 2s, while an animation that will end
runs on one of the matches or around it: a list item that fades out still matches
beside the one that replaces it. They keep looking for 0.5s after it ends. If one
has a CSS transition that is not running yet, they look for under 0.1s more.
`ActionOptions::fail_fast` and `Locator` reads such as `state` do not wait.

Role locators (`LocatorQuery::Role`) match the explicit `role` attribute or the
element's implicit HTML role (`a[href]` is a link, `input` a textbox, `select`
a combobox, `h1`..`h6` headings, ...) and skip elements hidden from assistive
technology (`aria-hidden`, `display:none`, `visibility:hidden`), so a hidden
duplicate does not make the match ambiguous. The options of a closed `<select>`
count, but not those of one that is itself not rendered, such as the one behind a
styled drop-down. The accessible name comes from
`aria-labelledby`, `aria-label`, `<label>`s, `alt`/`value`/caption
alternatives, the text of name-from-content roles (buttons, links, headings,
cells, options, ...), `title`, then a textbox's placeholder. `name` and `Label`
text match case-insensitively as substrings; set `matching: TextMatch::Exact`
for a whole, case-sensitive match (`"exact": true` in JSON).

When no control has the name that way, in no frame and no shadow root, a role
locator goes by the full name in Chrome's accessibility tree: with the `alt` of
an image inside, the `aria-label` of an icon, the value of an inner field and
text that style sheets add, and without `aria-hidden` parts. So
`role:button:Search` finds `<button><img alt="Search"></button>`, but never
instead of a button that shows "Search". This search also passes over `role`
values that Chrome ignores, such as `role="xyz"`, or `role="none"` on a button.
An action waits half a second for a control of the first kind before it takes
such a match.

A control that is inert, by itself or because a modal dialog is open in front
of it, matches only when no other control does. Pages inside iframes do not know
of a dialog in the page around them.

A text locator matches the innermost rendered element whose text matches,
never an ancestor that only contains it and never an element that is not
rendered (`display:none`, `visibility:hidden`), so a hidden duplicate does not
make it ambiguous. When the nearest control around that element (a link, a
button, an `[onclick]` element other than `<body>`) shows exactly the same
text, the match is the control: `text:Save` on `<a><span>Save</span></a>` is
the link. `page.locator(LocatorSpec::text(text)).nth(i)` only sees the
controls when any match is one, so static matches are then unreachable;
`Locator::count` and `all` see the same list.

An element that shows no text at all is matched by the text hidden in it only if
it is a control, a `<label>` or has a pointer cursor, as an icon to press has, or
if the text is the `<title>` of an SVG icon. The box of a spinner over hidden
content does not match the text of that content.

Custom elements, `<article>` and `<section>` are not among the usual text
elements (below), so the innermost match can be a `<div>` around a list of them.
The match is then the item that shows the text, one with a sibling of the same
tag name: `text:Germany` on
`<div><x-item>Canada</x-item><x-item>Germany</x-item></div>` is the second item,
and a text that several items show is ambiguous. Parts with different names, such
as an `<x-icon>` beside its `<x-label>`, or under one link stretched over them all,
are one thing, and the `<div>` around
them stays the match. An only child is the match when the middle of the `<div>`
misses it.

Labels of an SVG drawing (`<text>` in a chart or diagram) are not usual text
elements either. The match is then the label, or each of several that show the
text: a press on `text:Alpha` fails with `ambiguous_target` when two labels say
Alpha, so add `.nth(i)`. It stays the element around the drawing if its middle
is the label anyway, if it is a control or a `<label>`, if all of the drawing
has `pointer-events: none`, and for whatever does not press: waits, expectations,
`state()`, `scroll_into_view` and searches inside the match.

Text that stands right in any other element (`<pre>`, `<section>`, a custom
element, `<body>`, a plain-text or JSON page) is found too, but only when no
control and none of the usual text elements (`<p>`, `<div>`, `<span>`, `<li>`,
headings, ...) shows it, in no frame and no shadow root. The match is then the
innermost element that has at least part of the text as its own; a `<tr>` that
only joins the texts of its cells is none. An action waits half a second for a
usual element with the text before it takes such a match. Text of a `<select>`,
`<textarea>`, `<script>`, `<style>` or `<noscript>` never matches this way.

A drop-down draws only its chosen option, so the others match no text locator
until it opens one that the page draws itself. Pick them with `select_by_label`,
and wait for one to load with
`Expectation::text_contains("css:#state", "California")`: the text of the
`<select>` itself holds all its options. The options of a list box (`multiple`,
or a `size` over 1) are drawn, so `text:` finds and clicks the option itself.

Exact text needs a `LocatorSpec` built with
`LocatorQuery::Text { text, matching: TextMatch::Exact }` (through
`LocatorSpec::new`); starts-with and ends-with matching were removed. Text
locators and `Expectation::text` read each run of whitespace (line breaks,
`&nbsp;`) as one space, so `text:Sign In` matches `Sign&nbsp;In`. They ignore
soft hyphens, zero-width spaces and the marks that set the direction of Hebrew or
Arabic, and read page text in Unicode NFC, so
`text:Café` matches a page that writes `e` and a combining accent. Where no
element shows the text, `text:`, `label:` and `Expectation::text` also take the
page's own spelling of what CSS shows in other letters: `text:Schließen` is the
button that `text-transform: uppercase` shows as "SCHLIESSEN", and the exact text
"Sign in" one that shows "SIGN IN". An action waits half a second for a better
match first. Text,
label and placeholder queries that are blank (`text:`) fail with
`invalid_argument`, since they would match every element.

### Input right after a navigation

`goto` returns once the document is parsed, often before its deferred, module
and async scripts have run. Reads work at once, but a click or a fill would
reach no handler, and a framework that takes over server-rendered HTML would
drop it. So the first input to each document, in a frame too, waits for the
scripts named in its HTML: deferred and module ones, preloaded modules, and async
ones from the page's own site or from where it gets its styles. Other sites' async scripts
(ads, analytics) are not waited for. It also waits for the page's first paint,
because Chrome drops a press that comes sooner. The wait ends after 5s, once per document,
and leaves the action the last 3s before its deadline (three quarters of a
deadline under 4s), so a script that never answers delays input but does not
stop it. Code that starts later, such as a part of the page loaded on demand,
needs its own condition.

### Input to a page that is leaving

Chrome starts a navigation some milliseconds after the page asks for it, by
submitting a form or following a link, and until then the old page still takes
input. So an action on a page that has just asked for one waits for it to start, up
to 500ms, and then acts on the new page. If the page stays (the answer is a download or
`204 No Content`, or the user stays at a "leave page?" dialog), the action goes on
there. Navigations of child frames are not waited for. To be sure of the new page,
give the click an expectation that only that page meets.

### A target that matches nothing

An action waits for its target to become actionable until its deadline (30s
by default), but a locator that matches nothing at all fails sooner: after
`missing_target_ms` (default 5000) with `target_unavailable`. That wait
starts again when the page navigates and lasts while the document is still
loading, so elements that appear a second or two later (search results, a
"Load more" row) still resolve. The error names the locator and up to three
similar ones of the same kind:

```text
placeholder:Search matched nothing after 5s; similar: placeholder:Search products
```

Raise it for something slower, such as
`page.action_options().with_missing_target(Duration::from_secs(20))`; the
action deadline still bounds it. A target that exists but is hidden, disabled
or covered keeps waiting until the deadline. `select` waits for an option that
its drop-down lacks as it would for a missing target, since options often load
late (states, once a country is chosen); the error then lists the options there
are. `ActionOptions::fail_fast()`
(`wait_for_target: false` on the wire) fails at once.

A press goes where the target takes it: on a link that wraps, to one of its
lines; on one without a box of its own (`display: contents`), to the first piece
of its content that shows. If the middle stays covered or cut off for half a
second after scrolling, the press goes to the free place nearest to it, never on
another control inside the target. A control's own `<label>` does not count as covering it for a click,
fill or typing. A click on a checkbox or radio button that the page hides to
draw its own goes to the visible part of its label, never to a link or another
control in that label. With no such part to press, it waits like any hidden
target. A click, hover or drag on a slider whose `<input type=range>` the page
hides inside the thumb it draws, as React Aria does, goes to the thumb. A `fill`
sets such a slider to the value next to the wanted one and takes the last step
with an arrow key, because the page uses a value only after a key or a drag.
A label in an SVG drawing that lets the pointer through is pressed on the
shape it is written on, if that is in the label's own `<g>`. An `<area>` of an
image map is pressed inside its shape, where no other area comes before it; it
has no `bounding_box`.

Finders, waits and `Element` reads (`text`, `value`, `get_attribute`, ...)
run in eoka's isolated world, like locators: a page that patches DOM
prototypes cannot change their results or see the calls.

## Clicking

A plain `.await` checks that the target is actionable and dispatches the input.
**`Ok` proves dispatch, not that the page reacted**: the receipt's outcome is
`OutcomeUnknown`. Add `.expect(...)` to prove the result. Missing, covered or
disabled targets are errors, and an action is never replayed after dispatch.

A click without an expectation also watches the page for up to 250ms, less once it is idle with nothing
scheduled or requested, and names what it visibly did in `receipt.effect`, a `ClickEffect`: `navigation`,
`new_tab`, `download`, `form_submit`, `same_document_navigation`, `value_change`, `dom_change` (only on a
page that was quiet before the click) or `none` (after the whole 250ms, unless the click went into a text
field). It is a hint for choosing the next step, such as trying another target after `none`, not proof:
the outcome stays `OutcomeUnknown`.

```rust
let receipt = page.locator("#button").click().await?;     // dispatched; outcome unknown
if receipt.effect == Some(ClickEffect::None) { /* nothing visibly happened */ }
// By visible text. In Mode::Stealth (the default) clicks, hovers and typing
// already move like a person; .human() asks for it in Mode::Plain too.
page.locator("text:Submit").click().human().await?;
// Skip the human pointer path on a stealth page.
page.act(Action::Click { target: "#fast".into(), pace: Some(Pace::Native), count: ClickCount::Single })
    .await?;
page.locator("#row").double_click().await?;

// Proven: VerifiedComplete, or Err with a receipt. Applies to this call only.
page.locator("#button").click()
    .expect(Expectation::text("#status", "Done"))
    .timeout(Duration::from_secs(5))
    .await?;

// Closed shadow roots, in any frame: locators search every shadow root, open
// or closed, so a plain locator click reaches them.
page.locator("#consent").click().await?;                      // top frame first
page.locator(LocatorSpec::css("input[type='checkbox']").in_frame(&frame_id))
    .click()
    .await?;

// Raw pointer input at viewport coordinates. Call release_all_inputs before
// close if an operation is interrupted.
let mouse = page.mouse();
mouse.click(120.0, 80.0).await?;
mouse.move_to(100.0, 100.0).await?;
mouse.down(100.0, 100.0, eoka::MouseButton::Left).await?;
mouse.move_to(300.0, 100.0).await?;
mouse.up(300.0, 100.0, eoka::MouseButton::Left).await?;
```

Raw presses count up as a real mouse's do: two within half a second at one place
make a double click, three a triple click. Mouse events carry the keys that
`keyboard().down` holds in the same tab, so this is a Ctrl+click, or
Cmd+click on macOS, where Ctrl+click opens the context menu:

```rust
page.keyboard().down("ControlOrMeta").await?;
page.mouse().click(120.0, 80.0).await?;
page.keyboard().up("ControlOrMeta").await?;
```

So do the wheel, `Human`'s moves, clicks and drags. A page that replaces the one
the key was pressed on does not get it: press it again. Locator actions do not
start while a key is held; they fail with `input_state`.

### Dialogs

A JavaScript dialog (`alert`, `confirm`, `prompt`, `beforeunload`) stops the
page until it is answered. An action whose input opens one ends as soon as it
opens and leaves it open: a click, typing, key press, submit or drag without
an expectation returns `OutcomeUnknown` with `receipt.dialog` set; anything
else (an expectation, a fill, a `goto`) fails with `dialog_open`. While a
dialog is open, actions fail at once with `dialog_open` and send nothing.
Read it with `page.dialog()`, answer it with `page.handle_dialog(..)`, then
wait for the result.

```rust
page.locator("#delete").click().await?;     // opens "Are you sure?"
if let Some(dialog) = page.dialog() {
    println!("{:?}: {}", dialog.kind, dialog.message);
    page.handle_dialog(DialogResponse::Accept).await?;
}
page.wait_until(Expectation::text("#status", "Deleted")).await?;
```

High-level clicks scroll a clipped target into view through its scroll
containers before checking stability and interception. `is_visible` and
`wait_until(Expectation::visible(..))` use the action engine's rendered-box and CSS visibility
rules, as does `Expectation::Visible`. Content of a closed `<details>` or under
`content-visibility: hidden` is not visible. Visible does not mean enabled or clickable.

## Typing

```rust
page.locator("#email").fill("user@example.com").await?;     // clear + type + verify
page.locator("#volume").fill("50").await?;                    // range: validates, sets, input/change
page.locator("#search").type_text("query").await?;   // append; proves dispatch only
page.act(Action::insert_text("more")).await?;                       // into the focused control
// Machine-speed keys on a stealth page (InputMode::Sequential).
page.act(Action::Fill { target: "#q".into(), value: "fast".into(), input_mode: Some(InputMode::Sequential) })
    .await?;
```

In `Mode::Stealth`, the default, a fill or typing with no `input_mode` types
like a person (`InputMode::Human`): it clicks the field, then types about four
characters a second (Dhakal et al. press-to-press timing, plus Shift for
capitals). In `Mode::Plain` it types at machine speed (`InputMode::Sequential`),
about 3ms a character. A fill of a textarea with over 200 line breaks or 5,000
characters that names no `input_mode` goes in at once there (`InputMode::Bulk`),
without key presses.
`.human()` asks for a person's pace there too. Human typing shares the action's
one deadline, 30s by default: text too long to type at a person's pace in time
(past roughly 100 characters) types faster, down to machine speed, so it still
finishes. A fill of a textarea with a text that no typing can finish in time
(past about 3,500 characters in 30s, fewer in a distant Chrome) clicks the field
and puts the text in at once, as a person pastes it. Give long text a larger deadline to keep a person's pace, for example
`.timeout(Duration::from_secs(120))`.

In `Mode::Plain`, a `fill` of a rich-text or code editor with text of several
lines inserts each line at once and presses Enter between them, so the editor
gets its paragraphs without a key per character. `CodeMirror`, whose Enter
indents, gets the whole text at once, also at a person's pace, since a person
pastes code. Trix gets it at once too, but not at a person's pace. An explicit
`InputMode::Sequential` still presses every key.

`type_text` adds to what the field holds: it puts the caret behind the text
first, at a person's pace with the End key. The caret stays where it is in a
field that already has the focus (unless that is an `<input autofocus>` which
nobody has touched, where it stands before the text), and where the page puts it when the field
gets the focus. A page that selects the field's text then has it replaced, as it
does for a person. In an input mask such as `(555) 1__-____` the text goes into
the first blank.

In a spreadsheet such as AG Grid or Handsontable, `type_text` on a cell clicks
it first, unless it has the focus; `Action::insert_text` types to the cell that
is selected. The first key opens the cell's editor and replaces what the
cell held, and a tab or line break goes on to the next cell. If the first key
opens no editor and changes nothing, or the cell says that it is read-only, the
action fails with `input_state`.

A field that is read-only until it gets the focus, as some pages have it to keep
password managers off, is clicked after 0.3s and then filled. One that
stays read-only runs into the action's deadline.

A `fill` with the text that the field holds already changes nothing, but leaves
the focus there, so that a key pressed next goes to it.

A tab in `type_text` presses the Tab key, which moves on to the next field, and
the text behind it goes there. In a `fill` it is text and goes into the field.

`fill` supports native `date`, `time`, `datetime-local`, `month` and `week`
inputs, including clearing required fields, and `color` inputs, which take
`#rrggbb`. It verifies the value as Chrome
normalizes it and emits input and change events. An invalid native value fails
with `invalid_input_value` before anything changes, and typing into a native
date/time or color input fails with `unsupported_input`: use `fill` for those.

### Fields in sandboxed iframes

Chrome ignores a script's `focus()` in a sandboxed `<iframe>` until the frame
has the focus or a user gesture. When that happens to a native-pace fill,
typing, submit or focus, eoka focuses the field again with a user gesture. The
frame and the pages around it can see it: `navigator.userActivation` becomes
active, as after a click, though no pointer or key event came before it. The
first key typed has the same effect. Other frames and the page itself get no
such gesture. In `Mode::Stealth` a fill clicks its field, so it needs none.

### Fields that format their text

Some fields rewrite what is typed: a card number in groups of four, a phone
number as `(555) 123-4567`, `1500` as `1,500`, a postcode in capitals. A fill
of such an `<input>` is verified, and `receipt.effect` is
`ClickEffect::ValueChange` (`value_change`) to say that the field holds the
value in another format. Read it with `Element::value` when the format matters.

```rust
let receipt = page.locator("#card").fill("4242424242424242").await?;
if receipt.effect == Some(ClickEffect::ValueChange) {
    println!("{:?}", page.locator("#card").element().await?.value().await?);   // "4242 4242 4242 4242"
}
```

Only these differences count as formatting:

- The case of letters, also where capitals are spelled otherwise (`ß` and `SS`,
  Turkish `i` and `İ`; the latter not in a value with `@`).
- Full-width letters, digits and spaces, half-width katakana, and the digits of
  Arabic, Persian and Hindi as the ordinary ones, or the other way round.
- Accents composed with their letters (Unicode NFC) or not.
- In an email field, what Chrome itself does to an address: no spaces around it,
  and a domain such as `příklad.cz` in ASCII (`xn--pklad-zsa96e.cz`).
- Spaces, `-`, `(`, `)`, `/` and the points of a date or phone number, added
  between four or more digits.
- The same separators left out or replaced, if the value has eight or more
  digits and no decimal point: `555-123-4567` may become `5551234567`, but `1-2`
  may not become `12`.
- Commas between groups of three digits.
- Spaces added to a code of letters and digits (`SW1A 1AA`, an IBAN).
- A currency or percent sign put next to an amount, with `.00` or not:
  `2500.5` may become `$2,500.50`.
- An amount in another country's notation, if every country reads both the same
  way: `1234,56` may become `1.234,56 €`, `1 234,56`, `1’234.56` or `1234.56`,
  and `0,5` may become `0,50`. One point or comma before three digits has two
  readings, so `1500` shown as `1.500` fails, as do `1.500` and `1,5`: read the
  field and decide. Two such marks (`1.500.000`) or decimals after them
  (`1.500,00`) settle it.
- In a telephone field (`type=tel` or `autocomplete=tel`), a country code put
  before a number of seven or more digits: `+1 (555) 123-4567`.
- Words that the page completed, as a combo box does, while what it added is
  still selected: `Nor` may show as `Norway`. Not with a digit, `@` or other sign
  in them, not in capitals only and not from one letter: `10` completed to `100`,
  or `US` to `USD`, is another value.

A field filled with `""` counts as empty if it then shows its placeholder or a
template without a letter or digit, such as `(___) ___-____`.

Everything else fails with `value_mismatch` once the value has settled: a cut
value, a missing, added or moved digit, a lost sign, a changed decimal point
(`1.5` and `15`), a space or hyphen dropped from ordinary text. Passwords,
`<textarea>`s and contenteditable editors must hold exactly the requested text,
and so must a field checked with `Expectation::value`. The parts of a segmented
date field (an editable `spinbutton`) go by their number: 7 may show as `07`.

In `Mode::Stealth` a click or hover with no `pace` moves like a person: a curved path at a mouse's speed, an aim point inside the target and human press timing, 0.3s to 1.5s more than a native click (the first click on a page travels furthest). `InputMode::Sequential` presses a key per character at machine speed (`keydown`, `keypress`, `input`, `keyup`), and `InputMode::Bulk` inserts the whole string at once. On Amazon, from a datacenter IP, a product click after a search typed at machine speed hit a bot checkpoint in 59 of 61 runs, and after human typing in 2 of 61; human clicks alone, a click into the field and the same time on the page did not help, and typing twice as fast as a person mostly failed. Human clicks, hovers, fills and typing scroll an off-screen top-frame target into view with mouse wheel notches (one more than 60 notches away gets a few, then a jump; a target in an iframe is scrolled to by script), after moving the pointer off a focused number field, whose value the wheel would change, and every pointer event lands on whole CSS pixels. If the target moves while the pointer is on its way, the pointer goes after it; a field that never stops is focused without a click. To an entry of a menu that opens on hover, it steers inside the menu, around a corner if need be, because the submenu closes once the pointer is over the next item. Each character checks the original input's focus and editability, stopping if the page moves focus or replaces it. The one move it follows is that of a code's boxes: in a row of four or more alike that take one character each (no passwords), from the box just filled to the empty one after it. A fill empties boxes that still hold an earlier code first. Fill verification proves the element value, not application validation. When an expectation never holds, the timeout error ends with what the last check saw, such as `last seen: css:#flash text was "Invalid credentials"` or `last seen: the URL was https://example.com/login` (form values only by length), so a caller can correct course without another read. Use native focus/Tab blur and `Expectation::Enabled`, `Focused`, or `All` for form readiness. Navigation waits for commit and an interactive document within one deadline; a document that a script reopened with `document.open()` and never closes also counts, half a second after the last script, style sheet or fetch it waited for. Application completion requires its own expectation.

## Waiting

One entry waits on page state: `wait_until` takes an `Expectation`, the same
conditions an action's `.expect(..)` proves, and polls it (10, 20, then every
50ms) until it holds. Its timeout defaults to the page's action deadline (30s);
`.timeout(..)` changes it. A navigation that races a check counts as "not yet".
There is no sleep helper: wait for what you need.

```rust
page.wait_until(Expectation::visible("#email")).await?;     // visible CSS + nonzero box
page.wait_until(Expectation::hidden(".loading"))
    .timeout(Duration::from_secs(5))
    .await?;
page.wait_until(Expectation::visible("text:Success")).await?;
page.wait_until(Expectation::url_contains("dashboard")).await?;
page.wait_until(Expectation::url("/home?tab=1")).await?;    // path and query, on any host
page.wait_until(Expectation::all([
    Expectation::url_contains("/done"),
    Expectation::DocumentReady,
    Expectation::enabled("role:button:Continue"),
]))
.timeout(Duration::from_secs(10))
.await?;
// XHR/fetch idle for 500ms; also works as an action's `.expect(..)`.
page.wait_until(Expectation::network_idle(Duration::from_millis(500))).await?;
page.locator("#load-more")
    .click()
    .expect(Expectation::network_idle(Duration::from_millis(500)))
    .await?;
```

`Expectation::url` takes a full URL, which must match exactly, or a path that
starts with `/`. A path is compared with the page's whole path and query, so
`/home` does not match `/home?tab=1`, nor `/home/`; the page's fragment counts
only if the path has one (`/home#top`). `//host/..` is not a path.
`Expectation::url_contains` looks for its text anywhere in the full URL.
Both take letters beyond ASCII and spaces as people write them or as Chrome
reports them: `/日本` or `/%E6%97%A5%E6%9C%AC`, `münchen.de` or
`xn--mnchen-3ya.de`. A `+` in a query is not read as a space.

Network idle uses a private CDP session installed before a new page navigates.
It waits for the top document to load and for its fetch/XHR requests, including
response bodies, to remain idle for the requested interval. It includes requests
already running when the wait starts and is independent of request capture.
Chrome reports no end for a `Cache-Control: no-store` reply whose body the page
never reads; such a request ends when `Content-Length` bytes have arrived, and
without a usable `Content-Length` it stays active until Chrome drops it.
Workers, subframes, and WebSockets are outside this scope. A previously untracked
tab attached with `attach_page` needs a full navigation or reload before this
wait can succeed; changing only the URL fragment is insufficient. A page that
back or forward restores as it was counts as loaded, and requests it was left
with still count; if it was already open when the tab was attached, it needs a
reload. `pushState`, `replaceState` and fragment changes are no activity.
Disconnection or tracking failure returns an error, and the timeout bounds the entire wait.
Quiet time counts from when the wait starts or, after an action, from when
verification starts, so a key or click that triggers a request a moment later
is not reported idle before it begins; `network_idle` never holds before an
action dispatches.

An image, frame or script that never arrives keeps a document from loading for
good. The first `wait_until(network_idle)` after an action ignores such a load
if it was stuck before the action and the page has nothing else to wait for:
it did nothing by itself for four times the wait's timeout, holds no socket,
event stream, worker or unanswered fetch, and set no timer since the action
started. A stuck frame or script also counts once a request follows the action,
since it may carry the answer. Whatever the action starts still counts. A longer timeout therefore
waits for the load longer, and an action's own `.expect(..)` always does.

## Elements

```rust
let elem = page.locator("#btn").element().await?;
elem.click().await?;
elem.click().human().await?;        // a person's pace in Mode::Plain too
elem.is_visible().await?;           // Result<bool>
elem.bounding_box().await?;         // Option<BoundingBox>: None when not rendered; handles rotated elements
elem.center().await?;               // (x, y) viewport coordinates
elem.get_attribute("href").await?;  // Option<String>
elem.tag_name().await?;
elem.value().await?;
elem.text().await?;
elem.outer_html().await?;
elem.is_enabled().await?;
elem.is_checked().await?;
elem.css("color").await?;
elem.scroll_into_view().await?;
```

A handle fails with `target_stale` once the page commits another document. If
the page's renderer crashes, page calls fail with `target_crashed` until
`goto` or `reload` loads a new one.

## Keyboard, hover, select and upload

Printable `press_key` / `keyboard().down` events carry native text: `"o"` inserts `o`,
`"O"` inserts `O`, and `"Shift+o"` inserts `O`. Shift uses US-keyboard ASCII
mappings; single Unicode characters are literal. Ctrl/Alt/Meta shortcuts, key-up
and input cleanup do not insert text. Browser focus, read-only fields and page
`preventDefault()` handlers still determine whether an edit occurs. For whole
strings or composed text, use `type_text`. An unknown key name (`"Entr"`, or
two non-modifier keys such as `"Ctrl+A+B"`) fails with `invalid_argument`
before anything is sent. `ControlOrMeta` is Cmd on macOS and Ctrl elsewhere.

A combination presses its modifiers first and releases them last, so the page
also gets a keydown and a keyup for each of them. A page that acts on a modifier
alone, such as a menu that opens on Alt or a search that opens on Shift twice,
sees them as it does from a person. `keyboard().press` leaves a modifier that
`down` holds as it is.

```rust
page.act(Action::press_key("Enter")).await?;
page.act(Action::press_key("ControlOrMeta+A")).await?;  // select all; +C copies, +V pastes
let keyboard = page.keyboard();            // held across calls, browser-native CDP input
keyboard.down("Shift").await?;
keyboard.press("ArrowRight").await?;       // down + up while Shift is held
keyboard.up("Shift").await?;
page.release_all_inputs().await?; // cleanup interrupted held input

page.locator("#menu").hover().await?;
page.locator("#menu").hover().human().await?;          // a person's pace in Mode::Plain too

page.locator("#country").select(["US"]).await?;                       // by value
page.locator("#country").select_by_label(["United States"]).await?;
page.locator("#tags").select(["rust", "cdp"]).await?;                 // a multiple select

page.locator("input[type='file']").upload(["/path/to/file.pdf"]).await?;   // any AsRef<Path>
page.locator("input[type='file']").upload(["/a.pdf", "/b.pdf"]).await?;
```

Two options may share a value, as countries do in a list of dialling codes: a
label picks its own option, and a value the first enabled one that has it.

A label need not hold the invisible characters of the option's text (soft
hyphens, direction marks); any white space counts as one space, and accents
match however they are composed. If two options match only that way, `select`
fails.

An upload succeeds once the input held exactly these files (names, sizes and
count) as the page was told of them. The page may empty or replace the input
right after, as upload widgets do. Whether it then accepts or sends the files is
its own business: name an expectation for that. If the page had just put another
input in its place and does not listen to the old one itself, the upload fails
with `target_stale`, or an expectation decides.
A symbolic link is uploaded under its own name. For an upload `label:` also finds
a file input that is hidden behind its label.

## Horizontal dragging and cleanup

`page.locator(selector).drag(dx, dy)` and `element.drag(dx, dy)` speed up, slow
down into the end point and let go there at rest. They never pass it or turn
back, so a carousel moves the way of the drag. A gesture that needs speed at the
release (a flick) takes `page.mouse()`.
`Human::drag_by(x, y, dx)` drags with human-like motion, overshoot and settling.
`Human::drag_horizontal_by(x, y, dx)` keeps Y fixed and X monotonic.
`Human::scroll(delta_y)` turns the wheel at the pointer. If that is on a focused
number field, whose value Chrome would change, the pointer first moves beside it.
Drags preserve other held buttons and reject an already-held left button.
Retain the helper across cancellation to confirm release before further input:

```rust
let human = eoka::stealth::Human::new(&page);
let result = tokio::time::timeout(
    std::time::Duration::from_secs(5),
    human.drag_horizontal_by(120.0, 120.0, 150.0),
).await;
human.finish_drag_cleanup().await?;
result??;
```

Release has a separate three-second timeout. Cancelled cleanup waits can be resumed;
dropping the helper only schedules best-effort release. Cleanup failures require inspection.

`drag` on a locator or element also does HTML drag and drop. When the target
or an ancestor is marked `draggable="true"`, also if a script marks it on the
press, the page gets `dragstart`, `dragenter`, `dragover`, `drop` and `dragend`
with its own `dataTransfer`. A link or image that is only draggable by default,
`Human`'s drags and raw `page.mouse()` moves send mouse events alone. They slide
range inputs and pointer-capture sliders and select text when pressed on it, as a
person's do. Two cases get plain moves without the button, which keep neither
a capture nor a selection: `Human` and `page.mouse()` in a frame of another
site (a locator's `drag` works there), and an element without text that takes
its capture only after the pointer has moved, if its page does not cancel the
`mousedown`. If the page
did not accept the drop, the error of an expectation that then fails says so. A
drag given up midway is cancelled and drops nothing.
Dropping into a frame of another site works, but the source's `dragend` reports
`dropEffect` `none`. If the connection to a shared Chrome is lost in the middle
of such a drag, the page ignores the mouse until the tab goes to another site.

## Retry

Use a locator with one deadline for actions. `eoka::with_retry(attempts,
delay, operation)`, a free function, retries only
`Error::is_retryable` errors: an action error qualifies only when no input
was sent, so an uncertain timeout is never replayed, and a failed raw
`Mouse`, `Keyboard` or `Human` input never qualifies. Reads and `eval` are
retried on transient errors, so pass only script that is safe to run twice.

```rust
let receipt = page
    .locator("#save").click()
    .expect(Expectation::visible("#confirmation"))
    .timeout(Duration::from_secs(5))
    .await?;
```
