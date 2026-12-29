//! Text for the editors that pages build themselves: ones that fill an iframe,
//! ones that keep a document of their own, and code editors.

use std::time::Duration;

use crate::support::{self, HttpFixture, Response};
use eoka::{
    Action, Browser, ErrorCode, Expectation, Frame, FrameId, InputMode, LocatorSpec, Mode, Page,
};

/// An iframe whose whole `<body>` is the editor, as `TinyMCE` draws it. The
/// body is the active element of its document while another frame has the focus.
///
/// `/top?a,b` has a title field and an iframe on `a`, with a field and an iframe
/// on `b`, whose `<body>` is the editor. `/design?a,b` turns that one into an
/// editor with `designMode`.
async fn fixture() -> HttpFixture {
    let mut fixture = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        let (kind, hosts) = request.target.split_once('?').unwrap_or_default();
        let Some((host, rest)) = hosts.split_once(',') else {
            return Response::html(match kind {
                "/design" => "<body>Old<script>document.designMode='on'</script></body>",
                "/top" => "<body contenteditable>Old</body>",
                _ => "",
            });
        };
        Response::html(&format!(
            "<input id=field><iframe style='display:block;width:500px;height:300px' \
             src='http://{host}:{port}{kind}?{rest}'></iframe>"
        ))
    })
    .await;
    fixture.url = format!("http://a.test:{}", fixture.port());
    fixture
}

