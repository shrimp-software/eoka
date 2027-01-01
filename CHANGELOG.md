# Changelog

All notable changes to this project will be documented in this file.

## [Unreleased]

### Added

- `Browser::native_languages` and `Connect::native_languages`: a program that
  connects to the same Chrome again can pass on the languages it sends, and saves
  the blank tab that a stealth connection opens to read them.

### Changed

- A stealth connection to a Chrome 50 ms away takes 0.38 s instead of 0.58.
- `Page::capture_state` asks a distant Chrome for cookies, storage and the rest at
  once: two round trips instead of six.
- The first search on each page and in each frame sends a distant Chrome about a
  tenth of the bytes for a CSS or text locator (1 KB, was 11).
- A launched Chrome no longer keeps a hidden page for the address bar's AI Mode
  box (`WebUIOmniboxAimPopup`): with one tab open it takes about 35 MB less
  memory, with seven about 100 MB less.
- On a page that draws all the time, `fill` and `type_text` at machine speed take
  two answers of the page for each character instead of three, and `select` a third
  fewer. With 50 ms of work in each frame 16 characters take 1.75 s instead of 2.7.
- `fill` and `type_text` on a distant Chrome (20 ms or more away) take one round
  trip for each character instead of three. From 150 ms away, 100 characters missed
  the 30 s deadline; now they take 17 s at machine speed and 29 s at a person's pace.
  `select` takes a third fewer round trips there.
  A key that is on its way when the page moves the focus is dropped instead of
  going into the next field or pressing a button there.
- Reading an element that `Locator::element` returned (`text`, `value`,
  `get_attribute`, `is_enabled` and the like) takes one answer of the page
  instead of two.
- Finding elements on a very large page that stays as it is takes about a third of
  the time from the second look on: with 50,000 elements 3 to 5 ms for a CSS
  locator, was 11 to 15. Each poll of a wait is such a look.
- A search by role and name, label or text on a very large page reads only the
  elements that can show the name: with 50,000 elements a role locator takes about
  50 ms instead of 134, a label 58 ms instead of 217, and a text half of what it took.
- Looking for something that is not there on a very large page no longer has Chrome
  describe the whole page first: with 50,000 elements the first miss takes about
  0.06 s instead of 0.35, and 3 KB instead of 12 MB.
- Waiting for something to go from a page with closed shadow roots asks Chrome for
  each root once, not on every poll.

### Fixed

- With scripts turned off (`Page::set_javascript_enabled`), an iframe of another
  site could still run its first scripts: Chrome can apply the setting after it
  has let the iframe start. The iframe now starts once the setting holds there.
- `Page::restore_state` into a page that asks before it is left (`beforeunload`)
  fails with `dialog_open` at once, not after 10 s.
- `Page::restore_state` no longer loses the restored storage to the page that is
  left when that page has a variable named `origin` or `URL`, or when an iframe
  of the saved site on it stores something as it goes.

- Through the CDP proxy, Playwright hears at once of a page that a
  `target=_blank` link or a `noopener` popup opens. It took 10 s, and in a context
  Playwright made, the page then ran without eoka's identity.
- Playwright through `serve_cdp`: `goBack` and `goForward` to a page Chrome still
  holds work at once instead of timing out after 30 s, and the page's iframes of
  the same site are there. Chrome reports no load for such a page; the proxy now does.
- Puppeteer through `serve_cdp`: a script run right after a navigation no longer
  fails with "Execution context was destroyed".
- A timezone set through `serve_cdp` (Playwright's `timezoneId`, Puppeteer's
  `emulateTimezone`) applies. Playwright ran on with eoka's timezone without a word.
- Typing into an iframe that the page replaces meanwhile always fails soon with
  `target_stale`. Now and then it ran into the action's deadline (30 s).
- `Browser::close` with a temporary profile ends a Chrome that hangs after 10 s, not
  35 s.
- While memory is nearly out, `goto` asks a page that has not answered the last
  garbage collection for no other one.
- On Linux, `goto` in a container or on a machine that is nearly out of memory asks
  the page to free the documents it has left before it loads the next one. Chrome
  does not see a container's limit, so the kernel killed tabs (`target_crashed`)
  over memory that nobody used: with 8 tabs in 1.5 GB, 16 of 480 visits.
- Playwright and Puppeteer behind `serve_cdp` are about as fast as on Chrome's own
  port. The proxy held back a small message sent right after another for about
  40 ms, several times per step: reading a text took 42 ms instead of 2, a click
  200 instead of 40, and ten pages clicked through 2.2 s instead of 1.0.
- A page that keeps replacing its iframes of other sites, as some with
  advertisements do, no longer fails searches, waits and `frames()` with "No
  target with given id found". An iframe removed while the page's frames are read
  is read again twice, then left out.
- `new_page` in a distant Chrome no longer loses the way back from an entry
  that the page adds just after it loads. It leaves the blank entry a new tab
  starts with, and takes two round trips less.
- `Page::frames` right after a page loads could leave out an iframe inside another
  site's iframe that was just moving to a process of its own (stealth mode).
- `Page::frames` in plain mode no longer leaves out an iframe inside another
  site's iframe that is just changing process. A page with iframes of other sites
  takes one more round trip for it.
- A context or browser whose proxy takes connections but never answers fails its
  geo lookup after 30 s instead of 60: the second service is asked when the first
  has not answered for 10 s, not only after its 30.
- `Page::set_user_agent` also applies to iframes of other sites and to workers, those
  there are and those that start later. Before, what such an iframe or a worker loaded
  went out with the old user agent. `Page::set_javascript_enabled` also applies to
  iframes of other sites. In plain mode, eoka attaches to a page's iframes and workers
  from the first of these calls on. An iframe that hangs holds up the first such call
  by 2 s and later ones by 0.25.
- `new_page` keeps the history entries that a page adds while it loads, with
  `history.pushState` for example. They were dropped, so going back failed.
- The docs of `Page::set_extra_headers` say who does not send the headers: iframes of
  other sites and workers.
- A recording survives a crash of its tab: `NativeRecording::stop` and `read_chunk`
  give the video, which goes on if the page is loaded again. It was lost before.
- A recording ends with what the page shows when it is stopped. The last change,
  such as the result of a click right before the stop, was often missing. The stop
  takes 100 ms more.
- `Page::start_recording` works while a JavaScript dialog is open; it waited 10
  seconds and failed. Closing the tab or the browser no longer waits for a
  recording that is still to start (up to 10 seconds).
- A `goto(..).headers(..)` that timed out on a silent server no longer locks the
  tab: the next command waited 5 s and every one after it failed until the
  headers were cleared by hand. After any timed-out `goto`, the next one is no
  longer aborted by the late stop of the first.
- Behind `serve_cdp` in its default mode, Playwright's and Puppeteer's exposed
  functions (`exposeFunction`, `exposeBinding`) work after a navigation, and
  Playwright's `setContent` no longer waits until it times out.
- `Page::text` returns the text of an SVG document; it was empty.
- `Page::restore_state` writes storage before the page's own scripts run, and loads
  the page once instead of twice. A page that writes its state back when it is left
  used to replace the restored session with an empty one, and a page with a hash in
  its URL (`/app#/inbox`) never saw it, both without an error.
  It writes storage once: a page that renews the saved login and then redirects or
  reloads itself keeps what it changed.
  A tab that is still open on a page is emptied first (`about:blank`): one that kept
  changing its URL could make the restore write nothing and still report success.
  It no longer fails now and then with `Script not found` when the page has loaded
  before eoka has cleaned up.
- `Page::restore_state` into a tab that shows a page of the same site: what that
  page stored while it was left (`pagehide`) could land on top of the restored
  login. Chrome runs such handlers while the next page already loads.
- `Page::capture_state` and `restore_state` keep storage entries named like a member
  of the storage itself, such as `key`, `length` or `__proto__`.
- A proxy that refuses its login gets it three times for an HTTPS request, not 32
  times. With 150 ms for each answer the load fails after 0.6 s instead of 4.9.
- A `fill` of a textarea with a text that cannot be typed before the deadline (past
  about 3,500 characters in 30 s, or 190 in a Chrome 150 ms away) clicks the field
  and puts the text in at once, as a person pastes it. It used to fail with a part of
  the text in the field.
- In `Mode::Plain`, a `fill` of a textarea with more than 5,000 characters and no
  `input_mode` puts the text in at once, as one with more than 200 line breaks did
  already. 5,000 took 12 s of key presses, and 15,000 missed the 30 s deadline.
- `type_text("a\tb")` on a locator types `b` into the field that the Tab key moved
  to. It used to press Tab and then fail with `actionability_changed`.
- `fill` with a code into boxes of one character each works when they still hold
  an earlier code. It empties them first; it used to stop after one character.
- Numbers with 16 or 17 digits arrive from the page, and reach it, as they were.
  The last digit of every tenth such number was wrong (`Math.random()`, sums of prices).
- `BrowserConfig::ignore_cert_errors` works in pop-ups and service workers of a
  launched Chrome too. A link that opened a tab with a self-signed certificate
  ended at Chrome's warning, and a service worker of such a site did not register.
- An upload no longer counts as done when the page replaced the file input just before
  the files came. eoka now looks for the new input until the files go out, and
  fails with `target_stale` if the page is still faster, unless an expectation holds
  or the page listens to the input it replaced.
- An upload of a symbolic link gives the page the link's own name, as a file picker does,
  not that of the file behind it (`photo.png`, not `blob-7f3a`).
- An upload to `label:` finds a file input that the page hides behind its styled
  label. It failed after 5 s.
- `Expectation::network_idle` no longer holds because the link to a distant Chrome
  stood still for that long while the page went on asking. eoka now has Chrome
  confirm it, for one more round trip.
- A click or drag presses a target that slides slowly, such as a marquee's link or
  a floating button, in a distant Chrome too. Each look and move takes a round trip
  there, the target was never quite where the pointer went, and the action ran into
  its deadline: always at 50 ms and 7 pixels a second.
- `back` and `forward` right after a click that navigates no longer fail with "Not
  attached to an active page".
- `Locator::element` and the reads of an `Element` no longer fail with Chrome's
  "Cannot find context with specified id" when a navigation overtakes them: the
  locator looks again in the new page, and the handle is `target_stale`.
- `Expectation::all` holds only if its conditions do in one document. With
  `document_ready` and a URL, the first could be the old page's and the second the
  new one's, which was still loading.
- `document_ready` and `hidden` no longer hold in a new tab while it is still the
  empty `about:blank` that a script opened before it knew the address.
- A click with `Expectation::network_idle` that opens a new tab no longer fails after
  the click with "Network idle monitoring is not initialized": the current page alone
  decides. With `Destination::NewTab` it is refused before the click.
- `reload`, `back` and `forward` fail with `navigation_failed` when the page does not
  load and the tab shows Chrome's error page. They were reported as done.
- `back` and `forward` no longer run into the deadline when the history entry they
  go to was made by an iframe: Chrome moves that iframe, and the page stays. That
  holds too when the iframe goes on by itself before eoka looks, as one that
  redirects does to a Chrome 150 ms away.
- A `DownloadWatch` that stops or is dropped no longer silences the watches of other
  contexts of the same browser. Their downloads were never reported.
- `select` no longer sends the page options that it was not asked for when the
  drop-down closes while keys are on their way to it, as a click in another
  headed window makes it. The page got the keys and a `change` for each option on
  the way: 1 in 9 selects with eight windows at once.
- A click on a link that wraps no longer goes between its lines when there is less
  than a pixel between them and their middle is there. The page got the click
  beside the link, and it was reported as sent: 8 of 150 links of random size.
- A click at a human pace no longer presses a button that a card or row shows only
  once the pointer is on it, unless it shows in the very middle.
- `drag` presses the target where it is once the pointer has come to it. One that
  moved aside on hover was missed, and what lay there was dragged instead.
- A click, hover or drag reaches a target whose middle is covered or cut off: a
  region of a map, a slice of a ring chart, a pin half behind another, a row wider
  than its list. It waited until the deadline. Now it goes to the free place
  nearest to the middle, after half a second.
- A link with `display: contents`, or one that holds only floats or a layer over
  its card, no longer counts as hidden: role locators find it, clicks and hovers go
  to what it shows, and `state` and `Expectation::visible` tell whether that shows.
- An action on a CSS locator scrolls to the iframe of its target if that is inside a
  section with `content-visibility: auto` which has not been on screen. The target
  counted as hidden until the deadline.
- `hover` at machine speed no longer fails with `target_stale` on a row that the
  page draws anew once the pointer is on it: it goes on with the new one, once.
- A human click on what the page draws anew while the wheel turns, or a link that it
  replaces just then, goes to the new one instead of failing with a JavaScript
  error.
- Clients that share one Chrome (`Browser::connect` with stealth) no longer keep a
  session on each other's pages. With 200 of them, closing a page kept Chrome busy
  for half a second, and every client with it; now 10 ms.
- After Chrome or the connection stood still for some seconds (a computer that
  slept), tabs that share a window no longer go on hiding one another. Five tabs
  click again within a second; some did not in 90 s.
- A launched Chrome that stands still for longer than `cdp_timeout` is no longer
  given up for good; it goes on when Chrome does.
- An action that could not release a key or button no longer blocks its tab until
  `release_all_inputs`: the next action tries again.
- Scrolling to a target with the wheel goes past boxes and iframes that scroll
  themselves. The first one to come under the pointer took the notches: it was
  scrolled by mistake, and after 2 s the page jumped to the target.
- `fill` waits up to 30 ms for a page that draws its form anew a moment after the
  change before (country, then postal code), instead of typing into the field
  that is about to go. It failed with `actionability_changed` or
  `value_mismatch`, part of the text or the old value left in the field.
- An HTML drag past an iframe that hangs no longer runs into its deadline when
  another iframe that hangs is not drawn (`display: none`).
- A tab that opens in a window no longer hides the tab that is about to click,
  hover or drag there. Chrome then held the pointer for 5 s, and the window's other
  tabs with it. The first of several tabs to act no longer loses the front either.
- A stopped or dropped `RequestCapture` no longer leaves Chrome keeping every
  response body of the page (up to 200 MB a tab) and reporting every request and
  socket message a second time. Both end once the page has loaded about 16 MiB
  more, or sooner if its socket messages crowd the connection to a distant
  Chrome; until then a later capture reads the earlier bodies as before. Code that
  subscribes to all events goes on getting the page's requests, unless socket
  messages fill that connection, and a `Network.enable` of your own is left alone
  even if it is sent at the same moment. Extra
  headers alone (`set_extra_headers`, a `goto` with `headers`) no longer make
  Chrome keep bodies at all.
- A screenshot of a tab behind another one no longer waits for something to move in
  that window. On a Chrome that eoka connects to, a quiet window kept the picture
  back for 5 to 30 s, often past the deadline, and with it those of all its hidden
  tabs. Chrome now draws the window once more when no picture has come for 100 ms,
  and one that is lost altogether is taken again after 2 s. The page sees neither.
- Raw mouse and key input (`page.mouse()`, `page.keyboard()`, `page.human()`)
  right after a page load is no longer lost in a headed window whose first paint is
  late. Chrome dropped it and acknowledged it, and so it did a `type_text` or key
  press that ran out of time to wait for the paint. Launches now pass
  `--allow-pre-commit-input`; a Chrome that eoka connects to needs it on its own
  command line.
- Chrome no longer keeps the bodies of what `Browser::fetch` and
  `BrowserContext::fetch` loaded. After 12,000 fetches of 107 KB from 8 sites its
  renderers held 1.4 GB, now 173 MB.
- An `eval` that throws no longer leaves what it threw in the page's memory until
  the next navigation: 8,000 errors with 1,000 numbers each held 65 MB.
- A cross-site iframe whose script never yields no longer takes the page around it
  along. `frames()`, a search that misses in the top document and a wait for
  something to go took 10 s each and failed with `unresponsive`. Now the first of
  them waits 4 s for the iframe and the later ones not at all: it is listed,
  commands on its session fail with `unresponsive`, and searches pass over it
  until it answers. An iframe that is busy for up to about 4 s is read as before.
  One where a search has found something is given 10 s, and is not taken for empty
  after that: `exists`, `count`, `state` and `all` still fail with `unresponsive`
  when nothing matches elsewhere, and a wait for something to go goes on.
- The pointer no longer gets stuck on a cross-site iframe that hangs or is busy.
  Chrome does not answer a move over such an iframe, and a click or hover at human
  pace, or a drag, whose way led across it waited for that answer until its
  deadline. It now goes on: a click takes as long as without the iframe, a drag 2 s
  more. The receipt of such a drag says `MayHaveBeenSent`, as the moves over the
  iframe may be lost. A drag and drop of the page (HTML) goes around an iframe that
  hangs before it starts; one that begins to hang on the way still holds the drop.
- `text:` in a `<div>` of `<article>`s or `<section>`s that hold the text
  themselves finds the one with the text, not the `<div>`, whose middle a click
  pressed.
- `text:` no longer matches text that is hidden in a box showing none, such as a
  spinner's box over content that is still to come. `click("text:Save")` pressed
  the middle of that box and reported Ok, and a wait for the text to go ran into
  its deadline. A control, a label or an icon to press is still found by the name
  hidden in it, and an SVG icon by its `<title>`.
- `text:` finds a label of an SVG drawing (a chart's legend, an axis, a node of a
  diagram), not the box around the drawing, whose middle a click, double click
  or drag pressed with the receipt saying Ok. A press on a text that several
  labels show fails with `ambiguous_target`, as in HTML, so pick one with
  `.nth(i)`; `count()` and `all()` list each label. Waits, expectations, `state()`
  and searches inside such a match are as before, however many labels show it.
- Text, label and role locators and `Expectation::text` ignore the invisible marks
  that set the direction of Hebrew or Arabic text. A page that puts one next to a
  number or a name hid the text from them.
