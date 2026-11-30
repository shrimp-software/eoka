use crate::support::HttpFixture;
use serde_json::{json, Value};
use std::time::Duration;

#[tokio::test]
#[ignore = "requires Chrome; disposable canvas document"]
async fn pixel_readback_matches_both_png_exports_without_mutating_the_source() {
    for spoof in [true, false] {
        let browser = eoka::Browser::launch_with(|c| {
            c.patch_binary = false;
            c.fingerprint_spoofing = spoof;
        })
        .await
        .unwrap();
        let page = browser
            .new_page("data:text/html,<body><p id=ready>canvas fixture</p></body>")
            .await
            .unwrap();
        page.wait_for("#ready", Duration::from_millis(10_000))
            .await
            .unwrap();
        let tree: Value = page
            .session()
            .send("Page.getFrameTree", &json!({}))
            .await
            .unwrap();
        let world: Value = page
            .session()
            .send(
                "Page.createIsolatedWorld",
                &json!({
                    "frameId":tree["frameTree"]["frame"]["id"],"worldName":"canvas-fixture"
                }),
            )
            .await
            .unwrap();
        for (width, height) in [(4, 1), (13, 7)] {
            let expression = format!(
                r#"(async () => {{
                const c = document.createElement('canvas');
                c.id = 'fixture'; c.width = {width}; c.height = {height};
                document.body.replaceChildren(c);
                const ctx = c.getContext('2d');
                ctx.fillStyle = 'rgb(100,50,25)'; ctx.fillRect(0,0,c.width,c.height);
                if (c.height > 1) {{
                    ctx.clearRect(0,0,1,1);
                    ctx.clearRect(1,0,1,1);
                    ctx.fillStyle = 'rgba(100,50,25,0.5)'; ctx.fillRect(1,0,1,1);
                }}
                const before = Array.from(ctx.getImageData(0,0,c.width,c.height).data);
                const url = c.toDataURL();
                const blob = await new Promise(resolve => c.toBlob(resolve));
                const blobURL = await new Promise(resolve => {{const r = new FileReader();r.onload=()=>resolve(r.result);r.readAsDataURL(blob);}});
                const after = Array.from(ctx.getImageData(0,0,c.width,c.height).data);
                let error;
                try {{ ctx.getImageData(0,0,0,1); }} catch(e) {{ error = e.name; }}
                return {{before, after, url, blobURL, error}};
            }})()"#
            );
            let output: Value = page.evaluate(&expression).await.unwrap();
            assert_eq!(output["before"], output["after"]);
            assert_eq!(output["error"], "IndexSizeError");
            let expression = format!(
                r#"(async () => {{
                const source = document.querySelector('#fixture');
                const original = Array.from(source.getContext('2d').getImageData(0,0,source.width,source.height).data);
                const decode = async url => {{
                    const img = new Image(); img.src = url; await img.decode();
                    const c = document.createElement('canvas'); c.width=source.width;c.height=source.height;
                    const ctx=c.getContext('2d'); ctx.drawImage(img,0,0);
                    return Array.from(ctx.getImageData(0,0,c.width,c.height).data);
                }};
                return {{original, url:await decode({}), blob:await decode({})}};
            }})()"#,
                output["url"], output["blobURL"]
            );
            let native: Value = page.session().send("Runtime.evaluate", &json!({
                "contextId":world["executionContextId"],"expression":expression,"awaitPromise":true,"returnByValue":true
            })).await.unwrap();
            let native = &native["result"]["value"];
            assert_eq!(output["before"], native["url"], "toDataURL, spoof={spoof}");
            assert_eq!(output["before"], native["blob"], "toBlob, spoof={spoof}");
            if spoof {
                assert_ne!(native["original"], output["before"]);
            } else {
                assert_eq!(native["original"], output["before"]);
            }
            let original = native["original"].as_array().unwrap();
            for pixel in original.chunks_exact(4).skip(width as usize) {
                assert_eq!(
                    pixel,
                    &[json!(100), json!(50), json!(25), json!(255)],
                    "export mutated the original canvas"
                );
            }
        }
        browser.close().await.unwrap();
    }
}