/// The page's frames from the top down, once `depth` of them have loaded.
async fn frames(page: &Page, depth: usize) -> Vec<FrameId> {
    let wait = async {
        loop {
            let frames = page.frames().await.unwrap_or_default();
            let mut loaded = Vec::new();
            for frame in &frames {
                let complete = page
                    .eval::<bool>("location.host !== '' && document.readyState === 'complete'")
                    .frame(Frame::Id(frame.info.id.clone()))
                    .await;
                if complete.unwrap_or(false) {
                    loaded.push(frame.info.id.clone());
                }
            }
            if loaded.len() == depth {
                return loaded;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), wait)
        .await
        .expect("the iframes did not load")
}

/// What each frame's field, or the editor in the last one, holds.
async fn texts(page: &Page, frames: &[FrameId]) -> Vec<String> {
    let mut texts = Vec::new();
    for frame in frames {
        let text = page
            .eval::<String>("document.querySelector('#field')?.value ?? document.body.innerText")
            .frame(Frame::Id(frame.clone()))
            .await
            .unwrap();
        texts.push(text.replace('\u{a0}', " ").trim_end().to_owned());
    }
    texts
}

/// Fills and types into the title and the editor in turn, with every other
/// field watched.
async fn check(page: &Page, depth: usize, mode: InputMode, case: &str) {
    let frames = frames(page, depth).await;
    let field = |n: usize| LocatorSpec::css("#field").in_frame(frames[n].clone());
    let editor = LocatorSpec::css("body").in_frame(frames[depth - 1].clone());
    let fill = |target: LocatorSpec, value: &str| {
        page.act(Action::Fill {
            target,
            value: value.into(),
            input_mode: Some(mode),
        })
    };
    let type_x = || {
        page.act(Action::Type {
            target: Some(editor.clone()),
            text: "x".into(),
            input_mode: Some(mode),
        })
    };
    let mut want = vec![String::new(); depth];

    // The first input of all, which finds a background tab without the focus.
    type_x().await.expect(case);
    fill(field(0), "Ab").await.expect(case);
    type_x().await.expect(case);
    want[0] = "Ab".into();
    let typed = texts(page, &frames).await;
    assert_eq!(typed[..depth - 1], want[..depth - 1], "{case}: typed");
    let left = typed[depth - 1].replace('x', "");
    assert_eq!((&*left, typed[depth - 1].len()), ("Old", 5), "{case}");

    for n in 0..depth - 1 {
        fill(field(n), "cd").await.expect(case);
        want[n] = "cd".into();
        let body = format!("no{n}");
        fill(editor.clone(), &body).await.expect(case);
        want[depth - 1] = body;
        assert_eq!(texts(page, &frames).await, want, "{case}: filled {n}");
    }
}

async fn open(browser: &Browser, url: &str, background: bool) -> Page {
    let page = browser.new_page(url).await.unwrap();
    if background {
        let front = browser.new_page("about:blank").await.unwrap();
        front.mouse().click(5.0, 5.0).await.unwrap();
    }
    page
}

#[tokio::test]
#[ignore = "requires Chrome; local iframe fixture"]
async fn text_for_an_editor_that_fills_an_iframe_goes_nowhere_else() {
    let server = fixture().await;
    let stealth = support::site_isolated_browser().await;
    // Its background tabs do not have the focus, as `document.hasFocus()` says.
    let plain = support::launch(|c| {
        c.mode = Mode::Plain;
        c.launch.extra_args.extend([
            "--host-resolver-rules=MAP *.test 127.0.0.1".into(),
            "--no-proxy-server".into(),
            "--site-per-process".into(),
        ]);
    })
    .await;
    for (n, hosts) in [
        "a.test,",            // same origin
        "b.test,",            // another process
        "sub.a.test,",        // another origin in the page's process
        "a.test,a.test,",     // nested
        "b.test,b.test,",     // nested in another process
        "b.test,a.test,",     // the page's process again, below another
        "a.test,sub.a.test,", // another origin, nested
    ]
    .into_iter()
    .enumerate()
    {
        // A person's pace takes seconds a page, and clicks the same way in all.
        let human = matches!(n, 0 | 1 | 2 | 5).then_some((InputMode::Human, n % 2 == 1));
        let machine = [
            (InputMode::Sequential, false),
            (InputMode::Sequential, true),
            (InputMode::Bulk, true),
        ];
        for (mode, background) in human.into_iter().chain(machine) {
            let kind = if n % 2 == 0 { "top" } else { "design" };
            let url = format!("{}/{kind}?{hosts}", server.url);
            let browser = if mode == InputMode::Human {
                &stealth
            } else {
                &plain
            };
            let page = open(browser, &url, background).await;
            let case = format!("{kind} {hosts} {mode:?}, background: {background}");
            check(&page, hosts.matches(',').count() + 1, mode, &case).await;
            browser.close_tab(page.target_id()).await.unwrap();
        }
    }
    stealth.close().await.unwrap();
    plain.close().await.unwrap();
}

/// A page with one iframe on the other host: six one-character boxes that pass
/// the focus on as they are filled.
#[tokio::test]
#[ignore = "requires Chrome; local iframe fixture"]
async fn a_code_follows_the_focus_from_box_to_box_in_an_iframe() {
    let server = HttpFixture::start(|request| async move {
        let port = request.headers["host"].rsplit(':').next().unwrap();
        Response::html(&match request.target.split_once('?') {
            Some((_, host)) => format!("<input id=field><iframe src='http://{host}:{port}/'></iframe>"),
            None => "<div id=row></div><script>
                row.innerHTML = '<input class=box maxlength=1 style=\"width:30px\">'.repeat(6);
                const all = [...document.querySelectorAll('.box')];
                all.forEach((b, i) => b.addEventListener('input', () => { if (b.value) all[i + 1]?.focus() }));
                </script>"
                .to_owned(),
        })
    })
    .await;
    let browser = support::site_isolated_browser().await;
    for host in ["a.test", "b.test"] {
        let url = format!("http://a.test:{}/top?{host}", server.port());
        let page = browser.new_page(&url).await.unwrap();
        let frames = frames(&page, 2).await;
        let frame = Frame::Id(frames[1].clone());
        for (mode, fill) in [
            (InputMode::Sequential, true),
            (InputMode::Sequential, false),
            (InputMode::Human, true),
        ] {
            page.eval("document.querySelectorAll('.box').forEach(b => b.value = '')")
                .frame(frame.clone())
                .discard()
                .await
                .unwrap();
            let target = LocatorSpec::css(".box:first-child").in_frame(frames[1].clone());
            let action = if fill {
                Action::Fill {
                    target,
                    value: "123456".into(),
                    input_mode: Some(mode),
                }
            } else {
                Action::Type {
                    target: Some(target),
                    text: "123456".into(),
                    input_mode: Some(mode),
                }
            };
            let result = page.act(action).await;
            let held: String = page
                .eval("[...document.querySelectorAll('.box')].map(b => b.value).join('')")
                .frame(frame.clone())
                .await
                .unwrap();
            assert_eq!(held, "123456", "{host} {mode:?} fill: {fill}: {result:?}");
            result.unwrap();
        }
    }
    browser.close().await.unwrap();
}

async fn plain_browser() -> Browser {
    support::launch(|c| c.mode = Mode::Plain).await
}

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn an_edit_context_is_an_editable_focus() {
    let server = HttpFixture::html(
        "<div id=e tabindex=0 style='width:300px;height:50px'></div><button id=b>B</button><p id=out></p><script>
         const context = e.editContext = new EditContext();
         context.ontextupdate = () => { out.textContent = context.text; };</script>",
    )
    .await;
    let browser = plain_browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("#b").focus().await.unwrap();
    let refused = page.act(Action::insert_text("x")).await.unwrap_err();
    assert_eq!(refused.code(), ErrorCode::InputState);
    page.locator("#e").click().await.unwrap();
    page.act(Action::insert_text("let a = 1;"))
        .expect(Expectation::text("#out", "let a = 1;"))
        .await
        .unwrap();
    browser.close().await.unwrap();
}

/// An editor with a document of its own, `lines`, drawn after each edit. Like
/// Slate it cancels every edit of Chrome's, holds an empty line open with a
/// zero-width character, draws its placeholder inside, ignores an insertion of
/// nothing and keeps an inserted line break inside the paragraph.
const DOCUMENT_EDITOR: &str =
    "<div id=e contenteditable style='white-space:pre-wrap'></div><script>
    let lines = ['Old text'], keys = 0;
    const draw = () => {
        const rows = lines.map(line => {
            const row = document.createElement('div');
            if (line) row.textContent = line; else row.innerHTML = '<span>\\ufeff<br></span>';
            return row;
        });
        if (lines.join('') === '' && lines.length === 1) {
            rows[0].insertAdjacentHTML('afterbegin',
                '<span data-slate-placeholder contenteditable=false>Write here</span>');
        }
        e.replaceChildren(...rows);
        getSelection().selectAllChildren(rows.at(-1));
        getSelection().collapseToEnd();
    };
    draw();
    e.onkeydown = () => { keys++; };
    e.onbeforeinput = event => {
        event.preventDefault();
        if (event.inputType === 'insertText' && !event.data) return;
        if (!getSelection().isCollapsed) lines = [''];
        if (event.inputType === 'insertText') lines[lines.length - 1] += event.data;
        if (event.inputType === 'insertParagraph') lines.push('');
        draw();
    };</script>";

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn an_editor_that_ignores_empty_insertions_is_cleared_and_may_hold_blank_lines() {
    let server = HttpFixture::html(DOCUMENT_EDITOR).await;
    let browser = support::browser().await;
    for mode in [InputMode::Human, InputMode::Sequential, InputMode::Bulk] {
        let page = browser.new_page(&server.url).await.unwrap();
        for value in ["", "a\n\nb", ""] {
            if mode == InputMode::Bulk && !value.is_empty() {
                continue;
            }
            page.act(Action::Fill {
                target: "#e".into(),
                value: value.into(),
                input_mode: Some(mode),
            })
            .await
            .unwrap_or_else(|error| panic!("{mode:?} {value:?}: {error}"));
            let lines: Vec<String> = page.eval("lines").await.unwrap();
            assert_eq!(lines.join("\n"), value, "{mode:?}");
        }
        browser.close_tab(page.target_id()).await.unwrap();
    }
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn many_lines_reach_an_editor_as_paragraphs_with_a_key_per_line() {
    let server = HttpFixture::html(DOCUMENT_EDITOR).await;
    let browser = plain_browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    let text: Vec<String> = (0..60)
        .map(|n| match n % 3 {
            0 => format!("line {n}"),
            1 => format!("    if a  b {n}"),
            _ => String::new(),
        })
        .collect();
    page.locator("#e").fill(text.join("\n")).await.unwrap();
    let (lines, keys): (Vec<String>, u32) = page.eval("[lines, keys]").await.unwrap();
    assert_eq!(lines, text);
    // Enter for each line break and a space for each gap in a line.
    assert_eq!(keys, 59 + 20);

    // A mode that is asked for presses every key.
    page.act(Action::Fill {
        target: "#e".into(),
        value: "ab\nc".into(),
        input_mode: Some(InputMode::Sequential),
    })
    .await
    .unwrap();
    let (lines, all): (Vec<String>, u32) = page.eval("[lines, keys]").await.unwrap();
    assert_eq!((lines, all - keys), (vec!["ab".into(), "c".into()], 4));
    browser.close().await.unwrap();
}

/// Like `CodeMirror`: Enter indents the next line, and of more than ten lines
/// only the first and the last three are drawn.
const CODE_EDITOR: &str = "<div id=e class=cm-content contenteditable style='white-space:pre'><div>old</div></div><script>
    let text = 'old';
    const draw = () => {
        const lines = text.split('\\n').map(line => {
            const row = document.createElement('div');
            if (line) row.textContent = line; else row.innerHTML = '<br>';
            return row;
        });
        if (lines.length > 10) {
            const gap = document.createElement('div');
            gap.className = 'cm-gap';
            gap.style.height = '200px';
            lines.splice(3, lines.length - 6, gap);
        }
        e.replaceChildren(...lines);
        getSelection().selectAllChildren(e);
        getSelection().collapseToEnd();
    };
    e.onbeforeinput = event => {
        event.preventDefault();
        if (!getSelection().isCollapsed) text = '';
        text += event.inputType === 'insertParagraph' ? '\\n' + (text ? '    ' : '') : event.data ?? '';
        if (window.spoil) text = text.replace('last', 'lost');
        draw();
    };</script>";

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn code_keeps_its_indentation_and_its_undrawn_lines_are_no_mismatch() {
    let server = HttpFixture::html(CODE_EDITOR).await;
    let long = format!("{}last", "if a:\n    b\n\n".repeat(20));
    for browser in [plain_browser().await, support::browser().await] {
        let page = browser.new_page(&server.url).await.unwrap();
        for code in ["if a:\n  b\nelse:\n  c", "\r\nif a:\r\n  b", &long] {
            page.locator("#e").fill(code).await.unwrap();
            let text = page.eval::<String>("text").await.unwrap();
            assert_eq!(text, code.replace("\r\n", "\n"));
        }
        // What is drawn still has to agree.
        page.eval::<bool>("window.spoil = true").await.unwrap();
        let error = page.locator("#e").fill(&*long).await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ValueMismatch);
        browser.close().await.unwrap();
    }
}

/// Like Trix, draws a new line a frame after Enter; what comes before that
/// lands on another one.
const LATE_LINES: &str = "<trix-editor id=e contenteditable style='display:block;white-space:pre-wrap;min-height:40px'></trix-editor><script>
    let text = '', late = false;
    const draw = () => { e.textContent = text; getSelection().selectAllChildren(e); getSelection().collapseToEnd(); };
    e.onbeforeinput = event => {
        event.preventDefault();
        if (!getSelection().isCollapsed) text = '';
        if (event.inputType === 'insertParagraph') { text += '\\n'; late = true; setTimeout(() => { late = false; }, 100); }
        else text += (late ? '\\n' : '') + (event.data ?? event.dataTransfer?.getData('text/plain') ?? '');
        draw();
    };</script>";

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn lines_filled_into_trix_do_not_outrun_its_enter() {
    let server = HttpFixture::html(LATE_LINES).await;
    let browser = plain_browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    for lines in ["one\ntwo\nthree", "a\n\nb"] {
        page.locator("#e").fill(lines).await.unwrap();
        assert_eq!(page.eval::<String>("text").await.unwrap(), lines);
    }
    browser.close().await.unwrap();
}

const TYPED: &str = "<div id=e contenteditable style='white-space:pre-wrap;min-height:40px'></div><textarea id=t></textarea>
    <div id=c class=cm-content contenteditable style='min-height:20px'></div><script>
    const pressed = [];
    onkeydown = event => { if (!event.ctrlKey && !event.metaKey && event.key.length < 6 && event.key !== 'Meta') pressed.push(event.key); };</script>";

/// Only an editor known to need it gets its lines at once.
#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn a_person_still_types_lines_into_any_other_field() {
    let server = HttpFixture::html(TYPED).await;
    let browser = support::browser().await;
    let page = browser.new_page(&server.url).await.unwrap();
    page.locator("#e").fill("a\n b").await.unwrap();
    page.locator("#t").fill("a\n b").await.unwrap();
    page.locator("#c").fill("ab").await.unwrap();
    let keys: Vec<String> = page.eval("pressed").await.unwrap();
    let lines = ["a", "Enter", " ", "b"];
    let expected: Vec<_> = lines.iter().chain(&lines).chain(&["a", "b"]).collect();
    assert_eq!(keys.iter().collect::<Vec<_>>(), expected);
    browser.close().await.unwrap();
}