- `text:`, `label:` and `Expectation::text` find text under
  `text-transform: uppercase` as the page spells it, where capitals change its
  letters ("Schließen", "Giriş Yap", "Σύνδεση") or the text is to be exact ("Sign
  in" shown as "SIGN IN"). They knew only what is shown, and ran into the
  deadline. What is shown is still looked for first.
- A label of a drawing under a shape that paints nothing, as in Plotly's legends
  and bpmn-js, is pressed through that shape, not refused as covered. The shape
  has to be in a `<g>` whose only text is the label.
- A click or hover at human pace no longer lands on another control inside its
  target. It goes a little beside the middle, which could be the "Buy" button of
  a card or the "Remove" link of a table row: about 1 click in 10 to 20 on such
  a target pressed that instead.
- An `<area>` of an image map can be clicked, hovered and scrolled to, and
  `role:link` finds it by its `alt`. It never counted as visible before, so
  every action on it ran into its deadline.
- `Expectation::url` and `url_contains` match a URL with letters beyond ASCII or
  a space (`/日本/東京`, `q=Zürich`, `münchen.de`) however it is written. Chrome
  reports these escaped, so an action that expected one always ran into its
  deadline, though the page had arrived.
- Linux: uploading a file whose name is not ASCII no longer fails where no locale
  is set, as in a bare container. Chrome could not open it, and the upload ran
  into its deadline without a reason. eoka now names a character set for Chrome
  (`C.UTF-8`) if no locale variable does; nothing else about the locale changes.
  Downloads with such names no longer report `download` as their suggested name.
- `fill` accepts an amount that the page shows in another country's notation:
  `1234,56` as `1.234,56 €`, `1 234,56` or `R$ 1.234,56`. The field was right, but
  `fill` reported `value_mismatch`. Only amounts that read the same way
  everywhere count, so `1500` shown as `1.500` still fails. The same goes for
  full-width characters, half-width katakana, the digits of Arabic, Persian and
  Hindi, and Turkish capitals.
- `select` by label finds an option whose text holds soft hyphens, direction
  marks, full-width spaces or accents composed in another way.
- `select` in a menu that goes back to its title after the choice succeeds with
  the outcome `OutcomeUnknown` whatever the language of that title, and a page
  that takes the choice in a handler above the drop-down gets it once. A
  drop-down that is drawn anew and then holds something else is
  `OutcomeUnknown` too, not a success.
- `select_by_label` picks the option with that label if others have the same value,
  as in a list of dialling codes ("Canada" and "United States" are both `+1`). It
  took the first or last one with the value and reported success. With several
  labels, all options that had one of the values were chosen.
- `select` by label finds an option by its `label` attribute, which is what Chrome
  shows.
- `select` finds options that load only once the drop-down gets the focus.
- `fill` with the text that a field holds already gives it the focus, so that the
  Enter pressed next reaches it. It went to whatever had the focus before.
- `fill` and `type_text` work in a field that is read-only until it gets the focus,
  a common way to keep password managers off. They ran into their deadline.
- `type_text` puts its text behind the old one, not before it, in a window that is
  not in front, at machine speed, and in an `<input autofocus>` that nobody has
  touched.
- An action on an `<input type=number>` that the page replaces meanwhile no longer
  fails with `javascript_error`.
- Clicks and boxes in an iframe that goes on changing size are measured again
  for up to 10 s, not 2, and a recording no longer shows black pictures while such
  a page is drawn anew.
- A click, or typing into a grid cell, no longer runs into its deadline when an
  iframe loads a new page while the pointer is on its way there. Chrome never
  answers that move; after 2 s the action now starts over in the new page.
- The first click or fill on a page no longer waits up to 5 s for a module
  preloaded for another medium (`<link rel=modulepreload media=print>`), which
  Chrome never loads.

## [0.27.3] - 2026-12-29

### Changed

- Picking an option of a long `<select>` no longer presses one arrow key per
  option. More than five options away it types part of a label, checks which
  option the control shows, and only then presses Enter: among 1,000 options it
  takes 0.1s instead of 5s, and far ones among 5,000, which ran into the 30s
  deadline, 0.4s. Over a slow link the keys no longer wait for each other.
- Opening or attaching to a page sends its setup commands together. A new
  blank page takes 3 round trips to Chrome instead of 8 (plain) or 13 or more
  (stealth), which shows on a remote Chrome. A page that fails to attach no
  longer keeps part of its setup.
- A click without an expectation no longer always waits to see whether more
  comes of it. Once the page is idle and has set no timer, asked for no
  animation frame and sent nothing since the click, it returns: at machine speed
  a click into a text field takes about 50 ms instead of 300, and one that ticks
  a checkbox 55 ms instead of 105. A click elsewhere that shows no effect still
  gets the whole 250 ms before the receipt says `none`.
- The DevTools WebSocket sets `TCP_NODELAY`, so a command no longer waits for
  the network to acknowledge the one before it.
- Messages to and from a distant Chrome are compressed
  (`permessage-deflate`), about 5 to 35 times fewer bytes for text. On a slow
  link, pages with hundreds of requests that failed to open now do. eoka asks
  for it only if Chrome takes 20ms or more to answer; for one behind a tunnel or a
  forwarded port that takes a second connection. A Chrome nearby is connected to
  as before, because compressing would slow large replies down.
- `cdp::auto_connect` probes its ports together. A program that accepts a
  connection and never answers on a port below Chrome's costs half a second
  instead of five. The lowest port with a Chrome is still the one returned,
  unless that Chrome takes over half a second longer to answer than another.
- Building a `ProxyPool` takes time in proportion to its list, not to the
  square of it: 40,000 proxies take 30 ms instead of 2.8 s.
- `BrowserPool::close` closes its browsers together.
- Text locators and text waits no longer read the page's text once per nesting
  level. On 8,000 rows inside 30 wrappers a lookup that misses takes 40ms
  instead of 480ms, and one that matches 90ms instead of 520ms. They match the
  same elements.
- With `Mode::Plain`, a `fill` of several lines into a rich-text editor
  inserts each line at once and presses Enter between them: 200 lines take a
  fifth to a ninth of the time. The editor builds the same document as from
  keys, but text that its shortcuts would reformat, such as `# Title`, stays as
  given. An explicit `InputMode::Sequential` still presses every key.
- `NativeRecording::read_chunk` requests up to 16 chunks at a time, so reading
  a finished recording from a remote Chrome no longer costs a round trip per
  64 KiB.
- A locator that matches nothing in the top document searches several child
  frames at a time instead of one after another. With 20 iframes and a Chrome
  150 ms away, a miss takes 1.6 s instead of 16. The frame that answers is the
  same as before.
- `Locator::count()` no longer pins every match, and `all()` no longer slows
  down with the square of a long list: 100,000 matches take 0.04 s and 0.8 s
  instead of 14.
- Bulk fills and typing of more than 200 lines into a textarea go in as one
  edit instead of line by line, which got slower with every line: 2,000 lines
  take about 50 ms instead of 4 s, and 4,000 or more no longer time out. The
  page still gets the trusted `beforeinput` with the whole text and can refuse
  it; then it gets one trusted `input` event (with an empty `inputType`)
  instead of two per line. Pages that enforce Trusted Types keep the old way.
- In `Mode::Plain`, a fill of a textarea with more than 200 line breaks that
  names no `input_mode` goes in at once (`InputMode::Bulk`) instead of a key press
  per character: 800 lines take under 50 ms instead of failing after 30 s. The
  page gets no key events for such a text. `InputMode::Sequential` still types it.
- Reading, measuring or acting on an element inside a cross-site iframe no
  longer attaches to every other cross-site iframe on the page. In stealth mode
  it uses the session eoka already holds on the iframe; otherwise it attaches
  to that iframe and its ancestors only. With 40 iframes, `text()` takes 1.5 ms
  instead of 12 and `bounding_box()` 1.5 ms instead of 55.
- A repeated look at a page (`exists`, a wait, a click, an expectation) sends
  about 1 KB to Chrome instead of 43. eoka's scripts stay in its isolated world of
  each frame after their first use there. Over a 1 Mbit/s link with 40 ms round
  trips `exists()` takes 0.1 s instead of 0.19, and a search through a page with
  100 iframes 2.3 s instead of 11.7.
- Ordinary steps take fewer round trips to Chrome, which shows on a remote one.
  With 150 ms per round trip `exists()`, `state()` and a wait that is already
  met take one instead of two (0.16 s instead of 0.32), a click 9 instead of 13
  (1.3 s instead of 1.9), a click in an iframe about half (1.9 s instead of
  3.8), and `goto` 4 instead of 6. What is checked right before a press, and
  when, has not changed.
- Selecting many options of a multiple `<select>` at once looks them all up in
  one call. All 5,000 options of a list take 0.1 s instead of 4 by value and 18
  by label.
- Reading a page's frames attaches its cross-site iframes together, up to 32
  at a time, instead of one after another: over a slow link a page with 20 of
  them reads about nine times faster. Closed shadow roots are looked up
  together too.
- `Browser::fetch` and `BrowserContext::fetch` open the hidden tabs of
  different sites together, up to 16 at a time, instead of one after another.
  A request given up while its tab opens no longer leaves that tab behind.
  Opening one takes about half as many round trips: the first request to a site
  over a 50 ms link takes about 0.5 s instead of 1.1.

### Fixed

- A shortcut or key that closes its own page is not reported as failed when Chrome
  ends the page before it answers the first key.
- A `text:` locator inside another one (`page.locator("#results").locator("text:Seed 7")`)
  finds text that a link or button elsewhere on the page shows too. It matched
  nothing, and `Expectation::hidden` on it came true while the text was visible.
- Filling several lines into Trix (Rails Action Text) at machine speed no longer
  doubles line breaks and fails with `value_mismatch`.
- `type_text` on a cell of a spreadsheet such as AG Grid or Handsontable clicks
  the cell and types into it. It waited for the cell to become a text field until
  the deadline and failed.
- A wait or call on a page whose JavaScript dialog is open fails with
  `dialog_open` and names the dialog ("leave page?" included) instead of
  `unresponsive`; a wait with a shorter timeout names it too.
- Input into a cross-site iframe that the page replaces meanwhile fails with
  `target_stale`. It reported `target_closed`, as if the tab were gone.
- `Element::bounding_box` and `center` of an element in an iframe that has since
  moved to another site fail with `target_stale`. They could report the box of an
  element of the page around the iframe.
- A hover in a cross-site iframe that has just loaded moves the pointer again until
  Chrome sends it there, as clicks do. The move could be lost and the hover fail.
- WebSocket and server-sent messages that a page receives no longer hold calls
  up on the connection to a distant Chrome (one that takes 20ms or more to
  answer). eoka never read them, but a page with a live video, dashboard or price
  feed could fill a slow link with them, so that calls took seconds or failed.
  Once they make Chrome's answers half as long again as on an empty link, eoka
  follows that page's requests through a hidden page (about 10 MB) in that
  Chrome, version 156 or later, which leaves them out. It is no tab, and it
  closes with the tab it watches, with the connection, or after 5 minutes without
  word from eoka. A request capture on the page still receives them.
- A drag in a cross-site iframe that has just loaded waits until Chrome sends
  it the pointer, as a click does. It could press the page around the iframe.
- A human-paced scroll waits for a busy page that has stopped for a moment,
  instead of giving up the wheel for a jump.
- Machine-speed typing (`InputMode::Sequential`, the default in `Mode::Plain`)
  no longer waits about 100 ms for each capital or shifted symbol. 424
  characters of prose take about 1 s instead of 10, and a fill of 1,300 no
  longer runs out of its 30 s. Pages get the same key events in the same
  order, and typing at a person's pace is unchanged.
- `Page::capture_frame_responses` with bodies reads up to 16 responses at a
  time. One endless response used to hold up every response after it for 5 s.
  Records are now in the order their capture finished.
- `text:` locators, and waits and expectations with them, find text that stands
  right in a `<pre>`, `<section>`, `<blockquote>`, custom element or `<body>`, and
  on plain-text and JSON pages. They knew only a fixed list of elements, so a
  wait for such a text ran into its deadline and a wait for it to go ended at
  once. Pages where a listed element shows the text match as before.
- `DownloadWatch` no longer fails with "Download target ancestry limit
  exceeded" after 256 popups. It remembers the last 256 that closed.
- A drop-down that submits its form or is drawn anew for the choice ("sort by"
  lists, ASP.NET `AutoPostBack`, the month list of a jQuery UI calendar) no
  longer fails with `target_stale` though the page took the choice, which a retry
  made twice. One that the page replaces as it is pressed, before anything is
  chosen, is looked up again, once; a choice that may have been made is not.
- A `select` in a menu that resets itself in its own `change` handler
  ("Actions...") no longer gives the page the choice twice and then fails with
  `action_timeout`. It succeeds with the outcome `OutcomeUnknown`. No choice that
  reached the page is made again. If the drop-down goes back to an option that is
  a choice of its own, as after a refusal, the `select` still fails.
- Refilling a field at machine speed on a page that moves the caret just after
  the focus, as Ext JS does, no longer leaves the old text before the new one (1
  filled with 5 gave 15 and `value_mismatch`). If the field holds exactly both
  texts, the fill types over them, once.
- A fill of a combo box that completes the text ("Nor" becomes "Norway", with
  the rest selected) succeeds with the effect `value_change` instead of failing
  with `value_mismatch`. Numbers, codes and single letters that the page
  completes still fail.
- Filling a form at a person's pace that the page draws anew after each field no
  longer fails with `actionability_changed`. The click that leaves one field
  replaces the next, which is looked up again, once, if nothing was typed yet.
- The `keyup` of Shift, Control or Alt no longer reports its own key as still
  held (`shiftKey` was true), which no keyboard does in Chrome. The same goes for
  Meta, except on Linux, where Chrome does report it.
- A page whose response breaks off (a wrong `Content-Length`, a missing last
  chunk, broken compression, a connection reset mid-body) no longer keeps a
  navigation waiting for its whole deadline. It fails after about 0.5s with
  `navigation_failed` and Chrome's network error instead of after 30s with
  `action_timeout`. The tab stays on the incomplete page.
- Typing or filling at a person's pace into an editor that fills an iframe, as
  TinyMCE does, no longer goes into the field that had the focus before while
  reporting success. An element in an iframe counts as focused only if every
  page around it has the focus on that iframe, across processes too.
- `Action::insert_text` accepts a focused element with an `EditContext`, which
  Monaco 0.58 (VS Code's editor) uses, instead of failing with "No editable
  element has focus".
- In `Mode::Plain`, fields in an iframe with a `sandbox` attribute can be
  filled, typed into and focused; it ran into the deadline before. Chrome
  ignores a script's `focus()` there without a user gesture, so eoka
  repeats an ignored one with a gesture, which the page can see in
  `navigator.userActivation`. Frames that take the focus get none.
- A `fill` or `select` with an expectation no longer fails with `target_stale`
  when its input makes the page leave, as a code box that submits its form
  by itself does. The expectation then decides. Without one it still fails.
- A click with an expectation that leads to another site no longer runs into its
  deadline, or fails with `action_failed`, on a slow computer although the page
  arrived. A check that was under way when Chrome gave the page a new process
  counted as a closed tab.
- Actions and waits go on until the caller's deadline while a navigation waits
  for its server. They failed with `unresponsive` after 10s, so a sign-in with a
  few slow redirects never worked. A deadline that passes meanwhile names the
  URL. A page that hangs, and `eval` and other plain reads, still fail after 10s.
- `scroll_into_view` works on an element behind a list that keeps loading, in a
  distant Chrome. New rows pushed the element away before eoka asked whether it
  was in view, so the action ran into its deadline.
- A click at a person's pace (the default in `Mode::Stealth`) on an element that
  the page replaces while the button is down, as a live list does, no longer
  reports success. Chrome makes no click event then. The action fails with
  `target_stale`, or its expectation decides. eoka does not click again.
- In `Mode::Stealth`, a scroll to the next target no longer changes the number
  just filled in. The wheel turned over the focused number field, and Chrome
  took a notch as a step: a quantity of 30 was sent as 29. The pointer now
  leaves such a field first, also for `Human::scroll`. A press on a narrow
  number field no longer lands on its arrows, which made a fill of 30 end as
  130.
- When two eoka programs drive one page, a lookup right after a navigation no
  longer fails now and then with "Cannot find context with specified id".
  Chrome gives both the same isolated world, where each now uses its own names.
- `submit()` on an element that cannot take focus, such as the `<form>` itself,
  fails at once with `unsupported_input` and says what to use instead of running
  into the deadline.
- Input right after a click or key that submits a form goes to the next page.
  Chrome starts to navigate some milliseconds after the submit, and until then a
  `fill` in `Mode::Plain` went into the page about to go and was reported as
  verified. An action now waits up to half a second for a navigation that the page has
  asked for to start; without one it waits for nothing.
- `type_text` into a field that already holds text adds to it, as documented.
  The text went where the click fell, in the middle of a word, or with
  `Mode::Plain` to the start, and the action reported success. A field that
  already has the focus keeps its caret, and so does one whose page places it.
- A `fill` with a tab in its text puts the tab into the field. It pressed the Tab
  key, left the field after the first part and failed.
- A `fill` no longer fails with `value_mismatch` when the field composes accents
  (Unicode NFC) or shows `ß` as `SS`, or when Chrome takes the spaces off an email
  address or writes its domain in ASCII. `receipt.effect` is `value_change`.
- `Browser::disconnect` and `close` no longer leave a hidden tab in a Chrome that
  answers slowly when a `Browser::fetch` was still opening it. The tab was set up
  to the end first, and after 5s eoka left without closing it.
- `fill("")` clears a Slate editor, and a blank line in one, or the placeholder
  of an empty one, no longer makes a fill fail with `value_mismatch`.
- In `Mode::Stealth`, clicks and hovers reach the entries of submenus and mega
  menus that open on hover, in iframes too. The curved path cut across the next
  item, the submenu closed, and the click ran into its deadline, for a far entry
  every time. The pointer now steers inside such a menu. Other paths are as
  before.
- Raw mouse input (`page.mouse()`, `Human`) carries the keys held with
  `keyboard().down`, wheel and drags included. Shift+click arrived as a plain
  click while eoka reported success. Two raw clicks within half a second at one
  place now make a double click, and three a triple click, as a real mouse's do.
  A key held on a page that the tab has left is no longer sent, with keys either.
- `fill` of code into CodeMirror with `Mode::Plain` keeps the code's own
  indentation, and lines that CodeMirror does not draw because they are out of
  view no longer make the fill fail with `value_mismatch`.
- Large uploads through a proxy with credentials no longer pile up in eoka.
  Chrome sends eoka the body of every request then, and eoka now drops it as it
  arrives: a 100 MB upload takes 10 MB of memory instead of 1.2 GB and about a
  third less time, and one of 200 MB no longer loses the browser. (Over a
  WebSocket, uploads whose event passes 256 MiB still fail.)
- Filling or typing at a person's pace no longer clicks whatever moved into the
  field's place while the pointer was on its way, such as a button that a late
  banner pushed there. The pointer goes after a field, link or button that
  moved, also for an `Element`'s action, which failed with "target moved before
  input". A field that never stops is focused without a click. Hovering an
  element that is still sliding in no longer runs into the deadline, and
  a human click works on a target that drifts slowly.
- An upload to a page that empties its file input as soon as it has the files
  (`e.target.value = ''`), or replaces it (Dropzone.js, Uppy), succeeds. It ran
  into the deadline or failed with `target_stale` although the page had the
  files, so a retry uploaded them twice. The check now reads what the input held
  before the page's own handlers ran. It also wins over a page that submits its
  form at once, which failed now and then.
- `drag` on a locator or element no longer runs 10% past its end point and
  back. Carousels such as Swiper took the way back for the direction of the
  swipe and did not turn. The pointer now speeds up and slows into the end point.
  `Human::drag_by` is unchanged.
- `Element::bounding_box` and `center` of an element whose iframe was removed
  fail instead of measuring some node of the top document.
- `Element::bounding_box` and `center` are right for an element in an iframe
  whose parent is a cross-site iframe of the same site. They added the inner
  iframe's position twice. An element that fills a cross-site iframe up to its
  right or bottom edge, such as a card field, is measured instead of failing.
- Clicks, drags and measurements work in a cross-site iframe while the page's
  device scale is not the screen's (`Viewport::scaled`, or a page at scale 1 on
  a 2x screen). They failed with "Frame owner and viewport dimensions differ".
  Two cases still fail, because Chrome sends the input elsewhere: an iframe
  with another cross-site iframe between it and the page, and some iframes,
  such as one with rounded corners, which can be measured but not clicked.
- A fill of an `<input>` that formats its text (card "4242 4242 4242 4242",
  phone "(555) 123-4567", "1,500", a date, capitals) is verified instead of
  failing with `value_mismatch`. The receipt's `effect` is `value_change` then.
  A cut value, a changed digit, sign or decimal point, and any difference in a
  password still fail.
- A currency or percent sign that the page puts next to an amount (`$2,500.50`)
  counts as formatting too, and so does a country code that a telephone field
  (`type=tel` or `autocomplete=tel`) puts before the number. These fills
  failed with `value_mismatch` although the field was right.
- `fill("")` empties a field with an input mask: it presses Delete, where the
  empty insertion left a digit behind in Inputmask fields. A field that then
  shows its placeholder or an empty template, `(___) ___-____`, counts as empty.
- A fill that the page reformats is verified after 100 ms without another
  change instead of 750.
- `press_key`, `keyboard().press` and `Human::press_key` press the modifiers of a
  combination first and release them last. `Control+s` sent only the `s`, marked
  with Ctrl, so pages that follow which keys are down (Directus, `VueUse`'s
  `useMagicKeys`) ignored it while eoka reported success. A modifier the caller
  holds is left alone. The keys go out together, so a combination takes a round
  trip less than before.
- A code filled or typed into the first of four or more one-character boxes goes
  on in the box the page moves the focus to, if that is the next one and empty.
  It stopped after one character. A focus that moves anywhere else still stops
  the typing with `actionability_changed`.
- `Action::insert_text` types over the selected cell of a spreadsheet (AG Grid,
  Handsontable), whose first key opens the editor. It was refused with "No
  editable element has focus". It fails if that key opens no editor and changes
  nothing, and before any key if the cell says that it is read-only.
- An action or expectation no longer fails at once with `ambiguous_target` while
  a list item animates out beside the item that replaces it, as in Vue and
  Svelte lists. While an animation that will end runs on one of several matches
  or around it, eoka looks again for up to 2 s (and 0.5 s after it ends) and uses the match that stays.
  `ActionOptions::fail_fast` still fails at once.
- `Expectation::url` with a path (`/home`) no longer runs into the deadline. It
  is compared with the page's path and query, and with the fragment if it has
  one. Full URLs and `url_contains` match as before.
- `text:` in a list of custom elements (`<x-item>`) finds the item, not the
  `<div>` around the list, whose middle a click pressed: another item was chosen
  and the receipt said Ok. A text that several items show is now ambiguous there,
  as in any other list.
- `role:option` no longer matches the options of a `<select>` that is not
  rendered, which made those of the styled drop-down in its place (jQuery UI)
  ambiguous.
- Text locators no longer match the choices of a drop-down that it does not
  draw. `text:Rome` was visible while Rome was only a choice of a closed
  `<select>`, and a click on it pressed the middle of the drop-down. The chosen
  one still matches. The options of a list box match themselves, so
  `click("text:tag 151")` selects that tag, not the one in the middle of the
  list. To wait for a choice to load, use `Expectation::text_contains` on the
  `<select>`.
- Clicks and hovers reach a label in an SVG drawing that leaves the pointer to
  the shape it is written on, such as a node's name in Node-RED. They ran into
  the deadline as "covered by rect". Only a shape in the label's own group and
  painted below it counts.
- A click in a cross-site iframe that is changing size, such as a payment form
  that opens or grows, no longer fails at once with `precondition_failed`, and
  neither do `Element::bounding_box` and `Page::frame_point_to_viewport`. They
  measure again until the iframe's document has its new size, for up to 2 s.
- A click in a cross-site iframe that Chrome sends no pointer input, which
  happens rarely after a nested one has moved, no longer waits out its deadline.
  After half a second eoka has Chrome draw the page anew, once per action.
- `Browser::close` no longer loses what a page has just written to
  `localStorage` in a durable profile when Chrome's storage process is behind. It
  waits for that process, for at most 2 s, if a tab is open.
- Reads started together in a document that has just loaded no longer fail with
  "Execution context was destroyed".
- One image, frame or script that never finishes loading no longer makes every
  `wait_until(network_idle)` after an action run into its timeout. The wait
  ignores a load that was stuck before the action when nothing else on the page
  can still bring a result.
- Filling a contenteditable editor with several lines, or with text whose
  spaces Chrome writes as no-break ones, no longer fails with `value_mismatch`
  though the text is there. The check read `textContent`, which drops line
  breaks; it now also reads the editor line by line, as does
  `Expectation::value`. A fill of "ab" no longer counts as already done when
  the editor holds "a" and "b" on two lines.
- Filling a CodeMirror editor, such as a JupyterLab cell, with code of several
  lines works at a person's pace too. Enter indents the next line there, so
  typed code came out indented twice and the fill failed after about 10 s. It
  now goes in at once, as `Mode::Plain` does and as a person pastes it. Code
  that starts with a blank line works in both modes.
- `Expectation::network_idle` holds again after going back or forward to a page
  that Chrome kept: such a page sends no load events, so the wait ran into its
  deadline. Requests the page was left with still count. `replaceState`,
  `pushState` and fragment changes no longer restart the quiet period, so pages
  that update their URL all the time become idle too.
- Filling "7" into a part of a date or time field that then shows "07", as in
  React Aria and Streamlit, no longer fails with `value_mismatch`. An editable
  `spinbutton` is checked by its `aria-valuenow`.
- A click with `Expectation::DownloadStarted` accepts a download that starts in
  an iframe or new tab the page opens for it. The file arrived, but the click
  failed at its deadline.
- Sliders that hide their `<input type=range>` in the thumb they draw, as React
  Aria and Streamlit do, can be set. A `fill` said Ok but the page, which uses a
  value only after a key or a drag, never got it; it now goes next to the value
  and takes the last step with an arrow key. Clicks, hovers and drags go to the
  thumb instead of running into the deadline.
- `goto` and `Expectation::DocumentReady` no longer fail at the deadline on a
  page that calls `document.open()` and never closes the document. It counts as
  ready half a second after nothing it could still be waiting for is left.
- Popups and shared workers in a shared Chrome no longer sometimes start with
  the host's real GPU, languages and CPU count. Another client could resume one
  before its own client had set it up.
- A click, fill or key press right after `goto` is no longer lost on a page
  whose deferred, module or async scripts are still loading. eoka reported it
  as done, but a server-rendered app (React, Next.js, SvelteKit) never saw it. The
  first input to each document, in a frame too, now waits for the page's own
  scripts, at most 5 s and never into the last 3 s before the action's deadline
  (three quarters of a deadline under 4 s). `goto` and reads are as fast as before, and so is
  input to a page whose scripts have run.
- The first click on a new page is no longer lost, and reported as done, where
  Chrome's graphics process is slow to start, as in the first window on a busy
  machine. Chrome drops a press that comes before the page's first paint, so the
  first input to a document now waits for that too. With graphics held up for
  2.5 s, 20 of 80 first clicks were lost before and none of 80 now.
- Role locators find a control by the name Chrome's accessibility tree gives it.
  `role:button:Search` on `<button><img alt="Search"></button>` ran into the
  deadline; so did image links, icons with an `aria-label` and text that a style
  sheet adds. What a role locator found before is still found, and comes first.
  A control that is inert or behind an open modal dialog no longer makes the
  one in front ambiguous, and a `role` that is none (`role="xyz"`) no longer
  hides a button.
- The error for a new page that does not answer names another possible cause:
  a suspended client of the same Chrome, which stops every other client's new
  pages.
- A tab no longer keeps up to ~200 MB of response bodies in Chrome that
  nothing reads: the session behind `Expectation::network_idle` asks for
  events without body buffers. `RequestCapture` bodies are unaffected.
- Chrome no longer sends a string or an `ArrayBuffer` that a page uploads back
  over DevTools, at 2 to 7 times its size, to that same session. A 20 MB binary
  upload takes 0.06s instead of 2.2s, and one of 50 MB no longer closes the
  connection to Chrome. `RequestCapture` still reports bodies up to 64 KiB. The
  body of a classic form submission is still sent back.
- Drags move sliders. `drag`, `page.mouse()` and `Human::drag_by` returned `Ok`
  but did nothing on elements that use `setPointerCapture`, on
  `<input type=range>` and for selecting text, and ended the drags of libraries
  that check `event.which` (jQuery UI): their moves did not name the held
  button. Images, links and draggable elements still get plain mouse moves.
- Clicks on these ordinary targets no longer run into the deadline: a checkbox
  or radio button that the page hides behind a styled label (Bootstrap,
  Tailwind, W3Schools), which is clicked through the visible part of that label
  but never on a link in it; one that lies under its own label; a link that
  wraps over several lines; and a custom element filled by a button in its
  shadow root. The last two also work for hovers and double clicks, and a human
  fill or typing works in a field under its own label.
- Role, label and text locators find the controls of web components (Shoelace,
  Ionic) by the text the component shows in them, as in
  `<sl-button>Create</sl-button>`. They had no name, and clicking one that was
  found another way ran into the deadline as "covered by sl-button".
- A human `fill` of a slider, date or color input no longer waits for the input
  to be uncovered, as under the thumb of a Material UI slider. Its value is set
  by script, without the pointer.
- `drag` works with HTML drag and drop (`draggable="true"` with `dragstart` and
  `drop` listeners: boards, file lists, sortable lists). The page never got a
  `dragstart`, so an expectation ran into its 30 s timeout; such a drag now takes
  about 0.3 s. If the page did not accept the drop, the error says so. Other
  drags send the same input as before.
- Waits, reads and actions in an iframe no longer fail with "Frame not in this
  page" or "No frame for given id found" while the iframe moves to another
  process, as a cross-site frame does when it loads.
- `select` on a drop-down that is out of view, under another element (a styled
  stand-in, a fixed header) or in a hidden tab no longer runs into its 30s
  deadline. eoka scrolls to it first, and where a click still would not reach it,
  sets the value by script, as on macOS, without clicking what covers it.
- Selecting an option past a hidden one no longer picks a neighbour first, so
  the page no longer sees a `change` to a value nobody asked for. The same goes
  for an option more than five away in a list that changes as it opens; if the
  option disappears then, the action fails at once instead of emptying the
  selection.
- `select` no longer lets the page see the release of the Enter that picks the
  option. Chrome keeps a real one from the page. flatpickr took it for the end
  of typing a year, so choosing August moved the calendar to 1907.
- Headed, `window.print()` no longer freezes the tab until somebody answers the
  print preview. Printing is off in ephemeral profiles, also for a person at the
  window. A durable profile keeps its own settings, so there the preview still
  opens.
- Headless, a page that called `window.print()` gets its `afterprint` event and
  can still be saved with `Page.printToPDF`, which failed with "Page is already
  being printed". Ephemeral profiles only, as above.
- Headless on Linux, a link to another app (`tel:`, `sms:`, `zoommtg:`) no longer
  makes the tab lose every later click and key. Chrome asked whether to open the
  app, in a dialog nobody could answer; it now ignores such links, and the page
  sees the same events as for a link that opens its app without a question.
  macOS, Windows, headed windows and connected Chromes still ask.
- `select` waits for an option that is not in the drop-down yet, such as a state
  that loads once a country is chosen, for as long as an action waits for a
  target that matches nothing (`missing_target_ms`, 5s by default). It failed at
  once. A mistyped option therefore takes those 5s to fail, with the same error
  that lists the options; `ActionOptions::fail_fast()` still fails at once.
- `fill` sets an `<input type=color>` to a `#rrggbb` value. It failed with
  `unsupported_input`. Any other value fails with `invalid_input_value`.
- Text in a closed `<details>`, or under `content-visibility: hidden`, counts as
  hidden for `Expectation::hidden`, `visible` and `enabled`, `is_visible` and
  `Locator::state`. It counted as visible, so a wait for it to go never ended.
  `content-visibility: auto` content below the fold is still visible, and
  actions reach the same elements as before.
- Human typing that has to hurry to fit its deadline now adjusts as it goes, so
  a slow machine shortens its pauses instead of timing out with part of the
  text typed.
- `Expectation::network_idle` no longer times out because of a finished fetch
  whose body the page never reads, as with fire-and-forget telemetry. Chrome
  reports no end for one answered with `Cache-Control: no-store`; it now ends
  when `Content-Length` bytes have arrived. Without a reliable length (chunked,
  compressed over HTTP/2, service workers), or when the last bytes of a
  compressed body come apart from the rest, the wait is as before.
- Tabs that share a window (plain mode, a connected Chrome, or popups in stealth
  mode) can click, hover and drag at the same time. Each had to be shown to act,
  which hid the others, so several at once could hide one another until all
  timed out after 30s. They now take turns at the front. Nothing waits until a
  tab has been found hidden, and tabs in other windows never wait for it.
- A direct mouse-wheel event reports the buttons held at the time, as Chrome
  does for a wheel turned mid-drag.
- One crashed cross-site iframe no longer makes `Page::frames`, text searches
  and everything else that looks at all frames fail after 10s for as long as the
  page is open. The iframe is still listed, with an empty URL, and using it fails
  at once with `target_crashed` instead of after 10s with `unresponsive`.
- On a slow link to a remote Chrome, a page is no longer reported as
  `unresponsive` ("a script may be blocking it") because its answer waits behind
  more than about 10s of data still arriving, such as a large page or several
  screenshots. A page that is really frozen is reported as before, once the
  data ahead of its answer is in. The command's own deadline (30s by default)
  still applies.
- On a small or crowded machine, a page that runs a long script is no longer
  reported as `unresponsive` after 10s when it only lacks processor time: with a
  quarter of a core, that was 2.5s of work. The command waits on until the script
  has had about as much processor time as a full-speed machine gives it, at most
  to its own deadline (30s by default). With a processor to spare, an endless
  loop still fails after 10s. A frozen page fails then on any machine.
- A remote Chrome that stops answering without closing its connection (a lost
  route, a stopped container) no longer costs 10s or more per call. After 30s
  without a byte while a reply is owed, calls that only read or run script fail
  at once with `unresponsive`, naming the connection instead of the page. The
  connection and its pages are kept, and calls work again once the browser
  answers. Idle connections send nothing, and a Chrome eoka launched is not
  watched.
- A connection to a remote Chrome that died without a word (a laptop that slept,
  a new network, a VPN switch) is reported as lost, with `transport`, after
  about 70s of silence instead of about 16 minutes, so callers can connect
  again. eoka gives it up only if the same browser keeps answering
  `/json/version` at its address meanwhile; otherwise it waits as before.
- `Target.*` and session replies that carry no id are errors. They used to
  become an empty id that failed later, somewhere else.
- An empty `<li value="3">` no longer fails every text lookup on the page as an
  invalid locator.
- Windows: closing a browser no longer fails with "The process cannot access
  the file because it is being used by another process" when a Chrome process
  takes a moment to exit; removal of its private directory now waits for it.
- A frame read given up while Chrome was attaching to an iframe left that
  session attached.
- `Browser::fetch` and `BrowserContext::fetch` no longer keep a hidden tab
  (~11 MB) open for every site ever requested. Past the 16 sites used last,
  idle ones close: 335 MB instead of 1,219 MB after 100 sites. Cookies stay,
  and a return to a closed site costs the ~0.1 s of its first request again.
  Requests that go round up to 160 sites keep a tab for each after the second
  round; those past 16 close after 3 minutes unused.
- A download watch on a `BrowserContext` failed with "No target with given id
  found" when a page of that context closed at that moment, as a popup that
  only starts a download does.
- Clicks, hovers, drags and human fills on a target in an iframe that is below
  the fold, scrolled out of its container or under a fixed header scroll it into
  view, as they do for a target in the page itself. They failed at their
  deadline.
- A human click, hover or fill on a target more than 60 wheel notches away turns
  a few notches before it jumps there instead of all 60: about 1 s instead of
  4.4, and 7 instead of 28 over a 150 ms link. Nearer targets are scrolled to as
  before.

### Removed

- The launch flag `--disable-translate`, which Chrome no longer has, and the
  `navigator.cookieEnabled` evasion, which changed nothing on a supported
  Chrome.
- The explicit `Drop` impls of `RequestCapture` and `FrameResponseCapture`.
  Dropping either still stops it.

## [0.27.2] - 2026-12-15

### Fixed

- In a popup opened at `about:blank` and written by its opener, every
  `toString` of a function threw "Maximum call stack size exceeded" since
  0.27.1: the evasions run there more than once, and each copy's
  `Function.prototype.toString` handed the function to the next.
- Stealth: a popup ran the evasions up to four times in one window, stacking
  a replacement over each patch (its `toString` ran about 3x slower than the
  opener's). Chrome runs a popup's first document's init scripts twice, and
  every attach to a popup (`attach_page`, a click that follows its tab) ran
  them again in its live document. Now they run once.

### Documentation

- `examples/export.rs` signs in once, saves the session with
  `BrowserState`, then exports every page of a list to CSV.

## [0.27.1] - 2026-12-15

### Fixed

- Stealth: Nordstrom showed every stealth session on a Mac (home IP) its
  "unusual activity" page; plain Chrome passed. It flags eoka's replaced
  `navigator.languages`/`language` getters and WebGL `getParameter`, even
  where they return the native values. The languages getters are now
  replaced only when Chrome reports other languages, and a Mac identity on
  a Mac keeps the native `getParameter` (its Chrome reports the real GPU,
  headless too).
- Stealth: a same-origin frame's `Function.prototype.toString` printed eoka's
  patched functions from another frame (the page's `navigator.languages`
  getter, WebGL `getParameter`, `enumerateDevices`, `toString` itself) as
  `function () { [native code] }`, without the name Chrome prints. Each realm
  now asks the function's own realm, which knows its replacements.
- On macOS, Chrome launched by eoka no longer leaves a ~700 MB copy of its
  app bundle under `/private/var/folders/.../X/com.google.Chrome.code_sign_clone/`
  each time it is killed. Branded Chrome clones itself there at every launch
  and deletes the copy only on a normal quit; launches now disable that
  (`MacAppCodeSignClone`). Copies left by earlier runs stay until removed.
- A stealth client connected to a running Chrome (`Browser::connect(..)
  .stealth(..)`, which the eoka CLI and MCP use for their shared Chrome) no
  longer moves `Accept-Language`. Its user-agent override always named the
  languages, and any override that does puts the header right after
  `User-Agent` instead of last, an order no browser sends. Akamai checks it:
  Lowe's denied every search from such a session, headed or headless, on a
  home IP too, and REI most. eoka now reads the connected Chrome's own
  languages once (a background `about:blank` tab) and leaves the header to
  Chrome when they match.
- A stealth client connected to a Chrome that runs other languages than
  the identity's adopts that Chrome's languages, so `Accept-Language` stays
  last there too.
- Stealth client hints match Chrome's: `uaFullVersion` (and
  `Sec-CH-UA-Full-Version`) carry the full version instead of an empty
  string, and a Linux identity reports an empty `platformVersion`, as Chrome
  on Linux does, instead of the kernel version.
- A launch's runtime directory (`$TMPDIR/eoka-<16 hex>`, about 5 MB to
  hundreds of MB with the ephemeral profile's cache) was left behind for good
  when the owning process was killed or called `std::process::exit`. Each
  runtime directory now holds an owner lock, and the first launch of a process
  removes abandoned ones under the same root in the background.
- With an ephemeral profile, a download no `DownloadWatch` asked for (a link
  that turns out to be a file) went to the user's own Downloads folder; it now
  stays in the runtime directory and goes with it.
- On Linux, Chrome's crash dumps (about 150 KB to a few MB per crashed tab)
  piled up in `~/.config/<product>/Crash Reports`; launched Chrome now writes
  them to the runtime directory unless `BREAKPAD_DUMP_LOCATION` is set
  (macOS and Windows already keep them in the profile).
- The Linux patch cache (`~/.cache/eoka/patched-chrome`) pruned old entries
  only for the same Chrome path, so a Chrome updated into a new versioned
  directory left its previous patched copy forever; entries whose source
  executable no longer exists are now pruned.
- A click or hover on a control inside a shadow root of a cross-site iframe
  no longer times out with "pointer input does not reach the target's frame":
  eoka watched for the pointer at the document, where events name the shadow
  host instead of the control.

## [0.27.0] - 2026-12-14

### Documentation

- Rustdoc examples on `Browser`, `BrowserContext`, `BrowserConfig`, `Page`,
  `Page::find`, `Element`, `Eval`, `LocatorSpec`, `Locator::click`,
  `Expectation`, `ActionReceipt`, `Error`, `ErrorCode`, `Detail`,
  `RequestCapture`, `DownloadWatch`, `NativeRecording`, `BrowserSession`,
  `Fingerprint` and `HumanSpeed`; the crate front page has a task map and a
  feature table. `ActionCall` and `Page::act` document cancellation (what a
  dropped future leaves behind), and `Browser`, `Page`, `BrowserContext`,
  `BrowserPool` and `RequestCapture` document what Drop does.
- `examples/bestbuy_cart.rs` (a third-party site, with sleeps) is replaced by
  `examples/cart.rs`, the same flow against a local fixture with every step
  proven by an expectation; `examples/basic.rs` uses a `data:` URL instead of
  example.com. Broken intra-doc links are fixed and CI builds the docs with
  `-D warnings`.
- Every Rust snippet in the `docs/` guides compiles as a doctest
  (`tests/guide_snippets.md`, generated by `src/guides.rs`), and three that
  did not compile are fixed. Runnable examples on `Browser::launch`,
  `launch_with`, `new_context`, `BrowserPool`, `Locator`, `Page::locator`,
  `ActionCall`, `Error::receipt`, `Page::wait_until`, `Page::eval`
  and `Page::capture_requests`. `examples/basic.rs` and `smoke.rs` no longer
  sleep after navigation.

### Performance

- Each page eoka opens costs ~24 MiB less: launches disable Chrome's
  `WebUIOmniboxPopup`, which kept the address bar's dropdown preloaded as a
  WebUI renderer in every window (eoka gives every page its own window).
- `role:` and `label:` locators map each `<label>` to its control in one pass
  instead of reading `el.labels`, which Chrome answers by walking the whole
  document per element the first time and again after any DOM change
  (5,000 product cards: a `role:button:Add to cart` or `label:Search` lookup
  6.7 s to 0.15 s).
- `Locator::all` with 32 or more matches pins them with one `DOM.describeNode` of
  their common ancestor instead of one call per match (5,000 list items:
  218 ms to 90 ms). It falls back to a call per match when the matches sit
  deeper than 25 levels below that ancestor, the ancestor's subtree is far
  larger than the matches, or any path does not lead to the expected element.
- Sequential fill checks the input before each character with a small
  function that reads no layout, instead of the full actionability read.
- Each page's child-setup listener (and the shared-worker listener) receives
  only `Target.attachedToTarget`/`detachedFromTarget` events on their own
  unbounded route instead of every event of the browser, so they no longer
  wake per event or lag (and re-attach) under an event flood.
- Launches disable Chrome's `RenderDocument` feature, which gave every
  same-site navigation a new frame host and re-attached its document agents.
  A navigation costs ~30% less Chrome CPU (28 vs 41 ms) and a
  goto + fill + verified click ~25% less (58 vs 78 ms; one tab does 19 instead
  of 15 tasks/s, four tabs 39 instead of 32). Pages cannot observe it; CreepJS
  still reports 0% headless, 0% stealth and no lies. `examples/bench.rs`
  prints Chrome CPU per task.
- Chrome keeps one page per tab in its back/forward cache instead of six
  (`BackForwardCacheSize`). Each cached page held its renderer process, so a
  tab that browsed 8 script-heavy sites held 1,011 MiB; it now holds 521 MiB.
  Back one step is still restored from the cache.
- The network service runs in the browser process (`NetworkServiceInProcess2`;
  the `NetworkServiceInProcess` and `NetworkService` features eoka passed no
  longer exist): one process and about 15 MiB fewer per browser (10 browsers:
  1,370 to 1,205 MiB).
- A feature in `extra_args`' `--enable-features`/`--disable-features` replaces
  eoka's entry of the same name, so its parameters can be changed (for
  example `BackForwardCacheSize:cache_size/6/foreground_cache_size/6` restores
  Chrome's default cache).
- The bench's memory section adds one tab visiting 10 sites.

### Changed

- **Breaking:** in `Mode::Stealth`, the default, input is a person's unless an
  action says otherwise: clicks and hovers take a curved path with human press
  timing (0.3s to 1.5s more than a native click), and fills and typing click
  the field and type about four characters a second. `Mode::Plain` keeps
  machine speed. `Action::Click`/`Hover` take `pace: Option<Pace>` and
  `Action::Fill`/`Type` take `input_mode: Option<InputMode>`; `None` (what the
  constructors, the locator builders and a serialized action without the field
  give) is the page's default, and naming `Pace::Native` or
  `InputMode::Sequential` opts out. `Pace` and `InputMode` no longer implement
  `Default`. Evidence: on Amazon from a datacenter IP, a product click after a
  search typed at machine speed hit a bot checkpoint in 59 of 61 runs, after
  human typing in 2 of 61; human clicks alone, a click into the field, the same
  time on the page, or typing 2x faster did not help.
- Human typing (`InputMode::Human`) speeds up, down to machine speed, when the
  text cannot be typed at a person's pace before the action's deadline, instead
  of failing with `timeout` partway through.
- A human click whose wheel scroll leaves the target clipped by a nested
  scroller now falls back to `scrollIntoView` instead of timing out as
  "covered".
- `Page::fetch` runs in an eoka isolated world instead of the page's main
  world, so page scripts that wrap `fetch` neither see nor change it, and the
  page's service worker no longer answers it.
- Input no longer looks synthetic. `InputMode::Sequential` (the default for
  fill and type in `Mode::Plain`) presses a key per character (`keydown`,
  `keypress`, `keyup` around each input event) instead of inserting text with no key events.
  `InputMode::Human` fills and typing click the field to focus it and select
  its old text with Control/Command+A, instead of focusing it from a script.
  Human clicks, hovers, fills and typing bring an off-screen top-frame target
  into view with mouse wheel notches before falling back to
  `scrollIntoView`. Every pointer event lands on whole CSS pixels.
- Stealth launches close host-revealing gaps. A context proxy is refused
  on a launch that does not keep WebRTC behind proxies (`config.proxy`, or
  `--webrtc-ip-handling-policy=disable_non_proxied_udp` in `extra_args`):
  the policy is browser-wide, and pages sent STUN from the host past the
  context's proxy. `Timezone::Host`
  aligns with the proxy's IP behind a `config.proxy` without a country, and
  on a UTC host picks its US zone from the machine id instead of at random
  per launch; the host platform's reported GPU is likewise chosen once per
  machine. Headless screens get a work area with the platform's panel (and
  the window sits at its top), so `availHeight` no longer equals `height`.
  `new_page` drops the about:blank entry, so `history.length` is 1. A Linux
  launch warns once when the host's fonts look like a server's.