const OFFSCREEN_PROBE: &str = r#"(async () => {
  const draw = (ctx) => { ctx.fillStyle = 'rgb(100,50,25)'; ctx.fillRect(0, 0, 13, 7); };
  const read = (ctx) => Array.from(ctx.getImageData(0, 0, 13, 7).data);
  const asURL = (blob) => new Promise(resolve => { const r = new FileReader(); r.onload = () => resolve(r.result); r.readAsDataURL(blob); });
  const element = document.createElement('canvas');
  element.width = 13; element.height = 7;
  draw(element.getContext('2d'));
  const offscreen = new OffscreenCanvas(13, 7);
  draw(offscreen.getContext('2d'));
  const source = `onmessage = async () => {
    const canvas = new OffscreenCanvas(13, 7);
    const ctx = canvas.getContext('2d');
    ctx.fillStyle = 'rgb(100,50,25)'; ctx.fillRect(0, 0, 13, 7);
    const pixels = Array.from(ctx.getImageData(0, 0, 13, 7).data);
    const url = new FileReaderSync().readAsDataURL(await canvas.convertToBlob());
    postMessage({ pixels, url });
  };`;
  const worker = new Worker(URL.createObjectURL(new Blob([source], { type: 'text/javascript' })));
  const fromWorker = await new Promise(resolve => { worker.onmessage = (e) => resolve(e.data); worker.postMessage(0); });
  worker.terminate();
  return {
    element: read(element.getContext('2d')),
    offscreen: read(offscreen.getContext('2d')),
    offscreenURL: await asURL(await offscreen.convertToBlob()),
    worker: fromWorker.pixels,
    workerURL: fromWorker.url,
  };
})()"#;

/// Regression: canvas noise covered only `HTMLCanvasElement`, so an
/// `OffscreenCanvas` in the page or in a worker read back unnoised pixels
/// that contradicted the page's canvas.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn offscreen_and_worker_canvases_match_the_page_canvas() {
    let fixture = HttpFixture::html("<!doctype html><title>offscreen</title>").await;
    for spoof in [true, false] {
        let browser = eoka::Browser::launch_with(|c| {
            c.patch_binary = false;
            c.fingerprint_spoofing = spoof;
        })
        .await
        .unwrap();
        let page = browser.new_page(&fixture.url).await.unwrap();
        let output: Value = page.evaluate(OFFSCREEN_PROBE).await.unwrap();
        let tree: Value = page
            .session()
            .send("Page.getFrameTree", &json!({}))
            .await
            .unwrap();
        let world: Value = page
            .session()
            .send(
                "Page.createIsolatedWorld",
                &json!({"frameId":tree["frameTree"]["frame"]["id"],"worldName":"offscreen-fixture"}),
            )
            .await
            .unwrap();
        let expression = format!(
            r#"(async () => {{
            const read = async url => {{
                const img = new Image(); img.src = url; await img.decode();
                const c = document.createElement('canvas'); c.width = 13; c.height = 7;
                const ctx = c.getContext('2d'); ctx.drawImage(img, 0, 0);
                return Array.from(ctx.getImageData(0, 0, 13, 7).data);
            }};
            const c = new OffscreenCanvas(13, 7); const ctx = c.getContext('2d');
            ctx.fillStyle = 'rgb(100,50,25)'; ctx.fillRect(0, 0, 13, 7);
            return {{
                original: Array.from(ctx.getImageData(0, 0, 13, 7).data),
                offscreenURL: await read({}),
                workerURL: await read({}),
            }};
        }})()"#,
            output["offscreenURL"], output["workerURL"]
        );
        let native: Value = page
            .session()
            .send(
                "Runtime.evaluate",
                &json!({"contextId":world["executionContextId"],"expression":expression,"awaitPromise":true,"returnByValue":true}),
            )
            .await
            .unwrap();
        browser.close().await.unwrap();
        let native = &native["result"]["value"];
        let pixels = &output["element"];
        assert_eq!(&output["offscreen"], pixels, "offscreen, spoof={spoof}");
        assert_eq!(&output["worker"], pixels, "worker, spoof={spoof}");
        assert_eq!(
            &native["offscreenURL"], pixels,
            "convertToBlob, spoof={spoof}"
        );
        assert_eq!(
            &native["workerURL"], pixels,
            "worker convertToBlob, spoof={spoof}"
        );
        if spoof {
            assert_ne!(&native["original"], pixels, "spoof={spoof}");
        } else {
            assert_eq!(&native["original"], pixels, "spoof={spoof}");
        }
    }
}
