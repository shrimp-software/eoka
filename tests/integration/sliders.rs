//! Sliders that draw their own thumb around an `<input type=range>` that only
//! assistive technology is to meet, as React Aria and Streamlit do.

use crate::support::{self, HttpFixture};
use eoka::{Browser, ErrorCode, Mode, Page};
use std::time::Duration;

/// The page learns of each `moved` value, but uses only a `done` one: after an
/// arrow key or a drag. Left and Right swap in right-to-left text. `#deaf`
/// handles no key, and `#tens` takes whole tens only.
const SLIDERS: &str = "<!doctype html><style>
    .track{position:relative;width:200px;height:10px;margin:30px;background:silver}
    .thumb{position:absolute;width:20px;height:20px;top:-5px;transform:translateX(-50%);background:red}
    .clip{position:absolute;width:1px;height:1px;margin:-1px;overflow:hidden;clip:rect(0,0,0,0)}
    </style><p id=last>Sliders</p>
    <div class=track id=one data-values=20 data-min=0 data-max=100 data-step=1></div>
    <div class=track id=fine data-values=0 data-min=-1 data-max=1 data-step=0.1></div>
    <div class=track id=five data-values=8 data-min=3 data-max=28 data-step=5></div>
    <div class=track id=two data-values=20,80 data-min=0 data-max=100 data-step=1></div>
    <div class=track id=rtl dir=rtl data-values=20 data-min=0 data-max=100 data-step=1></div>
    <div class=track id=deaf data-values=20 data-min=0 data-max=100 data-step=1></div>
    <div class=track id=tens data-values=20 data-min=0 data-max=100 data-step=1></div>
    <script>
    const moved = {}, done = {};
    for (const track of document.querySelectorAll('.track')) {
        const id = track.id, { min, max, step } = track.dataset, rtl = track.dir === 'rtl';
        const values = track.dataset.values.split(',').map(Number);
        const inputs = values.map((_, i) => {
            track.insertAdjacentHTML('beforeend',
                `<div class=thumb><div class=clip><input type=range id=${id}${i} step=${step}></div></div>`);
            return track.lastChild.querySelector('input');
        });
        const draw = () => inputs.forEach((input, i) => {
            input.min = values[i - 1] ?? min;
            input.max = values[i + 1] ?? max;
            input.value = values[i];
            const share = (values[i] - min) / (max - min) * 100;
            input.closest('.thumb').style.left = `${rtl ? 100 - share : share}%`;
        });
        const set = (i, value) => {
            if (id === 'tens') value = Math.round(value / 10) * 10;
            const [least, most] = [values[i - 1] ?? min, values[i + 1] ?? max].map(Number);
            values[i] = Math.min(most, Math.max(least, Number((Math.round((value - min) / step) * step + Number(min)).toFixed(3))));
            (moved[id] ??= []).push(values.join());
            draw();
        };
        draw();
        inputs.forEach((input, i) => {
            input.oninput = () => set(i, Number(input.value));
            input.onkeydown = event => {
                const by = { ArrowUp: 1, ArrowDown: -1, ArrowRight: rtl ? -1 : 1, ArrowLeft: rtl ? 1 : -1 }[event.key];
                if (!by) return;
                event.preventDefault();
                if (id === 'deaf') return;
                set(i, values[i] + by * step);
                done[id] = values.join();
            };
            const thumb = input.closest('.thumb');
            thumb.onpointerdown = event => {
                thumb.setPointerCapture(event.pointerId);
                const from = event.clientX, value = values[i];
                thumb.onpointermove = move => set(i, value + (move.clientX - from) / 200 * (max - min));
                thumb.onpointerup = () => { thumb.onpointermove = null; done[id] = values.join(); input.focus(); };
            };
            thumb.onmouseenter = () => { last.title = `over ${input.id}`; };
        });
    }</script>";

async fn browsers() -> [Browser; 2] {
    [
        support::launch(|config| config.mode = Mode::Plain).await,
        support::browser().await,
    ]
}

async fn done(page: &Page, id: &str) -> Option<String> {
    page.eval(&format!("done.{id} ?? null")).await.unwrap()
}