/// Like a date field of React Aria: each part takes digits, starts anew on the
/// next fill, and shows its number with leading zeros or, for `h`, on a clock
/// of twelve hours. `stuck` ignores what is typed.
const DATE_PARTS: &str = "<style>div{min-width:40px;min-height:20px}</style>
    <div id=day role=spinbutton contenteditable aria-valuemax=31 aria-valuenow=12>12</div>
    <div id=h role=spinbutton contenteditable aria-valuemax=23 aria-valuenow=20>8 PM</div>
    <div id=stuck role=spinbutton contenteditable aria-valuemax=31 aria-valuenow=12>12</div>
    <div id=none role=spinbutton contenteditable>--</div><script>
    for (const part of document.querySelectorAll('div')) {
        let typed = '';
        part.onfocus = () => { typed = ''; };
        part.onbeforeinput = event => {
            event.preventDefault();
            if (part.id === 'stuck' || part.id === 'none' || !/^\\d$/.test(event.data)) return;
            typed = Number(typed + event.data) > part.ariaValueMax ? event.data : typed + event.data;
            part.ariaValueNow = Number(typed);
            part.textContent = part.id === 'h' ? `${Number(typed) % 12 || 12} AM` : typed.padStart(2, '0');
        };
    }</script>";

#[tokio::test]
#[ignore = "requires Chrome; local editor fixture"]
async fn a_date_part_counts_by_its_number_not_by_how_it_shows() {
    let server = HttpFixture::html(DATE_PARTS).await;
    for browser in [plain_browser().await, support::browser().await] {
        let page = browser.new_page(&server.url).await.unwrap();
        for (part, value, shown) in [
            ("#day", "7", "07"),
            ("#day", "21", "21"),
            ("#h", "5", "5 AM"),
        ] {
            page.locator(part).fill(value).await.unwrap();
            let text = page.locator(part).element().await.unwrap().text().await;
            assert_eq!(text.unwrap(), shown);
        }
        // Another number, no number, and one the page did not take still fail.
        for (part, value) in [
            ("#day", "45"),
            ("#day", "x"),
            ("#stuck", "7"),
            ("#none", "7"),
        ] {
            let error = page.locator(part).fill(value).await.unwrap_err();
            assert_eq!(error.code(), ErrorCode::ValueMismatch, "{part} {value}");
        }
        browser.close().await.unwrap();
    }
}