- Stealth patches no longer show up in error stacks. A page that throws
  through a patched method or getter (an illegal invocation, a rejected
  `enumerateDevices`, `toString` on a foreign receiver) saw extra
  `Object.apply` frames, and with `Error.stackTraceLimit = 1` saw only those;
  stacks, `Error.prepareStackTrace` call sites and limits now match plain
  Chrome. Patches also run on builtins cached before the page loads, so a
  page that hooks `Function.prototype.call`, `Reflect.apply` or `WeakMap`
  methods sees no calls from eoka.
- Breaking: the identity follows the Chrome that runs it. `Fingerprint`
  loses `hardware_concurrency` and `device_memory` (Chrome's own values are
  the host's, which is what a real install reports; the override made
  workers and pages disagree with the host), `keyboard_map_json` and
  `media_devices_json`; `random_user_agent()` is removed, and
  `Fingerprint::random` takes the Chrome version to claim. Client-hint
  brands use Chrome's own GREASE for that major instead of a fixed list.
  Persisted identities still load. `Stealth::user_agent` must be a desktop
  Chrome user agent (Android, Chrome OS, iOS or non-Chrome agents fail with
  `invalid_argument` instead of being claimed as Windows or Linux).
- Generated user agents name only Chrome's major version
  (`Chrome/156.0.0.0`), as Chrome's own reduced user agent does; they carried
  the full version, which no real Chrome sends, on plain launches too. The full
  version stays in the client hints. Stored identities move to the reduced
  form on their next launch. Made-up speech voices are new objects on each
  `getVoices()` call, as on Windows.