#[tokio::test]
#[ignore = "requires Chrome; local slider fixture"]
async fn a_slider_that_draws_its_thumb_is_set_and_the_page_uses_the_value() {
    let server = HttpFixture::html(SLIDERS).await;
    for browser in browsers().await {
        let page = browser.new_page(&server.url).await.unwrap();
        for (slider, value, used) in [
            ("one0", "64", "64"),
            ("one0", "65", "65"),
            ("one0", "0", "0"),
            ("one0", "100", "100"),
            ("one0", "1", "1"),
            ("fine0", "0.3", "0.3"),
            ("fine0", "-1", "-1"),
            ("fine0", "1", "1"),
            ("five0", "3", "3"),
            ("five0", "28", "28"),
            ("rtl0", "70", "70"),
            ("rtl0", "0", "0"),
            // Each thumb stops at the other one.
            ("two0", "60", "60,80"),
            ("two1", "60", "60,60"),
            ("two1", "90", "60,90"),
        ] {
            page.locator(format!("css:#{slider}"))
                .fill(value)
                .await
                .unwrap_or_else(|error| panic!("{slider} {value}: {error}"));
            let id = slider.trim_end_matches(['0', '1']);
            assert_eq!(done(&page, id).await.as_deref(), Some(used), "{slider}");
        }
        for (slider, value) in [("five0", "10"), ("one0", "101"), ("two0", "95")] {
            let error = page
                .locator(format!("css:#{slider}"))
                .fill(value)
                .await
                .unwrap_err();
            assert_eq!(error.code(), ErrorCode::InvalidInputValue, "{slider}");
        }
        assert_eq!(done(&page, "two").await.as_deref(), Some("60,90"));

        // One that ignores the key ends next to the value, which is no success.
        let error = page.locator("css:#deaf0").fill("50").await.unwrap_err();
        assert_eq!(error.code(), ErrorCode::ValueMismatch);
        // One that does not stop next to the value is set as it was before.
        page.locator("css:#tens0").fill("50").await.unwrap();
        assert_eq!(done(&page, "tens").await, None);
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; local slider fixture"]
async fn a_pointer_on_a_hidden_slider_input_goes_to_its_thumb() {
    let server = HttpFixture::html(SLIDERS).await;
    for browser in browsers().await {
        let page = browser.new_page(&server.url).await.unwrap();
        page.locator("css:#two1").hover().await.unwrap();
        let over = page.eval::<String>("last.title").await.unwrap();
        assert_eq!(over, "over two1");
        page.locator("css:#one0").drag(100.0, 0.0).await.unwrap();
        page.wait_until(eoka::Expectation::value("css:#one0", "70"))
            .timeout(Duration::from_secs(10))
            .await
            .unwrap();
        page.locator("css:#two0").click().await.unwrap();
        page.wait_until(eoka::Expectation::focused("css:#two0"))
            .await
            .unwrap();
        page.act(eoka::Action::press_key("ArrowRight"))
            .await
            .unwrap();
        page.wait_until(eoka::Expectation::value("css:#two0", "21"))
            .await
            .unwrap();
        browser.close().await.unwrap();
    }
}

/// Inputs that show, that lie over their drawing, that a label or a field hides
/// far from any thumb, and a colour's thumb with an input for each way it moves.
#[tokio::test]
#[ignore = "requires Chrome; local slider fixture"]
async fn other_range_inputs_get_no_key_and_no_other_event() {
    let server = HttpFixture::html(
        "<!doctype html><style>.clip{position:absolute;width:1px;height:1px;overflow:hidden}
         .thumb{position:absolute;width:20px;height:20px}</style>
         <input type=range id=shown>
         <div style='position:relative;width:200px;height:20px'><input type=range id=over style='position:absolute;width:100%;opacity:0'></div>
         <div style='position:relative;width:200px;height:30px'><span class=clip><input type=range id=field></span>Drawn</div>
         <label>Volume <span class=clip><input type=range id=labelled></span></label>
         <div class=thumb><div class=clip><input type=range id=both><input type=range></div></div>
         <div class=thumb><span class=clip><input type=range id=beside></span><button>+</button></div>
         <script>const events = [];
         for (const type of ['keydown', 'keyup', 'input', 'change', 'focusin'])
             document.addEventListener(type, event => events.push(`${event.target.id} ${type} ${event.target.value}`));
         </script>",
    )
    .await;
    for browser in browsers().await {
        let page = browser.new_page(&server.url).await.unwrap();
        for id in ["shown", "over", "field", "labelled", "both", "beside"] {
            page.locator(format!("css:#{id}")).fill("30").await.unwrap();
            let events: Vec<String> = page.eval("events.splice(0)").await.unwrap();
            assert_eq!(
                events,
                [format!("{id} input 30"), format!("{id} change 30")]
            );
        }
        browser.close().await.unwrap();
    }
}