- Removed evasions that changed nothing on desktop Chrome or added a tell:
  the battery (`getBattery`) and Bluetooth patches, the keyboard layout map,
  and the `navigator.platform`, `maxTouchPoints` and `deviceMemory` getters
  (`Emulation.setUserAgentOverride` already sets the platform for pages;
  workers get a platform patch only when the claimed platform differs from
  the host's). Made-up speech voices and media devices are now instances of
  their real interfaces with no own properties, and pre-permission
  `enumerateDevices` lists at most one device per kind with empty ids and
  labels, as Chrome does.
- Breaking: text locators (`text:`, `has_text`) match the innermost rendered
  element holding the text, not its ancestors or hidden copies. A match
  inside a button or link resolves to that control; `<body onclick>` and
  `<html>` are never treated as controls, and elements hidden by
  `display`, `visibility` or `content-visibility` no longer count towards
  `nth` or strictness.
- Dropping an owned `Browser` without `close()` shuts Chrome down cleanly on
  Linux and macOS (it closes Chrome's `DevTools` pipe and waits up to 5s
  before killing it), so a durable profile keeps cookies set just before the
  drop. It used to kill Chrome at once and lose them.

- A stealth identity no longer claims a platform the host can contradict.
  `Browser::connect(..).stealth(..)` without a configured user agent used to
  pick a random Windows/macOS identity with a stale Chrome version (a Linux
  Chrome 158 was announced as Windows Chrome 139); it now takes the running
  Chrome's own user agent (`HeadlessChrome` read as `Chrome`). A launch whose
  Chrome version can't be read claims the host's platform instead of a random
  one, and so does `Fingerprint::resolve(None, ..)`. On a Mac host the
  client-hint architecture is the CPU's (an Intel Mac said `arm`), and the
  WebGL evasion reports a real Intel/AMD Mac GPU as is. Detectors measure the
  CPU (NaN payloads, float rounding), fonts and GPU, so a borrowed platform
  only adds contradictions; `Fingerprint::random` still exists for callers
  who want one.

- **Breaking:** `Page` drops 19 more methods that duplicated a locator, `act`,
  an `Expectation` or a config field (56 to 37 public methods). Element actions
  live on `Locator`: `page.click(x)` is `page.locator(x).click()`, and the
  same for `fill`, `hover`, `select` and `upload`. Finding too:
  `page.find(x)` is `page.locator(x).element()` (new; the first match, or the
  `nth` one, which `find` ignored), `page.exists(x)` is
  `page.locator(x).exists()` (new). Untargeted actions go through `act`:
  `page.act(Action::back())`, `forward()`, `reload()`,
  `Action::press_key(..)` and `Action::insert_text(..)`. `goto` stays.
  `wait_for_network_idle(idle, timeout)` is
  `wait_until(Expectation::network_idle(idle)).timeout(timeout)`; the new
  `Expectation::NetworkIdle { idle_ms }` (evidence `network_idle`) also works
  inside `all` and as an action's `.expect(..)`, counting quiet time from
  verification. `set_viewport` takes `Option<Viewport>` (`None` replaces
  `reset_viewport`; `Viewport::scaled` sets the device scale factor).
  `frame_point_for_input` is `frame_point_to_viewport(.., PointCheck::Input)`
  (`PointCheck::Geometry` keeps the old behaviour). `FrameInfo` gains
  `parent_id` (moved from `FrameSession`, now `session.info.parent_id`),
  which replaces `frame_ancestor_ids`. `frames()` now returns what
  `frame_sessions()` did (each `FrameSession` with `info: FrameInfo` and its
  session); `frame_sessions()` is gone. `ignore_cert_errors` is
  `BrowserConfig::ignore_cert_errors`. `debug_snapshot`, `PageState` and
  `BrowserConfig::debug_dir` are gone: read `url`, `title` and `screenshot`.
- **Breaking:** launch-only and conflicting stealth settings can no longer be
  written. `Stealth::patch_binary` moved to `LaunchOptions::patch_binary`
  (`Connect` has no launch options; a patched launch never borrows a running
  durable-profile Chrome, and now works with durable profiles).
  `Stealth::timezone: Option<String>` and `Stealth::geo_align` became one
  `timezone: Timezone` (`Host`, `Fixed(name)`, `GeoAligned`), and
  `GeoAligned` now also works on `Browser::connect`.
- **Breaking:** `Page::find_all(target)` is gone; `page.locator(target).all()`
  is the same call (pinned handles in document order).
- **Breaking:** `ActionOptions::wait_for_target` and
  `ActionDefaults::wait_for_target` (bool) are now `target: TargetWait`
  (`Wait`, the default, or `FailFast`); `fail_fast()` is unchanged. Serialized
  options keep the `wait_for_target` flag.
- **Breaking:** `Page::act(action)` takes one `Action` and returns the same
  `ActionCall` builder every action method returns; `Page::explore` is gone.
  `page.act(a, options)` becomes `page.act(a).options(options).strict()`,
  `page.explore(a, options)` becomes `page.act(a).options(options)`.
- **Breaking:** one cookie setter: `Page::set_cookies(impl IntoIterator<Item =
  SessionCookie>)` replaces `set_cookie` and `set_cookies_bulk`. An empty
  `domain` (`SessionCookie::new(name, value, "")`) scopes the cookie to the
  current page's URL, as `set_cookie(name, value, None, None)` did.
- **Breaking:** one fetch: `Page::fetch(&FetchRequest) -> FetchResponse` is
  the former bounded fetch (byte limit, binary bodies omitted), now with a
  `credentials` mode and a 1 MiB default limit. `fetch_many`,
  `fetch_bounded`, `BrowserFetchRequest`, `BrowserFetchResponse`,
  `BrowserFetchOutcome`, `BoundedFetchRequest` and `BoundedFetchResponse` are
  gone; join several `fetch` futures for a batch.
- **Breaking:** `Page::human()` is gone; build the low-level facade with
  `eoka::stealth::Human::new(&page)` (which now takes a `&Page`). Actions keep
  `.human()`.
- **Breaking:** `Browser::connect(..)` drops `.config(BrowserConfig)`, whose
  launch options were ignored, for setters that apply to a running Chrome:
  `.stealth(Stealth, Viewport)` (a connection is plain until then, and a
  plain one keeps each page's own viewport, so the viewport comes only with
  stealth), `.proxy_credentials(user, password)` (the proxy server was chosen
  when Chrome started), `.cdp_timeout(..)` and `.ignore_cert_errors()`.
- **Breaking:** `TextMatch { Contains, Exact }` replaces the `exact: bool` of
  `LocatorQuery::{Text, Role, Label}` and the `contains: bool` of
  `Expectation::{Url, Text}` (Rust field `matching`). The JSON wire form is
  unchanged (`exact`/`contains` booleans), so serialized actions and the
  JSON schemas read the same.
- **Breaking:** `Locator::content_quad()` replaces
  `Page::frame_element_content_quad(frame_id, selector, index)`
  (`page.locator(sel).in_frame(id).nth(i).content_quad()`), and
  `Frame::element(target)` (`Frame::Element(LocatorSpec)`) replaces
  `Frame::Selector(String)`, so frame elements take any locator, not only CSS.
  `FrameId` converts into `Frame`.
- **Breaking:** `cdp::Transport::connect(url, timeout, CommandFilter)`
  replaces `connect` + `connect_with_options(.., filter_cdp: bool)`;
  `DispatchObserver::before_dispatch` takes a `DispatchPhase`
  (`Preparation`/`Input`) instead of `preparation: bool`.
- **Breaking:** `Transport::send_to_session`, `send_to_session_with_dispatch`,
  `set_request_interception`, `install_request_route` and
  `remove_request_route` take a `&SessionId`; download `guid`s are a
  `DownloadId` (`DownloadWatch::cancel(&DownloadId)`).
- **Breaking:** `FetchRequest::redirect` and `credentials` are the
  `FetchRedirect` and `FetchCredentials` enums (same JSON strings).
  `ActionReceipt::download_guid` is an `Option<DownloadId>` and
  `LocatorQuery::Node { id }` a `NodeId` (both serialize as before).
- `with_retry`/`Error::is_retryable` never retry an error from a raw
  `Mouse`, `Keyboard` or `Human` input command, whose input may have landed.
- **Breaking:** `CdpProxyOptions { pass_through, runtime }` becomes
  `CdpProxyOptions { mode: ProxyMode }`: `ProxyMode::Stealth { runtime }`
  (default, `RuntimeMode::Emulate`) or `ProxyMode::PassThrough`, which had
  silently overridden `runtime`.
- Stealth identities agree with the host. Without a configured timezone the
  identity uses the host's own zone (`TZ` or `/etc/localtime`) when it names
  a region, else a random US zone; it used to pick from 12 zones worldwide
  (Tokyo, Moscow, Sao Paulo...) for an en-US browser on the same IP. The
  WebGL evasion reports a real GPU that fits the claimed platform as is and
  replaces only software rasterizers and mismatched GPUs, so the name no
  longer contradicts the GPU's limits, extensions and pixels; with the debug
  extension off, Chrome's `null` is returned instead of a spoofed name.
  `examples/population.rs` launches N fresh browsers and reports how their
  fingerprints spread (before this change, 20 sessions on one SwiftShader
  host claimed 6 GPUs and 11 timezones).

- `#[non_exhaustive]` on `ScreenshotFormat`, `ScreenshotExtent`,
  `NativeDownloadState`, `ActionDefaults` and `cdp::CdpEvent`.
  `ActionDefaults` gains `with_timeout(Duration)`, `fail_fast()` and
  `with_observer(..)` in place of struct literals.
- `DownloadWatch::has_opener_ancestor` takes `&TargetId`s;
  `BrowserSession::save`/`load` take any `AsRef<Path>`.
- The typed ids also convert into `String` by reference and compare with
  `String` and `&Id`.
- `examples/smoke.rs` serves its HTTP page from a loopback fixture instead of
  example.com.

- **Typed Chrome ids.** New `TargetId`, `FrameId`, `SessionId`, `RequestId`
  and `BrowserContextId` (newtypes over `String`) and `BackendNodeId` (over
  `i64`), so a target id passed where a frame id goes no longer compiles.
  Each serializes as the bare value (`#[serde(transparent)]`; JSON and JSON
  schemas are byte-identical), implements `Display`, `AsRef<str>`,
  `Borrow<str>`, `as_str()`/`into_string()`, `From<&str>`/`From<String>`,
  and compares with `str`/`&str`/`String`; there is no `Deref`. They replace
  plain strings in:
  - `TabInfo::id`, `Page::target_id()` and `ActionReceipt::target_id`/
    `destination_target_id` (`TargetId`); `Browser::attach_page`,
    `activate_tab` and `close_tab` take `&TargetId`;
  - `FrameInfo::id`, `FrameSession::parent_id`, `Frame::Id`,
    `LocatorSpec::frame_id`, `DownloadBeginning::frame_id` (`FrameId`);
    `LocatorSpec::in_frame`/`Locator::in_frame` take `impl Into<FrameId>`;
    `Page::frame_ancestor_ids` (now `Vec<FrameId>`),
    `frame_element_content_quad`, `frame_point_to_viewport`,
    `frame_point_for_input` and `capture_frame_responses` take `&FrameId`;
  - `CapturedRequest::request_id` (`RequestId`); `RequestCapture::get` and
    `response_body` take `&RequestId`;
  - `BrowserContext::id()` (`&BrowserContextId`);
  - `LocatorQuery::BackendNode::id` (`BackendNodeId`);
  - in `eoka::cdp`: `Session::session_id()`/`target_id()`,
    `CdpEvent::session_id`, `RequestPause::session_id` and `PageTarget::id`.
    The raw `Transport` methods keep taking `&str`.

  Migration: pass ids you got from eoka unchanged (`browser.close_tab(&tab.id)`,
  `browser.close_tab(page.target_id())`); wrap ids from elsewhere
  (`browser.attach_page(&TargetId::from(id))`, `Frame::Id(id.into())`,
  `LocatorQuery::BackendNode { id: id.into() }`); use `.as_str()` where a
  `&str` is needed and `.as_ref()` instead of `.as_deref()` on an
  `Option<TargetId>`; compare `tab.id == *page.target_id()`. Chrome gives a
  page's main frame its target's id; convert explicitly with
  `FrameId::from(target_id.as_str())`.
- `src/action/types.rs` is split into `locator_spec`, `expectation`,
  `action`, `options` and `tests` modules; public paths are unchanged.

- **A leaner `Page`: 93 public methods become 63**, with every capability
  kept. One way to wait, builders instead of method families, raw input
  behind `page.mouse()`/`page.keyboard()`, and no pace in a method name.
  - **One way to wait.** `Page::wait_until(Expectation)` returns a
    `WaitUntil` builder (`.timeout(Duration)`, default the page's action
    deadline, 30s); `wait_for_network_idle` stays. The `wait_for*` family
    and the `Page::wait` sleep are removed: wait for page state.
  - **Navigation builder.** `goto(url)` takes `.referrer(..)` and
    `.headers(..)` (new `ActionCall` switches; other actions refuse them when
    awaited).
  - **Screenshot builder.** `page.screenshot()` returns `Screenshot`:
    `.jpeg(q)`, `.format(..)`, `.quality(..)`, `.full_page()` and
    `.extent(ScreenshotExtent::{Viewport, FullPage, Clip(..)})`, one value so
    a crop and a full page cannot both be set. `ScreenshotOptions` is no
    longer public.
  - **Honest returns.** `Page::exists` returns `Result<bool>` (a miss is
    `Ok(false)`, a failure to look is an error); `Element::bounding_box`
    returns `Result<Option<BoundingBox>>` (`None` only when not rendered);
    `debug_snapshot` propagates every error instead of filling in "unknown".
  - **Locator strings.** `LocatorSpec::css` is strictly CSS. Reading a
    string as a one-line locator happens once, in `From<&str>`/`From<String>`:
    a prefixed string (`text:Log in`, `role:link`) is that locator unless it
    is `label:`/`text:` followed by a lowercase CSS pseudo-class or a
    pseudo-element and no space (`label:hover`, `text::before`), which stay
    CSS. The browser no longer retries an invalid CSS selector as a locator.
  - **Validated vocabulary.** `press_key`, `Keyboard::down`/`up` and
    `Action::PressKey` refuse an unknown key name or two non-modifier keys
    (`"Entr"`, `"Ctrl+A+B"`) with `invalid_argument` before dispatch; new
    named keys `Insert`, `CapsLock`, `ContextMenu`, `Pause`, `NumLock`,
    `ScrollLock`, `PrintScreen`, and the `ControlOrMeta` modifier (Cmd on
    macOS, Ctrl elsewhere). Role locators refuse a role no element can have
    (`role:buton`): WAI-ARIA 1.2/1.3 roles plus `doc-*` and `graphics-*`.
  - **Units at the edges.** `ActionOptions::with_timeout(Duration)` and
    `with_missing_target(Duration)` replace the `_ms` builders (the
    serialized `timeout_ms`/`missing_target_ms` fields are unchanged);
    `upload` takes any `AsRef<Path>` (a non-UTF-8 path fails when awaited);
    `PageState::screenshot` is a `PathBuf`.
  - Wire shapes of `Action`, `Expectation`, `ActionOptions` and receipts are
    unchanged.

  | 0.26 | 0.27 |
  |---|---|
  | `page.wait_for(sel, t)` | `page.wait_until(Expectation::visible(sel)).timeout(t)`, then `page.find(sel)` for a handle |
  | `page.wait_for_visible(sel, t)` | `page.wait_until(Expectation::visible(sel)).timeout(t)` |
  | `page.wait_for_hidden(sel, t)` | `page.wait_until(Expectation::hidden(sel)).timeout(t)` |
  | `page.wait_for_text(text, t)` | `page.wait_until(Expectation::visible(LocatorSpec::text(text))).timeout(t)` |
  | `page.wait_for_url_contains(part, t)` | `page.wait_until(Expectation::url_contains(part)).timeout(t)` |
  | `page.wait_for_expectation(&e, t)` | `page.wait_until(e).timeout(t)` |
  | `page.wait(d)` | wait on page state; `tokio::time::sleep(d)` if you must |
  | `page.with_retry(n, d, op)` | `eoka::with_retry(n, d, op)` |
  | `page.goto_with_referrer(url, r)` | `page.goto(url).referrer(r)` |
  | `page.goto_with_headers(url, h)` | `page.goto(url).headers(h)` |
  | `page.navigate_for_download(url, r)` | `page.goto(url).referrer(r).expect(Expectation::DownloadStarted)` |
  | `page.screenshot_jpeg(q)` | `page.screenshot().jpeg(q)` |
  | `page.screenshot_with_options(&o)` | `page.screenshot().format(..).quality(..).extent(..)` |
  | `ScreenshotOptions { full_page: true, .. }` / `clip: Some(c)` | `.full_page()` / `.extent(ScreenshotExtent::Clip(c))` |
  | `page.debug_state()` + `page.debug_screenshot(prefix)` | `page.debug_snapshot(prefix)` (`PageState` with `screenshot: PathBuf`) |
  | `page.click_shadow(sel)` | `page.locator(sel).click().human()` (locators reach closed shadow roots) |
  | `page.click_shadow_in_frame(frame, sel)` | `page.locator(LocatorSpec::css(sel).in_frame(frame)).click()` |
  | `page.click_shadow_with_timeout(f, sel, t)` | `page.locator(..).click().timeout(t)`; `ShadowClickReceipt` is gone (an `ActionReceipt` instead) |
  | `page.find_by_text(text)` | `page.find(LocatorSpec::text(text))` or `page.find("text:..")` |
  | `page.type_into(sel, text)` | `page.locator(sel).type_text(text)` |
  | `page.human_drag(sel, dx)` | `page.locator(sel).drag(dx, 0.0)` |
  | `element.human_drag_by(dx)` | `element.drag(dx, 0.0)` |
  | `page.click_at(x, y)` | `page.mouse().click(x, y)` |
  | `page.mouse_down/mouse_move/mouse_up(..)` | `page.mouse().down/move_to/up(..)` |
  | `page.key_down(k)` / `page.key_up(k)` | `page.keyboard().down(k)` / `.up(k)` |
  | `page.dispatch_key(k)` | `page.keyboard().press(k)` (runs while keys are held), or the `page.press_key(k)` action |
  | `page.select_all()` / `copy()` / `paste()` | `page.press_key("ControlOrMeta+A")` / `+C` / `+V` |
  | `page.accept_dialog(None)` / `accept_dialog(Some(t))` / `dismiss_dialog()` | `page.handle_dialog(DialogResponse::Accept / Prompt(t) / Dismiss)` |
  | `page.clear_extra_headers()` | `page.set_extra_headers(HashMap::new())` |
  | `page.get_response_body(id)` | `capture.response_body(id)` on any `RequestCapture` of the page |
  | `page.exists(t).await` (`bool`) | `page.exists(t).await?` |
  | `element.bounding_box().await` (`Option`) | `element.bounding_box().await?` |
  | `options.with_timeout_ms(ms)` | `options.with_timeout(Duration::from_millis(ms))` |
  | `options.with_missing_target_ms(ms)` | `options.with_missing_target(Duration::from_millis(ms))` |
  | `options.with_wait_for_target(false)` | `options.fail_fast()` |
  | `LocatorSpec::css("text:Save")` meaning text | `LocatorSpec::from("text:Save")` or `LocatorSpec::text("Save")` |
- **Default features.** Binary patching (`patcher`), the CDP proxy
  (`cdp-proxy`) and native recording (`recording`) are default-on cargo
  features; `default-features = false` drops them and their API
  (`stealth::ChromePatcher`, `Browser::serve_cdp`, `cdp::{CdpProxy,
  CdpProxyOptions, RuntimeMode}`, `Page::start_recording`, `NativeRecording`,
  `NativeRecordingOptions`, `RecordingChunk`) and the `aho-corasick` and
  `memmap2` dependencies. Without `patcher`, a launch with
  `LaunchOptions::patch_binary = true` fails with a `launch` error. CI builds and
  lints `--no-default-features`.
- **`#[non_exhaustive]`** on `CapturedRequest`, `ResponseBody`,
  `RequestCaptureOptions`, `RequestCaptureStats`, `DownloadBeginning`,
  `DownloadProgress`, `DownloadEvent`, `SessionCookie`, `CookiePartitionKey`,
  `BrowserSession`, `BrowserState`, `TabInfo`, `FrameInfo`, `PageState`,
  `ShadowClickReceipt`, `MouseButton`, `Frame`, `ControlState`,
  `BrowserFetchRequest`, `BrowserFetchResponse`, `BrowserFetchOutcome`,
  `BoundedFetchRequest`, `BoundedFetchResponse`,
  `FrameResponseCaptureOptions`, `CaptureBodyError`, `CapturedFrameResponse`,
  `FrameResponseCaptureReport`, `NativeRecordingOptions`, `RecordingChunk`,
  `HumanSpeed`, `cdp::PageTarget` and `stealth::{SpeechVoice,
  MediaDevicesSpec}`. Build them with the new `SessionCookie::new(name,
  value, domain)`, `CookiePartitionKey::new(site)`,
  `RequestCaptureOptions::max_requests(n)`, `RecordingChunk::new(data, eof)`,
  or `Default` (now also on `BrowserSession` and `BrowserState`) and field
  assignment; match the enums with a `_` arm.
- **`eoka::stealth` is smaller.** `stealth::evasions` and its script
  constants are private; `build_evasion_script` and
  `build_evasion_script_for` remain.
- The crate root's `pub use` block is one list grouped by task.
- **Hung and closed tabs have their own error codes.** A command on a tab that
  was closed underneath eoka (Chrome's `-32001` "Session with given id not
  found") is `ErrorCode::TargetClosed` (`target_closed`, not retryable)
  instead of `cdp_error`; `Detail::Cdp` and `Error::cdp_context` still carry
  the method and code. A command that outlives `cdp_timeout` on a live
  connection is the new `ErrorCode::Unresponsive` (`unresponsive`) instead of
  `transport`, so `transport` now always means the connection is gone.
- **A hung tab fails in about 10s, not 30s.** A command the page's renderer
  answers that has waited 5s triggers a liveness probe (a `Runtime.evaluate`
  of a constant, running no page code); if the page does not answer that
  within 5s either (a script that never yields, an open `alert()`, a frozen
  Chrome), the command fails with `unresponsive`. A page that answers the
  probe keeps waiting up to `cdp_timeout`. Browser-side commands (navigation,
  `Target`, cookies) are never probed.

- **One action builder.** Every action method on `Page`, `Locator` and
  `Element` returns `ActionCall`, awaited for an `ActionReceipt`:
  `page.locator("role:button:Log in").click().human().expect(Expectation::visible("#home")).timeout(Duration::from_secs(10)).await?`.
  - `ActionCall::expecting` is now `expect`; new `human()` (person-like
    pointer or typing, refused for actions without one), `strict()`
    (require an expectation, as `Page::act` does) and `options(..)`.
  - `Locator::click`, `fill`, `select`, `hover`, `type_text`, `focus`,
    `submit`, `scroll_into_view`, `upload` and `double_click` no longer take
    `ActionOptions`; chain `.expect(..)`, `.timeout(..)` or `.options(..)`
    (plus `.strict()` to keep the old expectation requirement). New
    `Locator::select_by_label` and `Locator::drag`.
  - `Page::fill`, `select`, `hover`, `upload`, `goto`, `goto_with_headers`,
    `goto_with_referrer`, `reload`, `back` and `forward`, and `Element::focus`
    and `scroll_into_view`, return the builder (and so the receipt) instead of
    `Result<()>`.
  - `Page::select` takes any number of values; `select_multiple` and
    `select_by_text` are gone (`locator(..).select_by_label(..)`).
    `upload_file`/`upload_files` are one `Page::upload(target, files)`.
    `Element::human_click()` is `click().human()`.
- **One locator entry.** `Page::locator`, `find`, `find_all`, `exists` and the
  page action methods take `impl Into<LocatorSpec>`: a `LocatorSpec`, or a
  selector string (CSS, or a one-line locator such as `text:Save` when it is
  not valid CSS). `locator_text`, `locator_role`, `locator_role_named`,
  `locator_label` and `locator_spec` are removed.
- **Expectation constructors**: `Expectation::visible`, `hidden`, `focused`,
  `enabled`, `disabled`, `url`, `url_contains`, `text`, `text_contains`,
  `value`, `checked`, `selected` and `all`, taking selector strings.
- **A smaller `Action` enum** (13 kinds), with public constructors
  (`Action::click`, `double_click`, `hover`, `fill`, `type_text`,
  `insert_text`, `select`, `press_key`, `navigate`, `reload`, `back`,
  `forward`):
  - `Back`, `Forward` and `Reload` are `History { delta }` (-1, 1, 0).
  - `SelectOption` and `SelectText` are `Select { values, by }` with
    `OptionMatch::{Value, Label, ValueOrLabel}`; every value must match
    exactly one enabled option.
  - `InsertText` is `Type { target: None, .. }`, which now honours
    `input_mode`.
  - `NavigateWithHeaders` is `Navigate { headers, .. }` (with a referrer too).
  - `Click { human, double }` is `Click { pace: Pace, count: ClickCount }`,
    and `Hover { human }` is `Hover { pace }`.
  - Serialized actions leave default fields out. JSON and YAML written for
    0.26 (the old kinds, `human`, `double`) still deserialize.
  - Receipts still name a history move of -1, 1 or 0 `back`, `forward` or
    `reload`; a select receipt says `select` (was `select_option` or
    `select_text`), and typing into the focused control says `type` (was
    `insert_text`). `ActionKind` has no `SelectOption`, `SelectText` or
    `InsertText`; those older names deserialize as `Select` and `Type`.
- `StealthConfig` is split into `BrowserConfig`, whose fields say what they
  act on, so a plain session cannot carry fingerprint settings:
  - `mode: Mode` is `Mode::Stealth(Stealth)` (the default) or `Mode::Plain`.
    `Stealth` holds the identity settings (`fingerprint_spoofing`,
    `fingerprint_noise`, `user_agent`, `timezone`, `geo_align`,
    `patch_binary`); `config.stealth()` / `stealth_mut()` reach them.
  - `launch: LaunchOptions` holds `headless`, `chrome_path`, `runtime_dir`,
    `sandbox`, `extra_args` and `profile`. Paths are `PathBuf`.
  - `profile: Profile` replaces `user_data_dir` and `profile_dir`:
    `Profile::Ephemeral` (default) or `Profile::Durable { user_data_dir,
    profile }` (`Profile::durable(dir)`).
  - `viewport: Viewport` replaces `viewport_width`, `viewport_height` and
    `device_scale_factor`.
  - `proxy`, `cdp_timeout`, `ignore_cert_errors` and `debug_dir` (now a
    `PathBuf`) stay at the top. `StealthConfig::live()` is
    `BrowserConfig::plain()`; `minimal()` is gone (set
    `fingerprint_spoofing = false` and `launch.headless = false`).
- Seven `Browser` constructors become three. `Browser::launch()` and
  `Browser::launch_with(|config| ..)` return a `Launch`, and
  `Browser::connect(endpoint)` a `Connect`; both run when awaited and take a
  whole config with `.config(..)`. `connect` takes an `Endpoint`: a port
  (`Browser::connect(9222)`, HTTP discovery) or a WebSocket URL.

  | 0.26 | 0.27 |
  |---|---|
  | `Browser::launch_with_config(c)` | `Browser::launch().config(c)` |
  | `Browser::connect(url)` | `Browser::connect(url)` |
  | `Browser::connect_with_config(url, c)` | `Browser::connect(url).config(c)` |
  | `Browser::connect_port(port)` | `Browser::connect(port)` |
  | `Browser::connect_port_with_config(port, c)` | `Browser::connect(port).config(c)` |
- `stealth::build_evasion_script` and `build_evasion_script_for` take a
  `&Stealth` instead of the whole config.
- **Typed receipts.** `ActionReceipt::action` is an `ActionKind`,
  `verification` an `Evidence` and `effect` a `ClickEffect` (new enums with
  `as_str` and `Display`), instead of strings. `started_at_ms`,
  `finished_at_ms` and `elapsed_ms` become `started_at`/`finished_at`
  (`SystemTime`) and `elapsed` (`Duration`). The JSON form is unchanged: the
  same `snake_case` strings and `_ms` fields. `Action::kind()` returns
  `ActionKind`. `ActionReceipt::new` is crate-private.
- **One discriminant in `Error`.** `Error::code()` is derived from
  `Error::detail()` (`Detail::code()`), so they cannot disagree. `Detail::None`
  becomes `Detail::Code(ErrorCode)`, `Detail::Element` splits into
  `ElementNotFound` and `ElementNotVisible`, and `Detail::Action` carries its
  `code`.
- **Page JavaScript exceptions are `javascript_error`** (`ErrorCode::JavaScript`,
  `Detail::JavaScript { line, column }`), no longer `cdp_error`, which now means
  a protocol failure or an eoka invariant. `cdp_context()` is `None` for them.
  They stay retryable, and inside an action map to `action_failed` as before.
- **`Error` has no public constructors** besides `From<io::Error>` and
  `From<serde_json::Error>`: `coded`, `cdp`, `cdp_msg`, `timeout`, `launch`,
  `transport`, `transport_io`, `element_not_found`, `element_not_visible`,
  `invalid_url`, `value_mismatch`, `too_large`, `retry_exhausted`, `action`,
  `chrome_not_found`, `patching` and `javascript_exception` are crate-private.
  Crates built on eoka wrap `eoka::Error` in their own error type. Tests that
  need eoka errors or receipts can enable the unsupported, hidden `test-util`
  feature (`eoka::testing`).
- `DispatchObserver::before_dispatch` returns `ObserverFuture`, whose error is
  any `Box<dyn std::error::Error + Send + Sync>`; the action fails with a
  `transport` error ("dispatch observer refused") whose `source()` is it.
- `RecordingError` is gone: native recording returns `Error`, with codes
  `unsupported`, `precondition_failed`, `busy` (already active),
  `invalid_argument` (options), `invalid_state` and `cleanup_uncertain`.
  `thiserror` is no longer a dependency.

### Fixed

- A tab whose renderer crashed no longer gets stuck once Chrome disposes of
  the dead renderer process (an `Inspector.detached` "Render process gone.",
  which another tab embedding the crashed tab's site brings about). Before,
  eoka dropped the tab's crashed state: reads failed with `target_closed` and
  every `goto` hung 10s and failed `unresponsive`, so the tab could never
  recover. It now stays `target_crashed` and `goto`/`reload` recover it.
- A click (or a human fill's click) into a cross-site iframe that just
  loaded no longer gets lost. For a moment after such a frame loads, Chrome
  still sends input at its box to the parent page; the press now waits
  until a pointer move has reached the target, moving again until one does
  (about 1 in 70 clicks was dropped, none in 800 after).
- `BrowserPool`'s docs no longer claim each browser has its own
  fingerprint: each has a fresh profile and its own canvas and audio noise,
  but the same user agent, screen and GPU.
- The "Chrome will not run its sandbox as root" launch error names
  `EOKA_NO_SANDBOX=1` as well as `config.launch.sandbox = false`.
- A fill that a date, time, datetime-local, month, week or range input cannot
  hold names the format the input takes (`type=date takes YYYY-MM-DD`).
- `role:textbox` matches date, time, datetime-local, month and week inputs,
  so a recorded `role:textbox:Start date` step replays without its fallback.
- An action that times out because its target is covered names what covers
  it (`... target covered by div#onetrust-banner-sdk.otFloatingRounded
  (css:a.product)`), so an agent knows which banner or modal to dismiss. A
  target the page cannot scroll into view (a modal locking the page's
  scroll) is reported as `target outside the viewport`, not `covered`, and a
  deadline that lands in the frame wait between checks keeps that reason.
- The stability check before a click waits at most a second for an
  animation frame. Real pages (Tripadvisor, Walmart, SoundCloud) sometimes
  drew no frame on a visible tab for the whole action deadline, so the click
  timed out "waiting for an animation frame".

- A page that reloads or navigates while a human-paced click or fill is
  moving to or clicking its field (a bot sensor reloading on first input, as
  Lowe's does) fails with `target_stale` ("the target's document was
  replaced during input") instead of a raw `Cannot find context with
  specified id` CDP error.
- `goto(url).expect(..)` and a reload check the expectation only on the new
  document. Moving between pages of one template (`?page=2`, the next
  article) with `Expectation::visible("h1")` was refused with
  `expectation_already_satisfied` because the old page had an `h1` too. A
  URL with a `#fragment`, which may only scroll the page, is still checked
  first.
- A locator scoped to an `iframe` or `frame`
  (`page.locator("#checkout").locator("role:button:Pay")`, or
  `Element::locator` on one) searches the document the frame shows,
  out-of-process frames included (one still moving to its own process counts
  as not loaded yet); it matched nothing.
- `fetch` failures that Chrome reports only as "Failed to fetch" say what
  can cause them, and a cross-origin request with the default
  `FetchCredentials::Include` suggests same-origin credentials, which public
  APIs answering `Access-Control-Allow-Origin: *` need.
- `fill` and `type_text` on a `<select>`, a checkbox, a radio button or a
  file input fail at once with `unsupported_input` and say what to use
  (`select`, a click, `upload`); a `<select>` waited out the whole action
  deadline as "readonly or not editable".
- `goto` refuses a URL without a scheme (`/next`, `example.com/a`,
  `127.0.0.1:8080/`, `localhost:8080/`) with `invalid_argument` before
  anything is sent; Chrome refused it mid-action, reported as
  `action_failed` (or, for `localhost:`, `navigation_aborted`).
- `Page::eval` of `NaN`, `Infinity`, a `BigInt` or `undefined` fails with
  `serialization` naming the value (it was `cdp_error` "No value returned
  from evaluate"); `-0` decodes as `0`. A strict JSON result (`Eval::json`,
  `eval_fn`) holding `undefined`, a cycle, a class instance or a hole fails
  with `serialization` naming it; it was `javascript_error` carrying eoka's
  own stack trace.
- A `javascript_error` message listed the stack frames of the evaluated
  source and eoka's own wrappers (`at eval (eval at <anonymous> ...)`); it
  keeps only frames in the page's scripts.
- `select` that matched no option said only "select label must match exactly
  one enabled option"; it names the label or value it looked for and lists
  the enabled options, and says when two options share the label. On an
  element that is not a `<select>` it fails with `unsupported_input`.
- `focus` on an element that cannot take focus (a `<p>` without a
  `tabindex`) waited out the action deadline and failed as `action_timeout`;
  it fails at once with `unsupported_input`.
- `goto` refuses a `javascript:` URL, which ran script in the current page
  (an `alert` left the tab blocked) and reported `navigation_aborted`, and a
  URL over Chrome's 2 MiB limit, which aborted. Both are `invalid_argument`.
- `Page::set_extra_headers`, navigation headers and `Page::set_user_agent`
  refuse a header name that is not an HTTP token or a value with a line
  break as `invalid_argument`; Chrome's refusal came back as a retryable
  `cdp_error`.
- `Browser::close_tab`, `activate_tab` and `attach_page` for a tab that was
  closed (or an id that never named one) failed as a retryable `cdp_error`;
  they fail as `target_closed` naming the id.
- A `url_contains` or `text_contains` expectation with blank text held at
  once (everything contains ""), so it proved nothing; it is refused as
  `invalid_expectation`.
- `Expectation::checked` and `Element::is_checked` read `aria-checked` on custom checkboxes and switches; a click on one never verified. `Element::is_enabled` counts a disabled fieldset, `aria-disabled` and `inert`, as `Expectation::enabled` already did. `Element::value` of a contenteditable editor is its text, as `Expectation::value` reads it; it was empty.
- `fetch` reported a body exactly `max_bytes` long as truncated.
- `Page::set_cookies` dropped a cookie silently when its `same_site` was not
  spelled `Strict`/`Lax`/`None` exactly (`"lax"` stored no policy) or was
  `None` without `secure` (Chrome refuses it). The case is now normalized; an
  unknown value or an insecure `None` fails with `invalid_argument`.
- `Proxy::parse` reads `host:port:user:pass` whose password holds `@`; it
  took everything before the `@` as credentials and failed on the port.
- The one-line locator `id:` without a value is refused (it matched elements
  with an empty `id`), and `id: name` ignores the spaces around the name.
- Stealth: `select` of one value picks it from the open popup with the
  keyboard (not on macOS, whose native menu dispatched keys can't reach), so
  the page gets trusted `input` and `change` events. It fired synthetic,
  untrusted ones.
- Human pointer paths go out on schedule, about every 8ms, without waiting
  for Chrome to answer each move. Chrome answers a move only after drawing a
  frame, so moves ran at 60 Hz and `getCoalescedEvents()` was always 1; a
  real mouse reports faster than frames and some moves coalesce.
- Human pointer paths never end with a move into the pixel the move before
  reached. Chrome 156 rounds a fractional position and 158 truncates it, so
  a fractional end could be reported as a `mousemove` without movement.
- Stealth: `Accept-Language` comes from Chrome itself (`--accept-lang` at
  launch), so it is the last request header as in a real browser. The
  per-page CDP override put it right after `User-Agent` on every request; it
  is now sent only for a context whose languages differ from the launch's.
- Stealth: dispatched Shift, Control, Alt and Meta keys report
  `KeyboardEvent.location` 1 (left), as hardware keyboards do; they reported
  0, which no keyboard produces for `ShiftLeft`. Keypad keys report 3.
- Stealth: the readiness check after each action, the editable-focus check
  of `type_text`, and `Page::title`, `content` and `text` read the page in
  eoka's isolated world. A page that wrapped the `document.readyState` or
  `innerText` getters saw eoka read them from an `<anonymous>` caller.
- Stealth client hints match a real desktop Chrome: `formFactors` is
  `["Desktop"]` (it was empty, which no desktop Chrome reports), and a macOS
  identity on a Mac reports the Mac's own release as `platformVersion` (it
  was a random 13-15 release on any macOS, e.g. 14.4.1 on macOS 27). Found
  against DataDome, which reads both.
- `.expect(Expectation::DownloadStarted)` on a click or `goto` timed out
  once a `DownloadWatch` had stopped: it waited only for
  `Browser.downloadWillBegin`, which Chrome stops sending when download
  events are turned off. It now also takes the page's own
  `Page.downloadWillBegin`.
- `{:?}` of an `Error`, which `fn main() -> eoka::Result<()>` prints, is its
  message and code instead of a derived dump of the receipt that started
  `Error { message: "", ...`; `{:#?}` keeps the whole structure.
- An `ambiguous_target` error names the locator and how many elements it
  matched (`css:.product a matched 10 elements; pick one with .first() or
  .nth(i)`).
- A navigation that waits on a slow server no longer locks the tab. Chrome
  holds every renderer-side command until a navigation commits, so after a
  `goto` timed out (or its future was dropped) every later `eval`, locator and
  `goto` on that tab failed `unresponsive` until the server answered. Such a
  `goto` now stops its navigation (`Page.stopLoading`), a new `goto` replaces
  a navigation still pending (one a click started, say) instead of waiting
  behind it, and an `unresponsive` error during a pending navigation names its
  URL instead of suggesting a blocking script. A `goto` deadline now reads
  "exceeded during navigation", not "during preparation".
- Text locators and `Expectation::text` match across Unicode normalization
  (`text:Café` finds `Cafe` plus a combining accent) and ignore soft hyphens
  and zero-width spaces (`text:Checkout` finds `Check&#x200B;out`).
- A blank text, label or placeholder query (`text:`, `LocatorSpec::text(" ")`)
  fails with `invalid_argument` instead of matching every element, so an
  empty template value can no longer click the first button on the page.
- Input that navigates the page mid-action (a field that submits on its third
  character) fails with `target_stale` ("the target's document was replaced")
  instead of `action_failed` with Chrome's "Cannot find context" text.
- `watch_downloads` on Windows gives Chrome the download directory without
  the `\\?\` prefix that `canonicalize` adds, which Chrome does not accept.
- A stealth `Browser::connect` gives popups and shared workers of its
  contexts their identity, as a launch does. A browser only resumes targets
  in contexts another client created (that client sets them up), and a
  context is disposed when the connection that created it closes, so a
  killed client leaves none behind.
- Canvas noise (`fingerprint_noise`) depends on the pixel's position, not on
  the `getImageData` rectangle, so reading a pixel through two rectangles
  returns the same value.
- `ProxyPool::with_cooldown(Duration::MAX)` no longer panics on the first
  failure; the proxy stays benched.
- An action whose input opens a JavaScript dialog (`alert`, `confirm`,
  `prompt`, `beforeunload`) no longer hangs until its deadline and fails
  `unresponsive`. It ends as soon as the dialog opens and leaves it open: a
  click, typing, key press, submit or drag without an expectation returns
  `OutcomeUnknown` with the new `ActionReceipt::dialog` set; other actions
  (an expectation, fill, `goto`) fail with the new `ErrorCode::DialogOpen`.
  An action started while a dialog is open fails at once with `dialog_open`,
  sending nothing. A click's mouse release counts as done once sent, so
  cleanup never sends it twice; a key held behind a dialog is released once
  the dialog is answered.
- Popups (`window.open`, `target=_blank` links) now get their opener's
  identity: they were never set up, so they ran without the evasion script
  and reported the host's `navigator.languages` and CPU count (a
  `target=_blank` tab also the host timezone) beside a page claiming another.
  Each is set up before it starts, with its context's timezone, languages,
  geolocation and proxy credentials, and its iframes and workers too.
- `Browser::attach_page` gives a page its `BrowserContext`'s identity and
  proxy credentials instead of the browser's; on a context page with another
  timezone or locale it failed ("Timezone override is already in effect"),
  and a context's proxy could be answered with the browser's credentials.
  Pages a `serve_cdp` client attaches get their context's identity as well.
- A `new_context()` future dropped before it finished (a caller's timeout
  during the proxy geo lookup) disposes of the context it created instead of
  leaving it open in Chrome.
- A pointer action (click, hover, drag) on a tab a popup or new tab hid
  switches back to that tab first, as a user would. A hidden tab renders no
  frames, so the action used to wait out its deadline and fail with
  `unresponsive`.
- `BrowserPool` no longer launches one browser too many when an `acquire`
  races a refill finishing, and a refill finishing during `close` is closed
  rather than left in the pool.
- `Page::url`, `Page::frames` and `Expectation::url`/`url_contains` include
  the URL fragment: Chrome's frame URL leaves it out, so a hash-routed app's
  `url_contains("#/dashboard")` never held and `url()` dropped the route.
- `fill` and `type_text` reach controls inside closed shadow roots: the
  per-character focus check read `host.shadowRoot`, which is `null` for a
  closed root, and stalled until the deadline. `Expectation::focused` sees
  them too.
- `fill`/`type_text` insert one line break for `"\r\n"` (and a lone `"\r"`):
  a textarea received two, and `fill` then failed with `value_mismatch`.
- A click on a fragment link (`href="#section"`) reports
  `same_document_navigation` and settles early, instead of `navigation`
  after the full 250ms window.
- Text locators and `Expectation::text`/`text_contains` read each run of
  whitespace as one space, so `text:Sign In` finds `Sign&nbsp;In` and
  `<p>Saved<br>just now</p>` has the text `Saved just now`.

- CDP proxy: a viewport a client sets (Playwright's `set_viewport_size`,
  Puppeteer's `setViewport`) no longer reverts to eoka's after a cross-site
  navigation while screenshots stayed cropped to the client's size. Chrome
  keeps metrics per session and re-applies each session's when a navigation
  swaps the frame host, and eoka's own session on the page kept its
  configured viewport; it now takes the client's metrics, and eoka's own
  again when the client clears them.
- CDP proxy (`RuntimeMode::Emulate`): Playwright's `page.evaluate()` on a new
  blank tab no longer hangs. The emulated `Runtime.executionContextCreated`
  could reach the client before its own `Page.getFrameTree` reply, and
  Playwright drops a context for a frame it does not know yet; the proxy now
  announces a session's contexts only after the client has the replies to its
  earlier commands on that session, as Chrome orders them.
- Human pointer moves of under half a pixel that cross into the next pixel
  now move there; they sent nothing, so the pointer stayed one pixel short
  (and `a_motion_moves_whole_pixels_and_never_repeats_a_position` failed now
  and then).
- macOS: a held modifier (`key_down("Shift")`, a typed capital with
  `InputMode::Human` or `page.human()`) no longer navigates the tab to
  `chrome://settings/help`. Key events carried Windows virtual-key codes as
  macOS native key codes; macOS now gets none.
- macOS: Cmd shortcuts work. Chrome runs shortcuts such as Cmd+A only for
  native keyboard input, so `select_all`, copy, cut, paste, undo, redo and the
  Cmd/Option arrow and Backspace movements now carry their editing command.
- macOS and Windows headless report a screen that contains the window
  (1920x1200 by default) instead of a fixed 800x600 screen smaller than the
  1920x1167 window. `--ozone-override-screen-size` only acts on Linux; the
  others get `--screen-info`.
- Windows: Chrome exits when its owner is killed. Every spawned Chrome joins
  a job object that closes with the owning process (the Unix pipe tether has
  no Windows equivalent in `std::process`).
- Windows: a stealth launch no longer waits 30 seconds. `chrome.exe
  --version` starts the browser instead of printing a version, so every launch
  ran that probe until its deadline and then had no version for the user
  agent. Windows reads the version from the `a.b.c.d` directory beside
  `chrome.exe`.
- Windows: the `serve_cdp` access token comes from the system CSPRNG
  (`BCryptGenRandom`) instead of a hash of the time.
- `find_chrome` finds per-user installs: `%LOCALAPPDATA%` on Windows (the
  default for installs without admin rights) and `~/Applications` on macOS,
  and reads `ProgramFiles` instead of assuming `C:`.
- `NativeRecording::wait_for_failure` no longer waits forever once the
  recording is closed or cancelled: it returns an `invalid_state` error.
- Pages opened side by side in one browser all render. `new_page` and
  `new_blank_page` open each page in its own window (a user's browser
  connected in `Mode::Plain` still gets tabs): a background tab renders no
  animation frames, so a click or fill on any page but the front one waited
  out its deadline. Parallel tabs went from 2 tasks/s with timeouts to
  31-39 tasks/s on 4 cores (`examples/bench.rs`).
- A locator miss on a document more than about 60 elements deep no longer
  closes the CDP connection. The closed-shadow-root search walks the DOM in
  40-level calls, and a reply too deeply nested to parse fails only its own
  command: replies stay raw text until the caller reads them, so the reader
  no longer builds every reply (screenshots, DOM trees) for all sessions.
- A locator miss on a large page costs less: the closed-shadow-root search
  reads only node ids and shadow roots, and a scan that took 20ms or more is
  reused for up to 500ms, so a wait for a missing target on a 5,000-element
  page no longer re-describes the whole document every poll.
- A Chrome that eoka launched no longer outlives a process that dies
  without closing it (`SIGKILL`, OOM kill, a crash, `std::process::exit`).
  On Linux and macOS Chrome now also gets `--remote-debugging-pipe` on a pipe
  only the owning process holds; when that process ends, Chrome reads end of
  file and closes itself cleanly, flushing a durable profile and releasing its
  lock. Before, all of Chrome's processes kept running, and a durable
  profile stayed locked, so the next launch on it failed with "A Chrome
  instance is already running on this profile".
- A `SingletonLock` whose owner is a zombie, is this process (a reused pid),
  or was recorded on another host (a container restarted under a new
  hostname) is cleared before launch instead of refusing the profile.
- Human pointer paths could send a final `mousemove` to the pixel the
  pointer was already on (a move with zero movement, which a real mouse
  never reports); a path point that rounds to the last pixel is skipped.
- `Page::start_recording` right after `new_page` or `goto` failed with
  `recording_invalid_state` ("document must be complete") while images or
  other subresources were still loading; it now waits up to 10 seconds for
  the load.
- `Page::capture_state` on a page with an opaque origin (`about:blank`, a
  `data:` URL) failed with `SecurityError`; it now captures empty storage.

### Security

- A stealth launch on an ephemeral profile opens no `DevTools` port on Linux
  and macOS: eoka talks to Chrome over its `DevTools` pipe, which only the
  launching process holds. Before, Chrome listened on a loopback port where
  any local user could drive the browser and read its cookies. Durable
  profiles, `Mode::Plain` and Windows keep a port, and an explicit
  `--remote-debugging-port` in `extra_args` still gives any launch one.
  `Browser::serve_cdp` needs that port and says so when it is missing.

### Added

- Stealth launches recognise an eoka-patched Chromium (an `eoka-chromium`
  file beside the executable). Its identity then travels as `--eoka-*`
  command-line switches that the browser applies in C++ (worker
  `navigator.platform`, WebGL GPU name, speech voices, media devices, the
  screen work area), and eoka injects no evasion script; opt-in fingerprint
  noise still runs as script. Stock Chrome is unchanged.
- `Browser::fetch` and `BrowserContext::fetch` send a request through
  Chrome's own network stack (its TLS, HTTP/2 and headers, its cookie jar)
  without opening a page of the site. It leaves from a hidden tab at the
  origin of the new `FetchRequest::referrer` (or the URL's), whose document
  eoka serves itself, so the site sees no page load and nothing renders. An
  origin's first request opens that tab (~0.1 s); later ones cost only the
  round trip (1.6 ms on the bench's local fixture, where loading its
  5,000-item page takes 82 ms; `bench --only fetch`). Service workers are
  bypassed; the hidden tabs are not in `tabs()`.
- Scoped locators: `Element::locator` and `Locator::locator` search only
  inside one element (its descendants, through shadow roots), so a list is
  read row by row: `for row in page.locator(".product").all().await? {
  row.locator("a") ... }`. The scope is `LocatorSpec::within` (JSON field
  `within`, itself a locator); it displays as `css:.row >> css:a`. An
  element scope fails with `target_stale` after a new document, like the
  element.
- `BrowserState::save` and `BrowserState::load` keep a captured login on
  disk for `Page::restore_state` (atomic, `0600` on Unix), as
  `BrowserSession` already did for plain-HTTP cookies.
- Several processes can share one Chrome, each in its own context:
  `Browser::endpoint()` gives a launched browser's `DevTools` URL to connect
  to, `BrowserContext::tabs` lists one context's tabs, and
  `BrowserContext::watch_downloads` watches one context's downloads,
  also on a connected browser (only that context's downloads are reported:
  Chrome tells every client about every download).
- `Page::dialog()` returns the JavaScript dialog open on the page
  (`JavaScriptDialog`: `DialogKind`, message, url, default prompt).
- `EOKA_NO_SANDBOX=1` (any value but `0` or `false`) makes
  `LaunchOptions::default()` launch without Chrome's sandbox, the same
  variable eoka-tools' CLI and MCP server read. Root containers can run the
  browser tests, examples and bench without editing them.
- **Proxy rotation and per-context proxies.** `Browser::new_context()` now
  returns a `NewContext` builder (awaiting it as before still works):
  `.proxy(Proxy)` gives the context its own proxy (Chrome's
  `Target.createBrowserContext` `proxyServer`), whose credentials answer only
  that context's challenges, iframes included; `.proxy_bypass(..)` sets its
  bypass list. `ProxyPool` hands out bring-your-own proxies round-robin or at
  random, `sticky(key)` per session, `rotate(key)` as the rotate-on-block hook
  and `report_blocked` with a cooldown; `ProxyPool::parse` reads a proxy list
  and `Proxy::parse` one line (`scheme://user:pass@host:port`, `host:port`,
  `host:port:user:pass`). `Proxy` gains `country` (`with_country`); a
  launched stealth browser whose `config.proxy` has one (and whose timezone
  is not `Timezone::Fixed`) takes that country's timezone, languages and
  geolocation without a lookup.
- **Geo identity per context.** A context on a proxy matches its timezone,
  `Intl` locale, `navigator.languages`, `Accept-Language` and geolocation to
  the proxy's country, or to a lookup of its exit IP through the proxy;
  `.country(..)`, `.timezone(..)`, `.languages(..)`, `.geolocation(..)` and
  `.lookup_geo(false)` set or skip it. Pages, out-of-process iframes and
  dedicated, shared and service workers all report it (CreepJS: 0 lies in
  US, DE and JP contexts of one browser). New `Geolocation` type,
  `BrowserContext::{proxy, timezone, languages, geolocation}`, and
  `ErrorCode::ProxyUnavailable` (transient) for an exhausted pool or an
  unreachable context proxy.
- Stealth pages whose first language is not `en-US` get
  `Emulation.setLocaleOverride`, so `Intl` formats in that language (before,
  geo alignment changed `navigator.languages` but `Intl` stayed `en-US`);
  `Timezone::GeoAligned` also sets the geolocation.
- **Typed CDP escape hatch.** `eoka::cdp::Command` (a `Serialize` params type
  with `METHOD` and a `Response` type) and `Session::execute`,
  `Transport::execute` and `Browser::execute` send any command without eoka
  exposing its own schemas.
- `DownloadWatch::next_event_timeout(duration)`: `Ok(None)` when no event
  arrives in time. `next_event` documents that it ends with a `transport`
  error within about a second of the browser closing.
- A public-API snapshot (`public-api.txt`, from `cargo public-api`) that CI
  compares on every pull request.

- `examples/bench.rs`: startup, page and context creation, action latency,
  memory (PSS) and parallel throughput against a local fixture, with JSON
  output. The Bench workflow runs it nightly on the pinned Chrome.
- `Browser::is_connected()`: `false` once Chrome exits, the `DevTools`
  socket drops, or the browser is closed.

## [0.26.0] - 2026-12-07

### Changed

- A locator that matches nothing fails after 5s instead of waiting out the
  30s action deadline, with `target_unavailable` and a message naming the
  locator and up to three similar ones: `placeholder:Search matched nothing
  after 5s; similar: placeholder:Search products`. The wait restarts on
  navigation and lasts while the document is loading, so late elements still
  resolve. `ActionOptions::missing_target_ms` (`with_missing_target_ms`)
  sets it; targets that exist but are hidden, disabled or covered still wait
  for the deadline.

## [0.25.0] - 2026-12-07

### Changed

- Locators, finders and expectations reach closed shadow roots and child
  frames, the places `Accessibility.getFullAXTree` (and eoka-tools' `view`)
  already showed. A query that finds nothing in the top document's open DOM
  searches its closed shadow roots, then each child frame in tree order
  (same-process and out-of-process), and the first frame with a match
  answers. `page.locator_text("Claim coupon")` clicks a button in an iframe,
  and `Expectation::Visible` with `text:Claimed!` verifies it, instead of
  both waiting out the deadline. A query that matches in the top document
  behaves as before; `in_frame` still searches one frame only. `count()` and
  `all()` follow the same rule, and an `Element` found in a frame keeps its
  frame (its `center`, `bounding_box` and `outer_html` work in
  out-of-process frames too).

## [0.24.2] - 2026-12-07

### Changed

- Selector parameters take one-line locators. `page.click("text:Log in")`,
  `page.locator("label:Email")` and the SDKs' CSS targets read a prefixed
  string that is not valid CSS as its locator instead of failing with
  `invalid CSS selector`. Valid CSS keeps its meaning. `docs/actions.md`
  states the one rule for bare and prefixed strings.

## [0.24.1] - 2026-12-07

### Changed

- A verification timeout says what the page showed: `Action deadline
  exceeded during verification; last seen: css:#flash text was "Invalid
  credentials"`. `wait_for_expectation` timeouts do the same. Text is
  trimmed to 120 characters, and a form value is reported only by its
  length.
- An action error whose cause has the same code no longer repeats it
  (`Action invalid_argument: invalid_argument: …` is now
  `Action invalid_argument: …`).
- A selector that does not parse is named in the error. When a CSS-only
  method such as `page.click` gets a one-line locator (`text:Log in`), the
  error names `page.locator_spec` as the call that takes it.

## [0.24.0] - 2026-12-07

### Changed (breaking)

- `eoka::cdp::CdpMessage` is now the struct `eoka::cdp::CdpEvent { method,
  params, session_id }`. Its `Response` variant was never sent:
  `Transport::subscribe` only ever broadcast events. Replace
  `CdpMessage::Event { .. }` patterns with `CdpEvent { .. }` and drop the
  `if let`/wildcard arms that skipped responses.

### Documentation

- The README's examples compile as doctests, and a unit test keeps its
  install line on the current minor version.
- README is now a short landing page; the API reference moved into topic
  guides under `docs/` (actions, pages, network, browser, configuration).
  Version-labelled sections were folded into the topics they describe, and
  stale detection numbers and the old `eoka-agent` ecosystem entry were
  replaced.

## [0.23.2] - 2026-12-07

### Added

- `LocatorSpec` has a one-line form: `css:#save`, `text:Save`,
  `role:button:Save`, `label:Email`, `placeholder:Search`, `id:login`.
  `str::parse` reads it, `Display` writes it, and deserialization accepts it
  wherever a locator object goes, so an expectation can be
  `{"kind":"text","target":"css:#status","value":"Saved"}`. Serialization is
  unchanged (always the object), and the JSON schema lists both forms. A
  string without a known prefix is refused with the list of forms.

### Changed

- An action that runs out of time waiting for its target names it:
  `Action deadline exceeded during preparation: target not found (css:#save)`.
- Chrome refusing to start as root without `--no-sandbox` now says to run as
  a non-root user or set `sandbox = false`.

## [0.23.1] - 2026-12-07

### Fixed

- Shared workers get the page's identity. They belong to no page, so only a
  browser-level auto-attach reaches them; it now pauses each one and applies
  the worker setup before its script runs. With browser-level auto-attach on,
  Chrome holds every new page (a click-opened popup included) until an
  attached client resumes it, so pages are attached too and resumed at once;
  excluding them left popups held and the opener's click hanging.
- A click whose handler closes its own window (`window.open(..);
  window.close()`) no longer fails when the window's session ends before
  Chrome answers the mouse release: the press landed, so the click counts as
  dispatched and its expectation decides the outcome.
- An action with an expectation no longer fails before dispatch when the
  page's context is replaced while it checks whether the expectation already
  holds (seen on a fresh page's first click). The check runs again within the
  action's deadline; nothing was sent yet.

## [0.23.0] - 2026-12-07

CreepJS now reports 0% headless, 0%
stealth and no lies in both headless and headed launches (was 33% and
20-40%, with lies on 22 APIs), and Sannysoft passes every row headed as well
as headless (it failed both WebGL rows headed).

### Changed

- **Breaking:** canvas and audio noise is off by default, behind the new
  `StealthConfig::fingerprint_noise` field (a struct literal needs it, or
  `..Default::default()`). CreepJS catches the noise (pixels that do not read
  back as drawn, a zero-frequency oscillator that is not silent,
  `getChannelData` and `copyFromChannel` disagreeing) and counts it as a lie,
  while unnoised values are shared by every browser on the same hardware.
  `fingerprint_spoofing` now gates only the WebGL vendor/renderer. Set
  `fingerprint_noise = true` for the old behaviour.
- **Breaking:** `StealthConfig`, `Proxy`, `Fingerprint` and `Platform` are
  `#[non_exhaustive]`, so the next setting, identity field or platform is not
  a breaking change. Struct literals no longer compile outside eoka: start
  from `StealthConfig::default()` (or `minimal()`, `visible()`, `live()`) and
  set fields, configure inside `Browser::launch_with`, and build a `Proxy`
  with `Proxy::new(..).with_credentials(..)`. A `match` on `Platform` needs a
  wildcard arm.

### Fixed

- Service workers get the page's identity. eoka set up only dedicated
  workers, so a service worker reported the host's platform, CPU count,
  memory, client hints and WebGL renderer; CreepJS reads its worker values
  from a service worker and scored the mismatch as stealth (and, with
  SwiftShader, as headless). The setup commands are queued before the paused
  worker resumes, so they apply before the worker's own script runs.
- Replaced members no longer show their JavaScript source to another realm.
  A fresh iframe's own `Function.prototype.toString` printed the source of
  every eoka replacement (`toString` itself included), which CreepJS counts
  as a lie on each patched API and which turned `navigator.webdriver` into a
  "webdriver is on" verdict. Replacements are now proxies over the native
  functions, which every realm prints as native code; a cyclic prototype
  chain is still refused as for a real function. `toString` called on an
  object that inherits from a replacement throws from a frame named
  `Function.toString`, as in Chrome (V8 stops at a Proxy and named it
  `Object.toString`); CreepJS counted that as a lie on every patched API,
  so its lie list drops from 22 APIs to canvas and audio noise.
- Headed launches add `--enable-unsafe-swiftshader`. Headed Chrome on a host
  without a usable GPU (Xvfb, a VM, a server) refused the software fallback
  and had no WebGL at all, which no real desktop lacks; Sannysoft failed its
  WebGL vendor and renderer rows. Headless already fell back, and a machine
  with a GPU never takes the fallback.

## [0.22.0] - 2026-12-07

### Added

- **Breaking:** `ActionReceipt::effect`. A click without an expectation
  (`page.click(..).await`, `Element::click`, `explore`) now watches the page
  for up to 250ms after dispatch and names what it visibly did: `navigation`,
  `new_tab`, `download`, `form_submit`, `same_document_navigation`,
  `value_change`, `dom_change` or `none`. It ends early on a strong effect.
  DOM changes count only when the page was quiet before the input, so a
  page's own timers are not credited to the click. The outcome stays
  `OutcomeUnknown` and `verification` stays empty: an effect is a hint for
  exploration, not proof. A click with no visible effect now takes about
  250ms longer; one with an expectation is unchanged.
- **Breaking:** `Action`, `ActionOptions`, `ActionReceipt`, `ActionOutcome`,
  `DispatchState`, `Destination`, `Expectation`, `InputMode`, `LocatorQuery`
  and `LocatorSpec` are `#[non_exhaustive]`, so later fields and variants
  (like `effect`) no longer need a breaking release. Struct literals become
  `ActionOptions::expecting(..)`/`default()` with `with_timeout_ms`,
  `with_destination`, `with_wait_for_target`, `with_expect` and
  `with_observer`; `LocatorSpec::new(query)` with `in_frame` and `nth`; and
  `ActionReceipt::new(action, target_id)`. A `match` on these enums needs a
  wildcard arm; enum variants are still built as before.
- `Browser::new_context` returns a `BrowserContext`: isolated cookies,
  storage and cache in the same Chrome, with the browser's identity and proxy
  credentials. Opening one takes about 0.1s and needs no new process.
- `BrowserPool` keeps browsers launched with one `StealthConfig` ready, so
  `acquire` returns at once and a replacement launches in the background.

## [0.21.1] - 2026-12-06

### Added

- `Page::frame_sessions()` returns every frame of a page, in tree order, with
  the CDP session that owns its document (`FrameSession`). Out-of-process
  iframes stay attached while a returned value of theirs is alive. Callers
  can read each frame's accessibility tree and pin its nodes with
  `LocatorSpec { frame_id, .. }`, which agent tools need for cookie banners,
  logins and payment forms inside cross-site iframes.

### Fixed

- Pointer actions on a pinned node inside a closed shadow root no longer fail
  with "target covered": the hit test descends into the closed roots that hold
  the target (the target can reach them from inside), as it already did for
  open roots. Applies to actions, human aim and iframe owner checks.

## [0.21.0] - 2026-12-06

### Added

- **Breaking:** `LocatorQuery::Role` gains `name: Option<String>` and
  `exact: bool` (both default in JSON, so `{"kind":"role","role":"button"}`
  still parses). Role locators match implicit HTML roles (`a[href]` is a link,
  `button` and submit inputs are buttons, text inputs textboxes, `select` a
  combobox, `h1`..`h6` headings, ...) as well as the `role` attribute, filter
  by accessible name, and skip elements hidden from assistive technology, so a
  hidden duplicate no longer makes a match ambiguous.
- **Breaking:** `LocatorQuery::Label { text, exact }` finds a form control by
  its `<label>`, `aria-label` or `aria-labelledby` text.
- `LocatorSpec::role`, `role_named` and `label`; `Page::locator_role`,
  `locator_role_named` and `locator_label`; `Locator::all` and
  `Locator::count`.

### Changed

- **Breaking (behavior):** locators, `find`, `find_all`, `find_by_text`,
  waits and expectations search open shadow roots too, in composed order (a
  host's shadow matches follow the host). A selector that matched one element
  in the light DOM can now be ambiguous when a component's shadow tree holds
  another match; use `.first()`, `.nth(i)` or a narrower selector.
  Selectors still match within one root, so a combinator cannot cross a
  shadow boundary; closed roots stay out of reach.
- Internal cleanup of the action engine with no public API change:
  `run_action` is split into its retry loop and its intrinsic verification,
  click and hover share one aiming helper, inline page scripts became named
  constants, and the engine's pure logic gained unit tests.
- Internal cleanup of the transport, CDP session and launch code with no
  public API change: command params are serialized once, iframe/worker setup
  is built once per browser instead of per page, a durable profile's
  `SingletonLock` is read once, and the viewport/screenshot commands share
  one task path. A failed close of the temporary geo-alignment tab now logs a
  warning.

### Fixed

- DevTools HTTP discovery rejects a `Content-Length` that would overflow
  instead of panicking.
- Removing a runtime directory retries only on "directory not empty" (by
  `ErrorKind`), no longer on Linux's unrelated `EREMOTE`.
- `a_motion_moves_whole_pixels_and_never_repeats_a_position` no longer fails
  when its random start and end share a pixel.

## [0.20.0] - 2026-12-06

### Removed

- **Breaking:** `Fingerprint::fonts`, `screen_width`, `screen_height` and
  `color_depth`, and the platform font and screen-resolution tables behind
  them. Nothing read them: no evasion uses the font list since 0.19.0, the
  screen a page sees comes from the viewport, and Chrome reports its own
  color depth. Stored `.eoka-fingerprint.json` identities still load (the
  extra keys are ignored); eoka 0.19 cannot read an identity 0.20 writes.

### Changed

- Pages and dedicated workers run one navigator script, so the worker's
  `languages`, `language`, `platform` and `deviceMemory` come from the same
  code as the page's. `navigator.vendor` is no longer overridden: Chrome
  reports "Google Inc." natively, so the override changed nothing.
- `navigator.languages` is filled as JSON, like the other list placeholders.
- The patcher builds its marker matcher once with `LazyLock`.

### Added

- CI checks the public API with `cargo-semver-checks` against the newest
  release on crates.io; a breaking change without a minor version bump fails.

### Documentation

- README and CLAUDE.md document `InputMode::Human`'s real pace (about 240ms
  a character) and that a long human fill can outrun the default 30s action
  deadline.
- The 0.19.0 notes and `base_fonts_for` no longer say eoka bundles the Linux
  identity's fonts; eoka installs none, so a host without one measures it as
  its fallback.
- CLAUDE.md's API list defers to README, which gained the methods only the
  list had.

## [0.19.0] - 2026-12-01

`document.fonts.check` is native again: eoka's answers contradicted text
measurement.

### Removed

- **Breaking:** `FONTS_EVASION`. Stock Chrome's `FontFaceSet.check` skips
  platform fonts (Blink's `IsPlatformFamilyMatchAvailable`, Chrome 154
  through main) and answers true for every family the page did not register,
  installed or not. The hook answered from the identity's list instead, so
  it was a tell on every platform: false for an invented name, false for
  installed fonts the identity did not claim (Cantarell, Noto Sans Mono on a
  Linux host, which measure as present) and true for claimed fonts the host
  lacked (Ubuntu, FreeSerif, DejaVu Serif, DejaVu Sans Mono and Noto Mono
  measure as Liberation Serif here). Families a page registers report their
  load state, as before.

### Changed

- The Linux identity's `Fingerprint::fonts` is one fixed desktop set
  (Liberation Sans/Serif/Mono, DejaVu Sans, Noto Sans, Noto Serif,
  Noto Sans Mono, Noto Sans Arabic, Noto Color Emoji, Cantarell, Carlito,
  Caladea, Droid Sans Fallback, Droid Sans Thai), no longer rotated or
  trimmed per identity. No evasion reads the list.

## [0.18.0] - 2026-12-01

One input layer: every human-like path shares one profile, and every input
event is built in one place, as Puppeteer and Playwright build all actions on
one mouse and keyboard.

### Fixed

- `Human::type_text` sent only CDP `char` events, so a page saw `keypress`
  and `input` with an empty `code` and no `keydown` or `keyup`, which no
  keyboard produces. It now sends a trusted keydown/keyup pair per character,
  like `InputMode::Human`. A held Control, Alt or Meta now turns a typed
  character into a shortcut instead of inserting it. Each typed key is
  recorded as held until its keyup is sent, so a cancelled `type_text` or
  human `Fill`/`Type` leaves no key down after `release_all_inputs` (or
  the action's own cleanup). Like a held mouse button, a key left down by a
  cancelled `type_text` blocks the next high-level action until
  `release_all_inputs`. A `"\n"` in `type_text` is now the Enter key, so in
  an `<input>` it can submit the form, as a keyboard would.
- Capitals and shifted symbols typed by `Human::type_text` or
  `InputMode::Human` press Shift before the key and release it after, unless
  the caller already holds Shift. Before, they arrived with `shiftKey` set
  and no Shift key event, which no keyboard sends.
- Human clicks and hovers aim at a point inside the target, biased towards
  the centre and within its inner 60% (the centre if that point would miss
  the target), chosen once per action as an offset from the centre; the
  pre-press check still compares centres, so a target that grows on hover
  is clicked. Before, every click landed on the exact centre pixel.
  Non-human clicks still use the centre.
- Human paths no longer start with a mouse move to where the pointer already
  is, and a human hover no longer repeats its last point; a mouse never
  reports a move without movement. `drag_by` and `drag_horizontal_by`
  approach their start point on the same path.

### Changed

- Human input follows published human timing where a figure exists. All of
  it lives in `src/stealth/human/profile.rs`, shared by `page.human()`,
  `Action { human: true }` and `InputMode::Human` (both at
  `HumanSpeed::Normal`), and shadow clicks:
  - **Keys:** 239ms from one press to the next (SD 112ms) and 116ms held
    (SD 24ms), from 136M keystrokes in Dhakal et al., CHI 2018, which Camoufox
    also uses. Those SDs are across the study's typists; eoka draws every
    keystroke from them. A hold never leaves less than a 20–50ms gap before
    the next press. Before, keys stayed down 15–45ms. Shift leads its key by
    about 60ms and trails it by about 40ms (Camoufox's timing).
  - **Moves:** Fitts's law at 220ms per bit, i.e. a throughput of about
    4.5 bits/s (Soukoreff & MacKenzie 2004 report 3.7–4.9 for the mouse), for
    the distance and the target's extent along the approach. Speed rises and
    falls in a bell, with minimum-jerk timing (Flash & Hogan 1985).
    Positions are scheduled every ~8ms like a 125 Hz mouse, against the
    clock: Chrome acknowledges a mouse event only after its next frame, so
    positions that fall behind are skipped and the page sees moves at its
    frame rate. Positions are whole pixels and never repeat, and the curve's
    spread shrinks for short moves.
  - **Long moves** (over 500px, ghost-cursor's threshold) pass the target by
    2–5% of the distance (10–40px), inside the viewport, and come back. No
    published overshoot rate was found, so this part is a heuristic.
  - **`Human::scroll`** sends whole wheel notches of the size Chromium's
    source gives for the identity's platform: 120px on Linux
    (`kWheelScrollAmount`), 100 on Windows (three lines), 40 per slow notch
    on macOS (not checked on a Mac). It scrolls the nearest whole number of
    notches, at least one; before, it sent 3–8 random fractional amounts.
  - **Choices, not published figures:** click pre-press (50–150ms) and hold
    (50–120ms), the gap between wheel notches, the `Fast`/`Slow` factors
    (0.6 and 1.5), the Shift SDs, the 40px target assumed by `Human::move_to`
    and the aim inside the inner 60% of a target.
  - **Cost:** in local runs a human click took about 0.9s to a 120×40 button
    800px away and about 1.7s to a small 30×20 button across the viewport
    (before 0.18.0, roughly 0.3s), and human typing averaged about 220–300ms
    per character plus about 100ms per Shift, about twice as long as before. A
    100-character human fill takes about 25s, close to the 30s default action
    timeout, so raise `timeout_ms` for long human input.
  - `drag_by` and `drag_horizontal_by` approach their start point the same
    way; the held-button part of the drag is unchanged.
- On a page with no pointer position yet, engine human moves start at a random
  point in the viewport, as `Human::move_to` does, instead of near the
  target.
- Input events from every path carry an explicit `buttons` field (`0` when
  none are held); the action engine no longer builds them as JSON literals.

- A `DispatchObserver` is called once per action before its first
  preparation command, and before every primary command as before. Human
  moves send a command per mouse tick, and a durable observer that wrote a
  record for each made a human click take several seconds.

### Internal

- `ActionInput::cleanup` and `Page::release_all_inputs` share one release
  loop; the random-pause helpers are one.

## [0.17.1] - 2026-12-01

Failure injection: Chrome dying, a renderer crashing or swapping, the
connection dropping and an event flood each end in a clear error, quickly.

### Added

- `ErrorCode::TargetCrashed` (`target_crashed`). When a page's renderer
  crashes, its pending commands fail at once and later page commands are
  refused without waiting for the CDP deadline. Before, each one hung until
  the deadline and `goto` could not recover the tab. `goto`, `reload`,
  `back` and `forward` load a new renderer and recover it.
- Browser tests in `tests/integration/failure_injection.rs`: Chrome killed
  mid-wait, a renderer killed (`chrome://kill`) and recovered, a cross-site
  renderer swap, a dropped connection, and an event flood past the
  4096-event buffer while a navigation is pending (it reaches the lag
  recovery in navigation) and while a wait runs.

### Fixed

- An `Element` from before the page committed another document fails with
  `target_stale`. Before, after a crash recovery or a cross-site navigation,
  the new renderer could reuse the old node id, so the handle silently read or
  acted on a different element. Finders re-resolve when a navigation commits
  while they run, and element actions check after resolving their target.
  Raw `LocatorQuery::BackendNode` specs are not checked; eoka-tools' refs
  already compare the document's loader before use.
- Temporary headers no longer block a crashed tab. Chrome gives a crashed
  page's extra headers to its next renderer, so header cleanup on a crashed
  page loads `about:blank` (no request that could carry them), then clears
  them. Before, `goto_with_headers` on a crashed tab left a cleanup failure
  that blocked every later navigation.
- `wait_for_network_idle` works after crash recovery. The monitor used to
  fail permanently on a crash; it now drops the dead document's requests and
  tracks the recovery navigation.

## [0.17.0] - 2026-11-30

One element finder and one wait loop.

### Removed

- **Breaking:** duplicate finders and waits. Replacements:

  | Removed | Use |
  |---|---|
  | `find_by_text_match(text, TextMatch)`, `TextMatch` | `Contains`: `find_by_text`. `Exact`: build `LocatorSpec { query: LocatorQuery::Text { text, exact: true }, frame_id: None, index: None }` directly (`LocatorSpec::text` is always contains) and use it with `page.locator_spec`, which acts on the match but returns no `Element`. `StartsWith`/`EndsWith`: no replacement |
  | `find_all_by_text(text)` | No full replacement. `find_by_text` gives the first match. `page.locator_text(text).nth(i)` reaches the i-th match, but when any interactive element matches, only interactive matches are candidates, so the static matches `find_all_by_text` also returned are unreachable. `Locator` has no count: step `i` until `nth(i).state()` returns `None` |
  | `text_exists(text)` | `find_by_text(text).await.is_ok()` |
  | `find_any(&[..])` / `wait_for_any(&[..], t)` | a selector list (`find("#a, #b")`), or loop over `find`/`wait_for` |
  | `wait_for_url_change(t)` | `wait_for_url_contains`, or `wait_for_expectation(&Expectation::Url { .. }, t)` |

### Changed

- `find`, `find_all`, `exists`, `find_by_text` and the waits resolve through
  the locator engine in eoka's cached isolated world, never the page's own
  world, so a page that patches `querySelectorAll`, `Array.prototype` or
  DOM accessors cannot change their results or observe the calls. `find` and
  `find_by_text` still return the first match and are never ambiguous. The
  document node cache is gone.
- `Element` reads (`text`, `value`, `get_attribute`, `tag_name`,
  `is_enabled`, `is_checked`, `css`) and the pinned-element path behind
  `click`, `is_visible`, `focus` and `scroll_into_view` run in the isolated
  world too. Results for standard DOM are unchanged; a custom element's
  JavaScript-defined `value`/`disabled`/`checked` accessors are not visible
  there. A pinned `LocatorQuery::BackendNode`/`Node` resolves in the
  isolated world of the frame that holds it. Without a `frame_id`, a node of
  a same-process child frame (same-origin, or same-site cross-origin) is
  found in its own frame, and a click on it maps its frame coordinates to the
  page; out-of-process frames still need their `frame_id`.
- An invalid CSS selector passed to `find`, `find_all`, `exists` or a wait
  fails with `invalid_argument` instead of a raw CDP error.
- All waits, including `wait_for_expectation`, share one poll loop: 10/20/50ms
  backoff, one deadline for the whole wait, and a navigation race or lost
  context counts as "not yet". `wait_for_expectation` used to poll every 25ms
  and fail on a navigation race. A pinned `BackendNode`/`Node` target that
  is gone still fails at once with `target_stale`. Signatures, return values
  and timeout messages are unchanged. `wait_for_visible`, `wait_for_hidden`,
  `Element::is_visible` and `Expectation::Visible` use one visibility rule.
- A locator whose isolated world stays stale through its retries returns a
  lost-context CDP error (Chrome's own, or "Execution context was destroyed."
  when only eoka's world token showed it) instead of `Invalid locator query`,
  so navigation-race checks and waits treat it as "not yet".

## [0.16.0] - 2026-11-30

### Changed

- **Breaking:** `Error` is one struct (`code`, `message`, `Detail`, source)
  instead of an enum. Replace variant matches with `e.code()` plus
  `e.detail()`, `e.receipt()`, `e.cause()` or `e.cdp_context()`; build errors
  with `Error::element_not_found`, `invalid_url`, `value_mismatch`,
  `too_large`, `retry_exhausted`, `action` and `chrome_not_found`.
  `Error::code()` returns `ErrorCode`, not `Option`. New codes:
  `element_not_found`, `element_not_visible`, `cdp_error` (Chrome protocol
  errors, page JavaScript exceptions, eoka-internal invariants), `transport`,
  `serialization`, `io`, `patching`, `retry_exhausted`; element errors now
  carry codes outside actions too. `Display` text, `is_retryable` and action
  codes are unchanged. `ErrorCode` implements `FromStr` and `Deserialize`.
- **Breaking:** JavaScript evaluation has two entry points, `Page::eval` and
  `Page::eval_fn`, returning an `Eval` builder that runs when awaited. Its
  options combine: `.frame(Frame::Id | Frame::Selector)`, `.no_await()`,
  `.json(max_bytes)` and `.discard()`. Frame + `no_await` and frame +
  `discard` are new. `discard` overrides `json`, and strict JSON with
  `no_await` (without `discard`) fails with `invalid_argument`.
  `Page::function_expression` is no longer public. `Eval` and `Frame` are
  exported.

  | Old | New |
  |---|---|
  | `evaluate(js)` | `eval(js)` |
  | `evaluate_sync(js)` | `eval(js).no_await()` |
  | `execute(js)` | `eval(js).discard()` |
  | `execute_sync(js)` | `eval(js).no_await().discard()` |
  | `evaluate_in_frame(sel, js)` | `eval(js).frame(Frame::Selector(sel.into()))` |
  | `evaluate_in_frame_id(id, js)` | `eval(js).frame(Frame::Id(id.into()))` |
  | `evaluate_json(js, n)` | `eval(js).json(n)` |
  | `evaluate_json_in_frame_id(id, js, n)` | `eval(js).frame(Frame::Id(id.into())).json(n)` |
  | `evaluate_function(f, &args)` | `eval_fn(f, &args)` |
  | `execute_function(f, &args)` | `eval_fn(f, &args).discard()` |
  | `evaluate_json(&Page::function_expression(f, &args)?, n)` | `eval_fn(f, &args).json(n)` |

### Fixed

- A temporary header restoration, or `clear_extra_headers` recovery, on a
  session Chrome reports gone counts as cleared, so recovery no longer fails
  forever after the original tab closed.

## [0.15.0] - 2026-11-30

### Added

- `Page::action_options()`: this handle's `ActionDefaults` as `ActionOptions`,
  the options its shorthand actions run with.

### Changed

- Schema descriptions of `InputMode` and `ActionOptions::wait_for_target`
  no longer mention removed methods or the dropped 30ms character pause.
  Tool manifests that pin these descriptions need regenerating.

### Removed

Breaking: duplicate shorthands and unused types are gone.

- `Page`: `click_by_text`, `try_click`, `try_click_by_text`, `human_click`,
  `human_type`, `human_click_by_text`, `try_human_click`,
  `try_human_click_by_text`, `human_fill`, `human_hover`,
  `enable_request_capture`, `disable_request_capture`.
- `Locator::human_click`, `Locator::human_hover`.
- `Browser::launch_visible`, `launch_debug`; `StealthConfig::debug` (same
  as `visible`).
- `TryActionCall`, `NetworkWatcher` and `NetworkEvent`. `RequestCapture`
  is the one capture API.

Migration:

- By-text clicks: `page.locator_text(..).click(options)`, or `Action::Click` with
  `LocatorSpec::text(..)`.
- Human clicks: `page.act(Action::Click { target, human: true, double: false }, opts)`
  with `LocatorSpec::css(..)`/`text(..)` or `locator.specification()` as the
  target (`Locator::click` is not human); `element.human_click()` stays.
  `opts` is `page.action_options()` plus an `expect`.
- Human fill/type: `Action::Fill` / `Action::Type` with `input_mode: InputMode::Human`.
  Human hover: `Action::Hover { human: true, .. }`.
- `try_click`: `page.explore(action, ActionOptions { wait_for_target: false,
  ..page.action_options() })`. The old `Ok(false)` is an `Error::Action` whose
  `receipt.dispatch` is `DispatchState::NotSent`.
- `launch_visible`/`launch_debug`: `Browser::launch_with(|c| c.headless = false)`
  or `launch_with_config(StealthConfig::visible())`.
- `enable_request_capture`: `page.capture_requests(..)` enables the Network domain.
  `disable_request_capture`: `page.session().send::<_, serde_json::Value>("Network.disable",
  &json!({}))`, which also drops extra headers.

## [0.14.3] - 2026-11-30

### Changed

- Internal cleanup with no public API change. Config types live in
  `config.rs`. Profile inspection moved out of HTTP discovery into
  `cdp/profile.rs`. Browser fetch is one module. Network capture types moved
  to `network`. Duplicated helpers are now shared: held input, action
  builders, content quads, navigation results, cache identity, CDP target
  calls and the test CDP peer. `run_action` and `perform` are split into
  named steps.
- `fetch_bounded` errors name `max_bytes`. `BoundedFetchRequest` and
  `BoundedFetchResponse` gain a redacting `Debug`.
- The Chrome version cache file is written owner-only and atomically.
- No warning is logged for eoka's own user-agent, timezone and viewport
  overrides.

### Fixed

- CDP proxy command ids no longer race when two commands wrap at once.
- Transport shutdown continues after a poisoned lock instead of failing.

## [0.14.2] - 2026-11-30

### Fixed

- Canvas noise now covers `OffscreenCanvas` (`getImageData`,
  `convertToBlob`) in pages and in dedicated workers. Before, an offscreen
  or worker canvas read back unnoised pixels that contradicted the page's
  canvas.

### Documentation

- `ErrorCode` docs group every code by category and say what to do about
  it; a test keeps the table complete.

### Tests

- A child-setup listener that lags toggles auto-attach to release children
  whose attach it may have missed.

## [0.14.1] - 2026-11-30

### Fixed

- Background tabs run at full speed again (`--disable-renderer-backgrounding`,
  `--disable-background-timer-throttling`,
  `--disable-backgrounding-occluded-windows`, removed in 0.14.0). Stock
  throttling fired a hidden tab's timers about once a second, which stalled
  tabs driven side by side.

## [0.14.0] - 2026-11-30

### Changed (breaking)

- `StealthConfig.mode: Mode` (`Mode::Stealth` by default, or `Mode::Plain`)
  replaces `live_session` and `filter_cdp`. `StealthConfig::live()` and
  browsers eoka did not spawn use `Mode::Plain`.
- `fingerprint_spoofing` (default true) replaces `webgl_spoof`,
  `canvas_spoof` and `audio_spoof`, gating WebGL vendor/renderer, canvas
  noise and audio noise together.
- `proxy: Option<Proxy>` (`Proxy::new(server).with_credentials(user, pass)`)
  replaces `proxy`, `proxy_username` and `proxy_password`; its `Debug`
  redacts credentials, including any in the server URL.

### Removed
- The deprecated `StealthConfig.strip_x_client_data`, and the ignored
  `strip_x_client_data` parameter of `Transport::new_with_options` and
  `Transport::connect_with_options`.
- `RuntimeMode::Ack`; the default `RuntimeMode::Emulate` also serves Browser
  Use's harness.

- Evasion scripts that no longer change anything on supported Chrome
  (current stable and the two majors before it): `WEBDRIVER_EVASION`,
  `CHROME_RUNTIME_EVASION`, `PERMISSIONS_EVASION`, `PLUGINS_EVASION`,
  `HEADLESS_EVASION` and `NAVIGATOR_EXTRA_EVASION`. Their conditions only
  held in legacy headless. The permissions repair also turned a real
  "denied" notification permission on a durable profile into "default".
- Launch switches Chrome no longer has: `--safebrowsing-disable-auto-update`,
  `--disable-client-side-phishing-detection` and the `EnableAutomation`
  feature.

### Changed

- `RuntimeMode::Emulate` is the default for `Browser::serve_cdp`; use
  `RuntimeMode::Forward` for console and exception events.
- The `ActionOptions.timeout_ms` schema description is one line (no literal
  newline in tool schemas).
- A pointer action that times out waiting for an animation frame says so
  ("preparation: waiting for an animation frame (a hidden tab renders
  none)") instead of naming the previous preparation step.
- Background tabs keep stock timer throttling: Chrome no longer launches
  with `--disable-renderer-backgrounding`,
  `--disable-background-timer-throttling` or
  `--disable-backgrounding-occluded-windows`, so a page can no longer tell
  from timer rates that its hidden tab is automated.
- `--disable-dev-shm-usage` is passed only when `/dev/shm` is smaller than
  512 MiB (containers), `--use-mock-keychain` only on macOS.
- Faster on every common step:
  - `goto`, `reload` and history navigation re-check document readiness
    when Chrome reports load progress instead of every 25ms.
  - `wait_for*` re-checks after 10ms, 20ms, then every 50ms (was 100ms).
  - Sequential typing no longer pauses 30ms per character; each character
    still waits for its own CDP round trip and the input check.
  - Pointer actions check target stability over one animation frame
    instead of two.
  - Launch caches Chrome's version per executable (path, size, mtime) in
    memory and in `~/.cache/eoka/chrome-version` instead of running
    `chrome --version` each time, and picks up the DevTools URL as soon as
    Chrome prints it.
  - eoka-owned (temporary) profiles launch with `--no-startup-window`:
    Chrome answers DevTools about 30ms sooner and the first page opens no
    later. Such a browser has no initial blank tab until `new_page`;
    durable and live profiles keep their startup window.
  - Chrome runs with `CDPScreenshotNewSurface`: screenshots render on a
    separate surface, faster and without a viewport resize the page can see.
  - Closing an owned browser notices Chrome's exit sooner.

## [0.13.0] - 2026-11-29

### Added

- `Browser::serve_cdp` (experimental) serves a loopback CDP endpoint for
  Playwright, Puppeteer or Browser Use. Pages those clients open get eoka's
  identity through eoka's own session (fingerprint and evasions), kept after
  the client disconnects. Puppeteer `sourceURL` markers are stripped and
  Playwright's `UtilityScript` is renamed. `RuntimeMode::Emulate` answers
  `Runtime.enable` locally and synthesizes execution-context events, at the
  cost of console and exception events; the default `Forward` passes it to
  Chrome. The endpoint binds to loopback, requires a loopback `Host` and
  refuses browser `Origin` headers, so web pages cannot reach it; local
  processes are trusted, as with Chrome's own debugging port.

### Changed

- Chrome no longer launches with `--disable-ipc-flooding-protection` or
  `--disable-popup-blocking`, both automation tells. Popups a script opens
  without a user gesture are now blocked, as in stock Chrome.
- `navigator.hardwareConcurrency` comes from
  `Emulation.setHardwareConcurrencyOverride`, applied to each page's
  dedicated workers too, instead of a page-only script getter.
- `Function.prototype.toString` is replaced with a plain method instead of a
  Proxy, which a cyclic-`__proto__` check exposed.
- Out-of-process iframes get the page's identity (user agent, timezone, CPU
  count, evasion script); dedicated workers get the CPU count, WorkerNavigator
  values and the WebGL spoof on `OffscreenCanvas`. Previously both reported
  the real values.
- Paused requests are always continued with their original headers; the
  `strip_x_client_data` argument of `Transport::new_with_options` and
  `Transport::connect_with_options` is ignored.

### Deprecated

- `StealthConfig.strip_x_client_data` has no effect and defaults to `false`.
  Chrome adds `X-Client-Data` after Fetch interception sees a request, so the
  header was never removed, and real Chrome sends it anyway. Pages no longer
  enable Fetch interception for it, only for proxy credentials.
  `--disable-field-trial-config` is still passed at launch.

## [0.12.1] - 2026-11-29

### Changed

- Internal cleanup with no API change: shared helpers for poison-tolerant
  locking, Drop-time task spawning and saturating deadlines (`src/util.rs`);
  internal delays are named `Duration` constants; a selected set of stricter
  Clippy lints (casts, pass-by-value, `let … else`, format args) is enforced
  through `[lints.clippy]` in `Cargo.toml`.
- The "Chrome binary not found" message prints the path without Debug quoting.

## [0.12.0] - 2026-11-28

### Breaking

- Modules are private; the root re-exports are the API. `eoka::cdp` keeps the
  raw-protocol escape hatch as a flat list (`Transport`, `Connection`,
  `Session`, `CdpMessage`, `CommandDispatch`, `RequestPause`,
  `EVENT_CHANNEL_CAPACITY`, `auto_connect`, `discover_browser_ws`,
  `discover_pages`, `PageTarget`); `eoka::stealth` re-exports its types and
  keeps `evasions`. Paths like `eoka::cdp::transport::CdpMessage` or
  `eoka::network::RequestCaptureOptions` become `eoka::cdp::CdpMessage` and
  `eoka::RequestCaptureOptions`. `CookiePartitionKey`, `SpeechVoice` and
  `MediaDevicesSpec` are newly nameable. `cdp::transport::launch_chrome` is
  removed.
- `Error::Timeout`, `Launch`, `Navigation`, `InputState`, `Decode` and
  `InvalidScreenshotOptions` are now `Error::Coded` with
  `ErrorCode::Timeout`, `LaunchFailed`, `NavigationFailed`, `InputState`,
  `DecodeFailed` and `InvalidArgument` (`Error::timeout`/`Error::launch`
  build them). `Error::code()` also covers `InvalidUrl`,
  `EvaluationTooLarge` (`result_too_large`) and `ChromeNotFound`. Held-input
  errors, invalid launch configuration (`chrome_path`, `runtime_dir`, sandbox
  flags in `extra_args`), invalid response-capture options and a zero shadow
  click deadline (`invalid_timeout`) are no longer retried; a malformed geo
  lookup reports `decode_failed` instead of `launch_failed`. Shadow clicks and
  `wait_for_network_idle` accept any `Duration`, saturating oversized ones. These errors display as `{code}: {message}`
  (`timeout: …` instead of `Timeout: …`); match on `Error::code()`, not text.
- Timing parameters take `std::time::Duration`: the `Page::wait_for*` family,
  `wait`, `with_retry`, `wait_for_network_idle`, `wait_for_expectation`,
  `ActionCall`/`TryActionCall::timeout` (was `timeout_ms`),
  `ActionDefaults::timeout`, `StealthConfig::cdp_timeout` and the
  `Transport` constructors. `ActionOptions::timeout_ms` and receipt
  timestamps stay integer milliseconds (serialized), with the new
  `MAX_ACTION_TIMEOUT_MS` bound. Wait timeout messages print the `Duration`
  (`within 5s`).
- Items only the crate uses are `pub(crate)`, enforced by
  `#![deny(unreachable_pub)]`.

## [0.11.0] - 2026-11-28

### Breaking

- Errors eoka raises itself carry a stable `ErrorCode` in the new
  `Error::Coded { code, message }` instead of a `code:` prefix inside an
  `Error::Cdp` message. `Error::Action::code` is an `ErrorCode` (it still
  compares equal to its string form, e.g. `code == "history_unavailable"`).
  Codes that used to collapse into `action_failed` (`invalid_timeout`,
  `invalid_expectation`, `actionability_changed`, `ambiguous_destination`,
  `target_stale`, …) are reported as themselves. `Error::code()` and
  `Error::is_retryable()` are new, and `RecordingError` converts into `Error`.
- More of eoka's own failures are `Error::Coded` instead of `Error::Cdp`:
  invalid arguments (frame coordinates, JavaScript argument limits, drag
  offsets, upload paths, viewport sizes, network-idle timeouts, fetch limits)
  are `invalid_argument` and no longer retried; frame mapping, select options
  and a covered iframe owner report `precondition_failed`,
  `target_unavailable` and `actionability_changed`.
- `Error::ValueMismatch` reports character counts instead of the expected and
  actual values, which could be passwords.
- `Error::RetryExhausted` keeps the last error as `source`.
- `Transport::subscribe()` yields `Arc<CdpMessage>` from a 4096-event buffer
  (`EVENT_CHANNEL_CAPACITY`). `Transport::recv_event` and `try_recv_event`
  are removed.
- Commands blocked by `filter_cdp` return an error instead of `{}`, and
  launched browsers now honour `filter_cdp = false`.
- `SessionCookie` gains `partition_key` (and `Default`); the CDP `Cookie` and
  `NetworkSetCookie` types gain the same field.
- `InputMode` gains `Human`.
- Removed `StealthConfig::human_mouse`, `human_typing` and `debug`, which
  never had an effect (use `human_*` calls, `InputMode::Human` and
  `tracing`), `aggressive_cdp_evasion`, and the `CDP_EVASION`,
  `TIMEZONE_EVASION` and `WEBRTC_EVASION` constants.
- `StealthConfig::default().patch_binary` is `false`; see Changed.

### Added

- `Page::capture_requests(RequestCaptureOptions)` returns a page-scoped,
  bounded `RequestCapture` whose request ids work with `get_response_body`.
  `NetworkWatcher::for_session` filters one tab.
- `Locator` gains `double_click`, `hover`, `human_hover`, `type_text`,
  `focus`, `submit` and `scroll_into_view`.
- `InputMode::Human`: a trusted `keydown`/`keyup` pair per character, US-layout
  key and code, at irregular intervals. `human_type` and `human_fill` use it;
  they used to be identical to `type_into` and `fill`.
- `WEBGL_EVASION`, `CANVAS_EVASION` and `AUDIO_EVASION`.
- CI runs on pushes to `main`; Publish runs only after CI passes on the
  commit it publishes.

### Changed

- Binary patching is opt-in. Chrome for Testing and stock Chrome contain none
  of the markers the patcher hid; its only match was the unrelated `cdc_acm`
  constant inside Chrome's code, which it overwrote. When enabled, it rewrites
  only ChromeDriver's `$cdc_`/`$wdc_`/`$chromeDriver` inside non-executable
  sections, refuses binaries it cannot parse, never copies a binary with
  nothing to patch, keeps a verified persistent cache on Linux
  (`~/.cache/eoka/patched-chrome`) and publishes entries atomically.
- Evasions patch interface prototypes with the native name, length,
  `toString`, non-constructibility and receiver checks, and leave APIs that
  Chrome already reports correctly native (`window.chrome`, plugins,
  permissions, `navigator.webdriver`, connection).
- With a proxy configured, Chrome runs with
  `--webrtc-ip-handling-policy=disable_non_proxied_udp`; the script that
  stripped every STUN/TURN server (and broke calls) is removed.
- User `--disable-features`, `--enable-features`, `--disable-blink-features`,
  `--enable-blink-features` and `--blink-settings` in `extra_args` are merged
  with eoka's own; Chrome keeps only the last copy, so a user list used to
  drop `AutomationControlled`. The no-op `IsolateOrigins,site-per-process`
  disable is gone.
- `Browser::new_page` verifies navigation like `Page::goto` instead of
  sleeping 100ms.
- All CDP writes go through one writer task with a priority lane for pongs and
  automatic Fetch replies, so event reading never waits on the socket. A
  stalled socket closes the transport with its reason.
- `find_by_text` and text locators share one matcher, and arguments reach
  page scripts as JSON rather than spliced source.
- Pointer movement, drags and scrolls start from the last real pointer
  position instead of a random point.
- The patcher, `frames.rs` and every browser test binary are split or merged
  for maintainability; all browser tests now build into `tests/integration.rs`.

### Fixed

- Durable profiles kept failing to launch after Chrome updated
  ("configured user agent conflicts with persisted browser identity"). Only an
  explicitly configured user agent must match the stored identity; a detected
  one moves the stored identity to the installed Chrome version.
- Stored identities are written `0600` with a random temporary name.
- macOS identities claim only Apple-silicon (ANGLE Metal) renderers, matching
  their `arm` architecture; ARM Linux identities report `Linux aarch64` and
  `arm`.
- The JavaScript `getTimezoneOffset` shim, wrong in early March and in
  November for US zones, is removed; the native timezone override applies on
  every session.
- `webgl_spoof`, `canvas_spoof` and `audio_spoof` each gate only their own
  surface; turning one off used to do nothing.
- `document.fonts.check` reports fonts the page itself registered.
- `restore_state` restores cookies before loading the saved URL, keeps the
  fingerprint's client hints, writes storage only on the saved origin, and
  merges storage on live sessions. Partitioned (CHIPS) cookies keep their
  partition through capture and restore.
- `Element` handles are pinned to backend node ids; `click_shadow` (and
  anything else that re-requested the document) made every outstanding handle
  fail with "No node with given id found". Element calls release their remote
  objects.
- Locators resolve in one cached isolated world per frame. Top-frame locators
  ran in the page's own world, where a page could watch or sabotage
  `querySelectorAll`/`elementFromPoint`, and framed locators created a new
  world on every 25ms poll.
- `find_by_text` returned the outermost container holding the text (often
  the app root); it now returns the innermost match, like `click_by_text`.
- `try_*` returns `Ok(false)` for every not-dispatched actionability failure
  (moved, covered, stale), not only for missing or hidden targets.
- Fill fails with `ValueMismatch` once a masked, trimmed or truncated value has
  settled, instead of waiting out the deadline.
- Navigation that Chrome aborts (a download, or replaced by another
  navigation) fails at once with `navigation_aborted` instead of waiting for a
  commit that never comes.
- Expectations checked after a click survive the navigation the click caused.
- The destination watcher rescans targets when events lag instead of failing
  an already-dispatched action.
- `with_retry` retries only retryable errors, including action errors where no
  input was sent, and no longer retries invalid URLs or options.
- `new_page` and `new_blank_page` close the tab when setup or navigation fails.
- Per-target state is released when tabs or out-of-process frames are
  destroyed outside eoka, and a failed network-idle monitor is recreated.
- Commands on a detached session fail at once with Chrome's `-32001` error
  instead of waiting for the command timeout.
- Command and automatic-reply ids stay in disjoint, wrapping int32 ranges.
- CDP error `data` is kept, and the command deadline names method and id.
- Clearing extra headers no longer re-enables the Network domain.
- IPv6 DevTools hosts work for discovery; `close()` reaps Chrome on a blocking
  thread.
- Engine pointer events carry `force` like the coordinated input path, so
  `page.click` and `click_at` send the same events.
- Launching Chrome, and probing its version, now retry for up to two seconds
  when Linux reports the executable busy (`ETXTBSY`). A just-written patched
  Chrome copy could stay open for writing in a child that another thread had
  forked, which failed the launch or silently dropped the version probe.
- A drag whose mouse press fails to dispatch no longer leaves the left button
  recorded as held, which made the next press fail with "mouse button is
  already held". Drag input now shares its mouse handling with the coordinated
  input path, which already freed the button.
- `window.outerHeight` is now larger than `innerHeight` in headless launches,
  as in a real browser window. The window is sized to the viewport plus
  Chrome's 87px toolbar area instead of to the viewport itself, so the value
  is native. The headless screen is the smallest common resolution that
  contains the window (1920x1200 for the default 1920x1080 viewport) and the
  window sits at the screen origin. Viewport dimensions are unchanged. (#50)
- Linux identities no longer report a SwiftShader WebGL renderer. They now
  claim a Mesa Intel, AMD or NVIDIA renderer, and identities already stored
  beside a profile with a software renderer are replaced on next launch.
  Rendering still runs in software on hosts without a GPU, so WebGL
  capability or pixel probes can disagree with the claimed GPU, as they
  already can for macOS and Windows identities. (#51)
- The WebGL vendor now always matches the renderer. Windows AMD and Intel
  renderers were paired with the NVIDIA vendor, and macOS Intel renderers with
  the Apple vendor.
- Text lookups and waits now survive a navigation the page starts itself, such
  as a link click, an accepted `beforeunload` or a `location` assignment.
  `find_by_text`, `find_by_text_match` and `wait_for_text` used the old
  document's cached node and reported the destination's text as not found, and
  `find_all_by_text` returned no elements. `wait_for`, `wait_for_any`,
  `wait_for_text`, `wait_for_visible` and `wait_for_hidden` now treat a
  destroyed execution context or navigated target as a missed poll instead of
  failing at once. `find_all_by_text` now returns `DOM.requestNode` errors
  instead of dropping those elements.

- Unused CDP protocol types are removed, and node calls and expectation
  comparisons in the action engine have one definition each.

## [0.10.2] - 2026-11-08

### Fixed

- `Error::Cdp` from a failed command now names that command in `method`.
  Previously it was always `"unknown"`, so actions never retried after an
  execution context was destroyed during preparation.
- Navigation verification no longer fails a successful navigation when a busy
  page outruns the event buffer. After lost events, the main frame's loader
  decides: `Page.navigate` completes once its loader is current, and history
  or reload once a new document has replaced the old one. A lagged
  same-document history navigation still fails as uncertain.
- CDP messages up to 256 MiB (was 64 MiB) are accepted, so large full-page
  screenshots and response bodies no longer close the connection. A larger
  message now reports the limit as the reason the connection closed.
- `Browser::connect_with_config` and launches that reuse a running browser now
  answer proxy challenges with the configured credentials. Previously proxy
  authentication was enabled without credentials and proxied requests hung.
- Live sessions (`StealthConfig::live()`, or an attached browser) no longer
  enable Fetch interception of every request in the user's tabs for
  `X-Client-Data` stripping, which live sessions already skip.

- Reusing a browser on a profile no longer trusts an empty process command
  line, which Linux reports while a process is still starting. The sandbox and
  headless checks treat it as unreadable, so the reuse is refused rather than
  allowed unchecked.

### Changed

- `back()`, `forward()` and `History` with no entry at the requested offset
  fail before dispatch with `history_unavailable`, instead of reporting
  `VerifiedComplete` for a navigation that did not happen.

## [0.10.1] - 2026-11-08

### Fixed

- Clicks, hovers and drags on a target clipped by a scroll container no longer
  wait until timeout. Preparation scrolls the target into view when it is in
  the viewport but does not receive the pointer. Overlays still block dispatch.
- `fill` supports native `date`, `time`, `datetime-local`, `month` and `week`
  inputs, verifies the browser-normalized value, and can clear required fields.
  An invalid value fails with `invalid_input_value` before any change. `type`
  into these inputs or `range`, and `fill`/`type` into other non-text inputs
  such as checkboxes, now fail at once with `unsupported_input` instead of
  waiting until timeout.
- `Element::is_visible`, `wait_for_visible` and `wait_for_hidden` use the action
  engine's visibility rules, so `visibility:hidden` elements, including ones
  hidden by a parent, are no longer reported as visible.

## [0.10.0] - 2026-11-07

### Changed

- **Breaking:** shorthand input methods work without an expectation. `click`,
  `click_by_text`, `human_click`, `human_click_by_text`, `type_into`, `human_type`,
  `type_text`, `press_key`, `select_all`, `copy`, `paste`, `human_drag` and the
  matching `Element` methods now return `ActionCall` instead of being `async fn`
  returning `Result<()>`. Awaiting one yields an `ActionReceipt`: `OutcomeUnknown`
  proves dispatch only, and `.expecting(..)` proves one call. `Page::act` and
  `Locator` remain strict.
- **Breaking:** `try_click`, `try_click_by_text`, `try_human_click` and
  `try_human_click_by_text` return `TryActionCall`.
- **Breaking:** `Page::with_action_options` is replaced by
  `Page::with_action_defaults(ActionDefaults)`, which cannot hold an expectation.

- **Breaking:** `BrowserSession::cookie_header()` is replaced by
  `cookie_header_for(url)`, which only includes cookies that apply to that URL and
  returns `Result`. A URL that can't be parsed safely fails with the new
  `Error::InvalidUrl`.
- `Page::capture_state` works like Playwright's `storageState`: it captures cookies
  for every site in the page's browser context, so a saved state is a credential for
  all of them. Added `Page::all_cookies`.
- `type_text` fails with `Error::InputState` unless an editable element has focus,
  instead of reporting success for text that was lost.

### Security

- `BrowserSession::cookie_header()` sent every cookie in the session regardless
  of domain, path, `Secure` or expiry, so a header built for one site carried
  credentials for all of them.
- `BrowserSession::save` wrote cookies to a file readable by other local users.
  It now writes owner-only (`0600`) on Unix, atomically.
- `Debug` output of `StealthConfig`, `SessionCookie`, `BrowserSession`,
  `BrowserState`, `Action`, `Expectation`, `CapturedRequest`, `NetworkEvent`,
  `ResponseBody`, `BrowserFetchRequest` and `BrowserFetchResponse` printed
  credentials, form values, cookie and header values, bodies or storage contents,
  which could reach logs. These are now omitted, along with most URL queries and
  `extra_args` values. Raw `CdpMessage` events are unchanged.
- `Page::restore_state` deleted every cookie in an attached browser, such as a
  personal Chrome. Live sessions now only add or overwrite the saved cookies.

### Fixed

- Cookie headers percent-encoded values, corrupting them: `tok%3Dabc` became
  `tok%253Dabc`. Values are now exact, and a cookie that cannot be represented
  safely in a header is dropped.
- `Page::restore_state` deleted other sites' cookies, because `capture_state` only
  saved those for the current URL. States saved by earlier versions still hold one
  site's cookies, so restoring one still replaces the whole jar with just those.
- `try_click` and friends failed with `expectation_required` on a default page
  handle, even for a missing element, instead of returning `Ok(false)`.

## [0.9.1] - 2026-11-05

### Fixed

- **Security:** sandbox verification for durable-profile reuse failed open on
  Linux when Chrome rewrites its process title (Chrome for Testing 156 joins
  `/proc/<pid>/cmdline` into one space-separated string). `--no-sandbox` was
  not detected, so a sandboxed launch could borrow an unsandboxed browser. The
  same parsing made headless instances look headed. Rewritten titles are now
  split back into arguments.

## [0.9.0] - 2026-11-04

### Changed

- **Breaking:** `StealthConfig::sandbox` now defaults to `true`, so Eoka no
  longer launches Chrome with `--no-sandbox` unless asked. Environments that
  cannot run Chrome's sandbox (some containers/CI) must set `sandbox = false`
  explicitly; launch fails rather than silently retrying unsandboxed.
- Reusing a running Chrome on a durable profile with `sandbox = true` is now
  allowed when that process's argv is readable and has no sandbox-disabling
  flag (previously any sandboxed reuse was rejected).
- Sandbox-disabling switch detection now normalizes `-`/`/` prefixes and case,
  and also treats `--single-process`, `--no-zygote` and `--in-process-gpu` as
  disabling the sandbox, both for `extra_args` and for reuse verification.

## [0.8.0] - 2026-10-31

### Changed

- **Breaking:** text input is sequential by default, with target checks before
  every character; bulk insertion is explicit.
- **Breaking:** function evaluation rejects non-JSON results (for example
  `{n: NaN}`) instead of letting CDP silently coerce them, with a 1 MiB UTF-8
  result limit and actual exception descriptions.

### Added

- Document-ready, enabled and composite expectations; destination selection and
  destination IDs in action receipts.

### Fixed

- Popup verification keeps checking eligible destinations after the originating
  window closes or a candidate's execution context changes, within the original
  deadline.

## [0.7.3] - 2026-10-18

### Added

- `Page::click_shadow` / `Page::click_shadow_in_frame`: click an element found
  through closed shadow roots in the top frame or any child frame (same-process
  or OOPIF). The selector is searched through CDP's DOM tree, the node's
  frame-local center is mapped to viewport coordinates, and the click uses
  human-like movement. This removes the need to hardcode coordinates for
  widgets such as the interactive Cloudflare Turnstile checkbox.

## [0.7.2] - 2026-10-18

### Fixed

- Stop scrambling `webdriver` in the Chrome binary. Chrome derives the
  `Navigator.prototype.webdriver` accessor name from that literal, so patching
  it in place exposed an `ewdbirevr` property on every reflection sweep. The JS
  evasion already redefines the property; patched copies are re-created via a
  schema-versioned cache key.
- Headless media-query state: launch Chrome with
  `--blink-settings=primaryPointerType=4,availablePointerTypes=4,primaryHoverType=2,availableHoverTypes=2`
  so `(pointer: fine)` / `(hover: hover)` match a desktop browser instead of
  reporting the Xvfb-only `(pointer: none)` / `(hover: none)` pair.
- Linux identities no longer claim `navigator.bluetooth`; stock Linux Chrome
  does not expose it, and the extra property was a reflection-visible platform
  tell.
- `navigator.deviceMemory` and `navigator.bluetooth` are only spoofed in secure
  contexts, matching their `[SecureContext]` exposure, so `http:` pages no
  longer gain properties stock Chrome omits there.
- Spoofed Bluetooth and Permissions status methods are marked as native and
  use method syntax, so `toString()`, `prototype` and `new` probes see
  interface methods rather than script functions.
- Native-consistency repairs in the headless evasion, applied only when
  headless Chrome reports a state stock Chrome cannot: an empty
  `PerformanceObserver.supportedEntryTypes`, a top-level `https:` page with
  `isSecureContext === false`, a leaked `window.sandbox`, or `cookieEnabled`
  false while cookie writes succeed.

## [0.7.1] - 2026-10-14

### Changed

- Cache Cargo downloads and compiled dependencies in CI using a SHA-pinned
  action with job, compiler and dependency/configuration-specific cache keys.
- Combine formatting and Clippy into one check, expand Clippy and `cargo lint`
  to all targets, and remove the redundant Linux build step. Platform, MSRV and
  real-browser test coverage is unchanged.

### Fixed

- Remove stale `DevToolsActivePort` metadata before spawning Chrome with an
  automatically assigned debug port, so caller-owned profiles can reopen after
  close without connecting to the previous process's endpoint. Preserve profile
  data, existing-browser attachment and explicit-port behavior.
- Recover CDP messages containing lone surrogate or truncated Unicode escapes
  in binary POST metadata, JavaScript results, command errors and auth events.
  Fetch interception retains normal session routing and header policy without
  modifying wire bodies; network-idle tracking retains request lifecycle events.
  Well-formed messages retain the strict-parser fast path.
- Fail pending commands, native completion owners and network-idle waits on
  unrecoverable JSON or invalid UTF-8 frames instead of silently dropping them.
  Protocol-failure diagnostics omit payloads and do not make dispatched commands
  safe to replay.
  Terminal reader failure shuts down TCP even when a transport or writer guard
  remains alive; cancelled close and transport drop also shut down independently
  of the writer lock.
- Bound automatic Fetch/auth replies and WebSocket pongs by the CDP timeout,
  including writer-lock admission and socket flushing. A stalled reader now
  fails pending commands rather than stranding native completion owners.
- Apply the configured CDP timeout to WebSocket connection and upgrade setup.
  Discovery HTTP response reads share one five-second deadline, so slow-drip
  headers and bodies cannot keep launch/discovery workers blocked indefinitely.
- Close event and Fetch-route streams on transport shutdown while preserving
  buffered events. Late subscriptions are closed, late pause ownership is
  rejected, and `try_recv_event` no longer waits behind a blocked receiver.
- Cancel Chrome version probes without leaving a detached reader blocked on
  stdout inherited by descendants. Pipe polling preserves the 4096-byte output
  cap and closes the reader on cancellation or expiry. Process regressions cover
  inherited-pipe closure on both exits and capped output from a never-ending
  producer without waiting for process exit.
  Fixture cleanup cancels probes and releases descendants on readiness failure
  or task cancellation, before removing their runtime directory.
- Make transport regressions portable across native macOS and Windows: keep
  socket setup outside virtual-time phases, establish actual write backpressure
  within time/byte bounds, and drain queued frames before requiring termination.

## [0.7.0] - 2026-10-14

### Added

- Explicit executable validation, private per-browser `runtime_dir` placement,
  and `sandbox` launch control without global environment mutation or fallback.
  Sandbox control defaults to false for existing core callers.
- Owned runtime cleanup shared with process ownership across startup failure,
  cancellation, close, disconnect and drop. Close surfaces cleanup errors; drop
  logs best-effort failures and preserves caller profiles and runtime roots.
- CSS viewport and device-scale configuration, `Page::set_viewport` and
  `Page::reset_viewport`, using native CDP emulation for layout and capture.
  Live attachment preserves existing metrics until an explicit change.
- Typed PNG/JPEG/WebP `ScreenshotOptions`, CSS document crops and full-page capture
  through `Page::screenshot_with_options`, preserving viewport DPR as the single
  render scale and serializing capture with viewport changes.
- Target-bound native Chrome MP4 recording with `NativeRecordingOptions`, explicit
  capability/precondition/state errors, bounded streaming reads and cleanup. No
  alternate recorder, FFmpeg runtime requirement, H.264 guarantee or audio promise.
  Recording cleanup on connection teardown preserves other connections' recorders
  and survives teardown-waiter cancellation; explicit target close cancels its recorder.

### Known release limitation

- Chrome 155.0.8059.39 can emit zero MP4 sample durations and duplicate decoding
  timestamps. Reproduced with direct CDP independently of Eoka; the core preserves
  original native bytes rather than normalizing them. Native recording remains
  experimental. The paired Node sidecar separately applies bounded timing
  corrections without transcoding and qualifies finalized timestamps and decoder
  diagnostics; it does not change the core raw-stream contract.

### Changed

- Active-profile reuse rejects explicit executable/runtime/sandbox requirements
  that cannot be applied to an existing process. Legacy reuse remains borrowed.
- Managed patch copies use isolated runtime artifacts and retain Chrome's
  dependency files without modifying the source executable.
- macOS managed bundles own their framework and resource files, reject escaping
  symlinks, and preserve signing entitlements, flags and runtime metadata.
  Ad-hoc signing and strict signature verification must both succeed; cached
  bundles are verified again before reuse, including after a failed patch.
- Caller-owned profile permissions are no longer changed by launch.
- Screen and outer-window dimensions now use native emulation metrics rather
  than fixed JavaScript overrides, keeping viewport changes and resets coherent.
- Screenshot quality/clip/full-page errors now fail locally as
  `Error::InvalidScreenshotOptions`; `screenshot_jpeg` rejects quality above 100
  rather than silently clamping it.
- CDP WebSocket frames now share the existing 64 MiB message limit instead of
  rejecting single-frame responses above 16 MiB. Large screenshots can reach the
  caller's own byte limit or file-output path without prematurely losing transport.
- Native recording transitions await owned task handles directly, eliminating a
  redundant response channel. Read cancellation guards borrow their owner;
  cleanup retains failed stream handles in place and skips completed recorders.
  Cancellation ownership, cleanup bounds and retry semantics are unchanged.
- CDP command envelopes borrow normalized parameters; incoming frames and event
  payloads avoid redundant copies. Fetch routing reserves delivery capacity
  before constructing queued pauses, and response notifications release map locks
  before waking consumers.
- Browser teardown removes a redundant forwarding channel. Startup cleanup
  avoids re-cleaning stopped children and releases startup stderr history after
  connection; rejected recorder admission avoids constructing unused state.
- Recording stream handles use two inline slots rather than a heap collection;
  terminal cleanup shares one identity-checked reservation-release path.
- Native Rust CI now covers macOS ARM64/x64 and Windows x64 alongside Linux,
  including macOS bundle ownership and signature regressions.

### Fixed

- Bound the WebSocket writer lock and close-frame send by the CDP command timeout,
  so a stalled writer cannot indefinitely prevent pending-command and owned-process
  cleanup.
- Reject unsafe Unix patch-cache directories and ancestor paths before mutation,
  without changing existing directory permissions. Cache-parent links cannot
  redirect macOS bundle cleanup into the original application.
- Validate relocated and cached macOS bundle symlink endpoints before patching or
  signing, rejecting links that resolve back into the source or outside the copy.
- Keep Unix-only launch/discovery code within its platform boundaries for Windows
  warnings-as-errors builds. Runtime cleanup regressions compare directory identity
  across aliased temporary paths rather than platform-specific path spelling.
- Update locked `chacha20` to 0.10.2 instead of the yanked 0.10.1, including the
  upstream RNG SSE2-backend compatibility fix while retaining Rust 1.85 support.

## [0.5.15] - 2026-10-10

### Added

- Native download watching for owned browsers, with exclusive configuration,
  typed progress events, popup ancestry, cancellation, and bounded restoration.
- Attachment navigation that accepts Chrome's native download handoff.
- Bounded credentialed text fetches with byte limits, headers-only inspection,
  binary-body omission, and stream cancellation at the limit.

## [0.5.9] - 2026-09-12

### Changed

- Separate geo lookup, response parsing, and language defaults from browser
  lifecycle handling. Preserve endpoint order, fallback behavior, and profile
  identity updates.

## [0.5.8] - 2026-08-29

### Changed

- **`Fingerprint` is now the single source of platform truth.** All
  emulated-machine data lives on the fingerprint and is persisted with durable
  profiles: `voices` (`SpeechVoice` list, platform-correct and stable per
  identity) and `media_devices` (`MediaDevicesSpec` — counts typed to the
  claimed OS, e.g. Linux desktops usually have no webcam). Evasion scripts are
  now dumb templates: placeholder values are filled from one list and must all
  come from the fingerprint (guarded by `test_placeholders_are_filled`).
- Derived platform values are methods, not ad-hoc logic: `ch_architecture()`
  replaces the "Apple M" renderer string-matching hack in client hints, and
  `ui_chrome_height()` gives per-OS taskbar/menu-bar heights for
  `screen.availHeight` (previously a hardcoded Windows 40px).
- Fake media-device IDs are generated from the identity's noise seed in Rust,
  stable per profile and distinct across profiles; the JS no longer derives
  them.
- **Breaking:** persisted identities missing the new fields no longer load —
  profiles created before this change must be deleted (durable-profile
  directories under `~/.local/state/eoka/profiles`).
- **Fixed:** the `Accept-Language` client-hint header is now derived from
  `navigator.languages` (Chrome's q-value ordering) instead of hardcoded
  `en-US,en;q=0.9` — geo-aligned identities no longer leak a header/JS
  language mismatch.
- Deleted dead code: unused `Fetch.continueRequest` / `Fetch.fulfillRequest` /
  `Fetch.failRequest` / `Fetch.disable` session wrappers and their CDP types
  (the transport auto-responder handles interception directly).

### Fixed

- **Timezone split-brain** (verified against stock Chrome): the JS shim made
  `Intl` and `getTimezoneOffset()` claim the fingerprint timezone while
  `Date.toString()`/`getHours()` still reported the host timezone — an
  inconsistent pair any page can compare. Sessions now apply native
  `Emulation.setTimezoneOverride` so the entire `Date`/`Intl` surface agrees.
- **Impossible `prefers-reduced-motion` state**: the `matchMedia` wrapper
  returned `matches: false` for both `reduce` and `no-preference` (one must
  always match), and returned a non-`MediaQueryList` object. The wrapper is
  removed; stock headless/new already reports the correct pair.
- **`window.chrome` didn't match stock Chrome**: eoka injected a `runtime`
  object that plain Chrome doesn't expose to pages (it's extension-only) and
  is now verified against stock Chrome 152: keys are exactly
  `["loadTimes", "csi", "app"]`.
- **`navigator.deviceMemory` could report 16 or 32** — impossible values;
  Chrome caps the report at 8. Buckets are now 4/8.
- **macOS speech voices on non-macOS identities**: `speechSynthesis`
  fallback voices are now platform-aware (macOS/Windows lists; Linux passes
  through, matching stock Linux Chrome's zero voices).
- **Cross-session linkable media devices**: fake `enumerateDevices`
  group/device IDs were one eoka-wide constant; they are now derived from the
  per-fingerprint noise seed.
- **Canvas hook inconsistency**: `toDataURL`/`toBlob` were noised but plain
  `getImageData` reads weren't, so a page comparing both could flag the
  canvas. `getImageData` now applies the identical LSB noise.
- `Intl.DateTimeFormat` no longer mutates the caller's options object.
- **Profile directories were world-readable**: spawned profiles and CLI
  profile clones (containing the cookie store) now get 0700 permissions.

### Added

- **Font identity**: `Fingerprint.fonts` — a platform-typical system font set
  (Windows Segoe UI family, macOS Helvetica family, Linux DejaVu/Liberation
  family, with per-identity variation on Linux). The new `document.fonts.check`
  spoof resolves only claimed fonts plus CSS generic families, so font
  enumeration reports the claimed OS instead of the host. Measurement-based
  font probing (canvas `measureText`) is NOT covered.
- **Keyboard layout**: `Fingerprint::keyboard_map_json()` — US ANSI
  `KeyboardLayoutMap` for Windows/macOS identities (matching their en-US
  locale); Linux passes through untouched (no fabrication where stock Chrome
  exposes the real host layout).
- **`StealthConfig.strip_x_client_data`** (default `true`). Chrome sends an
  `X-Client-Data` request header with field-trial variation IDs to Google-owned
  properties; a fresh automation profile has a distinctive (often empty) set
  that server-side bot scoring reads before any JavaScript runs. Eoka now
  launches Chrome with `--disable-field-trial-config` and strips the header
  from every request via CDP `Fetch` interception (auto-continued in the
  transport reader). Also fixes a latent transport bug: auto-responder CDP
  command IDs above `i64::MAX` are silently dropped by DevTools, which would
  have stalled any request paused by interception (and any `Fetch.authRequired`
  flow).
- **`StealthConfig.geo_align`** (default `false`). Resolves timezone and
  `navigator.languages` from the browser's apparent public IP (ipwho.is, with a
  Cloudflare-trace country fallback) via a one-shot navigation before the first
  real page, keeping `Date`/`Intl`, `Accept-Language`, and the fingerprint
  consistent with IP geolocation instead of a random timezone.

## [0.5.0] - 2026-07-06

A refactor release: smaller, more reusable public API and a modern async
transport. See the migration notes below.

### Changed

#### Breaking

- **`Element` is now owned, not borrowed.** `Element<'a>` → `Element`; it holds a
  cheap clone of its `Page`, so elements are `Send + 'static` — you can store
  them, return them, and use them across `.await`/navigation. `Page` and
  `Session` gained `Clone`.
- **CDP internals are no longer public API.** The ~90 hand-written `cdp::types`
  structs and the typed `Session`/`Connection` methods are now `pub(crate)`, so
  adding a CDP field is no longer a breaking change. The deliberate low-level
  escape hatch remains public: `Session::{session_id, target_id, transport,
  send}`, `Connection::transport`, `Transport`, and `cdp::discover::*`.
- **Cookies use the domain `SessionCookie`.** `Page::cookies() ->
  Vec<SessionCookie>`, `Page::set_cookies_bulk(Vec<SessionCookie>)`, and
  `BrowserSession::new(Vec<SessionCookie>)` (previously exposed the internal cdp
  `Cookie`/`NetworkSetCookie`).
- **Transport constructors are `async`** (`Transport::new`/`new_with_options`/
  `connect`/`connect_with_options`) — the WebSocket connect is awaited.
- **`Error` changes:** `Error::CdpSimple(String)` removed; `Error::Cdp` now has
  `method: Option<String>` and `code: Option<i64>` (use `Error::cdp(...)` or the
  new `Error::cdp_msg(...)`). `Error` is `#[non_exhaustive]` — match with a `_`
  arm. `Error` now implements `Clone`.
- Removed the unused `full_evasion_script` public function.

#### Transport rewrite

- The hand-rolled RFC-6455 WebSocket layer was replaced with
  `tokio-tungstenite` (no TLS); the blocking `std::thread` reader is now an
  async task. Events moved from a lossy 256-slot `mpsc` to a multi-consumer
  `tokio::sync::broadcast` (new `Transport::subscribe()`); `recv_event` no
  longer silently drops events. `transport.rs` shrank 843 → 597 lines.
  New deps: `tokio-tungstenite`, `futures-util` (tokio `net`/`io-util`/`rt`).

### Fixed

- **`find_chrome` now locates non-stable Chrome channels** (Beta/Dev): it
  resolves the real ELF sibling of a channel wrapper script, instead of only
  hardcoding the stable `/opt/google/chrome` path.
- `find_by_text`/`find_all_by_text` prime `DOM.getDocument` before
  `DOM.requestNode` (previously returned 0 on an unpopulated node-id space).

### Internal

- Split `page.rs` (1815 lines) into `page.rs` + `element.rs` + `keyboard.rs`.
- Every public item is now documented (`#![deny(missing_docs)]`).

## [0.4.0] - 2026-07-06

### Fixed

#### Transport
- Reassemble fragmented WebSocket frames (previously dropped, hanging the request)
- A mid-frame read timeout is now fatal instead of silently desyncing the stream
- Kill and reap Chrome on failed launch/handshake and DevTools-URL timeout so a partial launch can't orphan a process
- `Error` Display now surfaces the underlying io cause

#### Stealth
- A single `Fingerprint` now drives the UA, `Sec-CH-UA*` client-hint metadata, `navigator.platform`, WebGL and the injected script — previously hardcoded values contradicted the UA (e.g. `MacIntel` on a Windows UA)
- Added `Function.prototype.toString` native masking; stable `navigator.plugins` reference; deterministic canvas/audio noise
- Removed the `__eoka_pending_requests` page beacon and the page-breaking `Image` naturalHeight hack

#### Binary patcher
- Resolve the real ELF next to a channel wrapper — **fixes Chrome Beta/Dev, which `find_chrome` could not locate at all**
- Stable content-addressed cache (no ~400MB re-copy/re-patch per launch); verification excludes non-rewritten patterns

#### Cookies
- Percent-encode CR/LF and sanitize cookie names (closes a header-injection hole)
- Host-only cookies no longer leak to subdomains (RFC 6265)

#### Page / network capture
- Cache the document node so `find()` no longer invalidates previously-returned element handles
- `goto` waits for load; `wait_for_hidden` handles `display:none`; `\0` escapes as `\x00`
- Retain completed requests, keep the original entry across redirects, non-blocking event emit, O(1) eviction

### Added
- `Session::set_user_agent_full` with client-hint metadata
- `BoxModel::try_center` (fallible center)
- 44 regression/unit tests

### Changed

#### Behavior
- `Element::center` now errors (`ElementNotVisible`) instead of returning `(0.0, 0.0)` and clicking the viewport corner

#### Deprecated
- `BoxModel::center` — use `try_center`

---

## [0.2.1] - 2025-01-26

### Fixed

#### Race Conditions
- `find_by_text_match` and `find_all_by_text` now use unique marker IDs to prevent race conditions between concurrent calls

#### Security
- Added comprehensive JavaScript string escaping (handles `\`, `'`, `"`, `` ` ``, `\n`, `\r`, `${}`)
- `evaluate_in_frame` now uses `Function` constructor instead of `eval()` (CSP-safe)

#### Code Quality
- Extracted `handle_try_result` helper to reduce duplication in try-click methods
- Element inspection methods now use `eval_on_element` helper with focus restoration
- `Element::text()` no longer changes focus as a side effect

#### Bug Fixes
- `bounding_box()` now correctly handles rotated/transformed elements using min/max of quad points
- `debug_screenshot()` now respects `StealthConfig::debug_dir`
- `find_all_by_text` now always cleans up markers, even on errors

### Changed

#### Breaking Changes
- `Element::is_visible()` now returns `Result<bool>` instead of `bool` to distinguish between "not visible" and "network error"
- `PageState` counts (`input_count`, `button_count`, etc.) changed from `i32` to `u32`

#### API Changes
- Added `#[must_use]` attributes to `try_click*`, `exists`, `text_exists`, `is_visible`
- Removed non-functional `find_in_frame` method (use `evaluate_in_frame` instead)

---

## [0.2.0] - 2025-01-26

### Added

#### Text-Based Element Finding
- `find_by_text(text)` - Find element by text content (prioritizes interactive elements)
- `find_by_text_match(text, TextMatch)` - Find with matching strategy (Exact, Contains, StartsWith, EndsWith)
- `find_all_by_text(text)` - Find all elements matching text
- `text_exists(text)` - Check if text exists without error
- `TextMatch` enum for flexible text matching strategies

#### Selector Fallback Chains
- `find_any(&[selectors])` - Try multiple selectors, return first match
- `wait_for_any(&[selectors], timeout)` - Wait for any selector to appear
- `wait_for_any_visible(&[selectors], timeout)` - Wait for any selector to be visible

#### Click Improvements
- `click_by_text(text)` - Click element by visible text
- `human_click_by_text(text)` - Human-like click by text
- `try_click(selector)` - Returns `Ok(false)` instead of error when not found/visible
- `try_click_by_text(text)` - Try-click by text
- `try_human_click(selector)` - Try human-click
- `try_human_click_by_text(text)` - Try human-click by text

#### Form Filling
- `fill(selector, value)` - Clear field and type value
- `human_fill(selector, value)` - Human-like clear and type

#### Wait Helpers
- `wait_for_visible(selector, timeout)` - Wait for element to be rendered and clickable
- `wait_for_text(text, timeout)` - Wait for text to appear
- `wait_for_text_hidden(text, timeout)` - Wait for text to disappear
- `wait_for_url_contains(pattern, timeout)` - Wait for URL pattern
- `wait_for_url_change(timeout)` - Wait for any URL change
- `wait_for_network_idle(idle_ms, timeout)` - Wait for no pending fetch/XHR requests

#### Element Inspection
- `Element::is_visible()` - Check if element has computable box model
- `Element::bounding_box()` - Get element's bounding box
- `Element::get_attribute(name)` - Get attribute value
- `Element::tag_name()` - Get tag name (div, a, button, etc.)
- `Element::is_enabled()` - Check if not disabled
- `Element::is_checked()` - Check checkbox/radio state
- `Element::value()` - Get input value
- `Element::css(property)` - Get computed CSS property
- `Element::scroll_into_view()` - Scroll element into viewport

#### Frame/Iframe Support
- `frames()` - List all frames on page
- `evaluate_in_frame(frame_selector, js)` - Execute JS inside iframe
- `FrameInfo` struct with id, url, name

#### Retry Operations
- `with_retry(attempts, delay_ms, operation)` - Retry flaky operations

#### Debug Helpers
- `debug_screenshot(prefix)` - Save timestamped screenshot
- `debug_state()` - Get `PageState` with element counts
- `PageState` struct with url, title, input/button/link/form counts
- `BoundingBox` struct with x, y, width, height

#### Configuration
- `StealthConfig::debug` - Enable debug mode
- `StealthConfig::debug_dir` - Directory for debug screenshots
- `StealthConfig::debug()` - Preset for debug configuration

### Improved

#### Better Error Messages
- `ElementNotVisible` - "exists in DOM but not rendered" (replaces cryptic CDP errors)
- `ElementNotInteractive` - Element cannot be interacted with
- `RetryExhausted` - After N retry attempts
- `FrameNotFound` - Frame/iframe not found
- `Error::is_not_visible()` - Check if error is visibility-related
- `Error::clarify(selector)` - Convert CDP errors to friendly messages

#### Text Matching
- `find_by_text()` now prioritizes interactive elements (a, button, input) over static elements
- Two-pass search: interactive elements first, then static elements

#### Try-Click Methods
- Now catch both `ElementNotFound` AND CDP box model errors
- Return `Ok(false)` for invisible elements instead of error

### Documentation
- Comprehensive README with real-world login example
- Full API reference for all new methods
- Recipes section for common patterns
- Error handling documentation

---

## [0.1.0] - 2025-01-26

### Added

- Initial release of eoka stealth browser automation library
- Custom CDP transport with built-in command filtering (blocks detectable commands like `Runtime.enable`)
- 15 JavaScript evasion scripts:
  - WebDriver property interception via Proxy
  - Navigator plugins/mimeTypes spoofing
  - Chrome runtime properties
  - Permissions API consistency fixes
  - Battery API on Navigator.prototype
  - WebGL vendor/renderer masking
  - Canvas noise injection
  - Audio fingerprint protection
  - iframe contentWindow fixes
  - Broken image dimension hiding
  - CDP property cleanup
  - WebRTC IP leak prevention
  - Speech synthesis voices spoofing
  - Media devices enumeration
  - Bluetooth API presence
- Human simulation with Bezier curve mouse movements and variable typing delays
- Chrome binary patching to remove automation strings (`$cdc_`, `webdriver`)
- Fingerprint generation (realistic User-Agent, screen dimensions)
- HTTP request capture via CDP Network domain with event streaming (`NetworkWatcher`)
- Screenshot capture with optional annotations (`annotate` feature)
- Session/cookie export for persistence
- GitHub Actions CI workflow (test, clippy, fmt, docs)
- 15 integration tests for CDP commands (browser launch, navigation, screenshots, etc.)

### Features

- `default` - Core functionality
- `annotate` - Screenshot annotations with numbered boxes on interactive elements

### Detection Test Results

- bot.sannysoft.com: All tests pass (including WebDriver New)
- arh.antoinevastel.com/bots/areyouheadless: Not detected
- bot-detector.rebrowser.net: 6/6 tests pass
- browserleaks.com: Clean fingerprint
