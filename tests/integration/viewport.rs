use crate::support;
use base64::Engine;
use eoka::{Browser, ErrorCode, Frame, Page, ScreenshotClip, ScreenshotExtent, ScreenshotFormat};
use serde_json::{json, Value};
use std::time::Duration;

const FIXTURE: &str = "data:text/html,<meta name='viewport' content='width=device-width,initial-scale=1'><style>html,body{margin:0;overflow:hidden}div{width:100vw;height:100vh}</style><div></div>";
const METRICS: &str = r"(() => {
    const box = document.querySelector('div').getBoundingClientRect();
    return {
        width: innerWidth, height: innerHeight, scale: devicePixelRatio,
        layoutWidth: box.width, layoutHeight: box.height,
        outerWidth, outerHeight,
        screenWidth: screen.width, screenHeight: screen.height,
        availWidth: screen.availWidth, availHeight: screen.availHeight,
        resolutionMatches: matchMedia(`(resolution: ${devicePixelRatio}dppx)`).matches
    };
})()";

async fn metrics(page: &Page) -> Value {
    page.eval(METRICS).await.unwrap()
}

async fn assert_native_metrics(page: &Page, exposed: &Value) {
    let top = page.frames().await.unwrap()[0].info.id.clone();
    let mut native: Value = page.eval(METRICS).frame(Frame::Id(top)).await.unwrap();
    // The main world's screen keeps room for the platform's panel (screen.js);
    // device emulation makes Chrome's own avail size the whole screen.
    let mut exposed = exposed.clone();
    assert!(exposed["availHeight"].as_u64() <= exposed["screenHeight"].as_u64());
    exposed["availHeight"].take();
    native["availHeight"].take();
    assert_eq!(exposed, native);
    assert_eq!(exposed["resolutionMatches"], true);
}

async fn assert_capture(page: &Page, expected: (u32, u32)) {
    let before = metrics(page).await;
    let png = page.screenshot().await.unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(&png[12..16], b"IHDR");
    let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
    let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
    assert_eq!((width, height), expected);
    assert_eq!(
        metrics(page).await,
        before,
        "capture changed viewport metrics"
    );
}

async fn assert_viewport(page: &Page, width: u32, height: u32, scale: f64) {
    let measured = metrics(page).await;
    assert_eq!(measured["width"], width);
    assert_eq!(measured["height"], height);
    assert_eq!(measured["scale"], scale);
    assert_eq!(measured["layoutWidth"].as_f64().unwrap(), f64::from(width));
    assert_eq!(
        measured["layoutHeight"].as_f64().unwrap(),
        f64::from(height)
    );
    assert_native_metrics(page, &measured).await;
    assert_capture(
        page,
        (
            (f64::from(width) * scale).round() as u32,
            (f64::from(height) * scale).round() as u32,
        ),
    )
    .await;
}

#[tokio::test]
#[ignore = "requires Chrome; verifies native layout and PNG physical pixels"]
async fn configured_viewport_change_and_reset_follow_native_metrics() {
    let browser = support::pinned(|config| {
        config.viewport.width = 640;
        config.viewport.height = 360;
        config.viewport.device_scale_factor = 2.0;
        config
            .launch
            .extra_args
            .push("--force-device-scale-factor=1".into());
    })
    .await
    .unwrap();
    let page = browser.new_page(FIXTURE).await.unwrap();
    assert_viewport(&page, 640, 360, 2.0).await;

    page.set_viewport(Some(eoka::Viewport::new(800, 450).scaled(1.5)))
        .await
        .unwrap();
    assert_viewport(&page, 800, 450, 1.5).await;
    page.goto(FIXTURE).await.unwrap();
    assert_viewport(&page, 800, 450, 1.5).await;

    page.set_viewport(None).await.unwrap();
    let native = metrics(&page).await;
    assert_eq!(native["scale"], 1.0);
    assert_native_metrics(&page, &native).await;
    let native_width = native["width"].as_u64().unwrap() as u32;
    let native_height = native["height"].as_u64().unwrap() as u32;
    assert!(native_width > 0 && native_height > 0);
    assert_capture(&page, (native_width, native_height)).await;

    page.set_viewport(Some(eoka::Viewport::new(320, 200).scaled(2.0)))
        .await
        .unwrap();
    assert_viewport(&page, 320, 200, 2.0).await;
    page.clone().set_viewport(None).await.unwrap();
    assert_eq!(metrics(&page).await, native);
    page.goto(FIXTURE).await.unwrap();
    assert_eq!(metrics(&page).await, native);
    assert_capture(&page, (native_width, native_height)).await;
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; verifies live attachment preserves existing emulation"]
async fn live_attachment_preserves_metrics_until_an_explicit_page_change() {
    let owner = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let original = owner.new_page(FIXTURE).await.unwrap();
    let native = metrics(&original).await;
    original
        .set_viewport(Some(eoka::Viewport::new(640, 360).scaled(2.0)))
        .await
        .unwrap();
    assert_viewport(&original, 640, 360, 2.0).await;

    let borrowed = Browser::connect(owner.endpoint().unwrap()).await.unwrap();
    let attached = borrowed.attach_page(original.target_id()).await.unwrap();
    assert_viewport(&attached, 640, 360, 2.0).await;
    attached
        .set_viewport(Some(eoka::Viewport::new(800, 450)))
        .await
        .unwrap();
    assert_viewport(&original, 800, 450, 1.0).await;
    attached.set_viewport(None).await.unwrap();
    assert_eq!(metrics(&attached).await, native);
    assert_native_metrics(&attached, &native).await;
    let scale = native["scale"].as_f64().unwrap();
    assert_capture(
        &attached,
        (
            (native["width"].as_f64().unwrap() * scale).round() as u32,
            (native["height"].as_f64().unwrap() * scale).round() as u32,
        ),
    )
    .await;
    borrowed.close().await.unwrap();
    assert_eq!(metrics(&original).await, native);
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; invalid viewport values must fail without changing metrics or using CDP"]
async fn invalid_viewports_leave_layout_unchanged_and_validate_after_disconnect() {
    let browser = support::pinned(|config| {
        config.viewport.width = 640;
        config.viewport.height = 360;
        config.viewport.device_scale_factor = 2.0;
    })
    .await
    .unwrap();
    let page = browser.new_page(FIXTURE).await.unwrap();
    let before = metrics(&page).await;
    let invalid = [
        (0, 360, 1.0),
        (640, 0, 1.0),
        (i32::MAX as u32 + 1, 360, 1.0),
        (640, u32::MAX, 1.0),
        (640, 360, 0.0),
        (640, 360, -1.0),
        (640, 360, f64::NAN),
        (640, 360, f64::INFINITY),
        (640, 360, f64::NEG_INFINITY),
    ];
    for (width, height, scale) in invalid {
        let error = page
            .set_viewport(Some(eoka::Viewport::new(width, height).scaled(scale)))
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert_eq!(metrics(&page).await, before);
    }
    assert_capture(&page, (1280, 720)).await;
    browser.close().await.unwrap();
    for (width, height, scale) in invalid {
        let error = page
            .set_viewport(Some(eoka::Viewport::new(width, height).scaled(scale)))
            .await
            .unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
    }
}

#[tokio::test]
#[ignore = "requires Chrome; reset must clear emulation owned by a different CDP session"]
async fn fresh_attachment_reset_clears_another_sessions_override() {
    let owner = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let original = owner.new_page(FIXTURE).await.unwrap();
    let native = metrics(&original).await;
    let _: Value = original
        .session()
        .send(
            "Emulation.setDeviceMetricsOverride",
            &json!({"width":640,"height":360,"deviceScaleFactor":2,"mobile":false}),
        )
        .await
        .unwrap();
    let borrowed = Browser::connect(owner.endpoint().unwrap()).await.unwrap();
    let attached = borrowed.attach_page(original.target_id()).await.unwrap();
    let preserved = metrics(&attached).await;
    assert_eq!(preserved["width"], 640);
    assert_eq!(preserved["height"], 360);
    assert_eq!(preserved["scale"], 2.0);
    attached.set_viewport(None).await.unwrap();
    assert_eq!(metrics(&attached).await, native);
    assert_eq!(metrics(&original).await, native);
    assert_native_metrics(&attached, &native).await;
    let scale = native["scale"].as_f64().unwrap();
    let expected = (
        (native["width"].as_f64().unwrap() * scale).round() as u32,
        (native["height"].as_f64().unwrap() * scale).round() as u32,
    );
    assert_capture(&attached, expected).await;
    assert_capture(&original, expected).await;
    borrowed.close().await.unwrap();
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; verifies odd fractional-DPR capture edge pixels"]
async fn fractional_dpr_capture_preserves_right_and_bottom_edge_pixels() {
    for native_scale in [1.0, 1.25, 2.0] {
        let browser = support::pinned(|config| {
            config.stealth_mut().unwrap().fingerprint_spoofing = false;
            config.viewport.width = 801;
            config.viewport.height = 451;
            config.viewport.device_scale_factor = 1.5;
            config
                .launch
                .extra_args
                .push(format!("--force-device-scale-factor={native_scale}"));
        })
        .await
        .unwrap();
        let page = browser.new_page(FIXTURE).await.unwrap();
        page.eval(
            r"(() => {
                const canvas = document.createElement('canvas');
                canvas.width = 1000; canvas.height = 1000;
                canvas.style.cssText = 'position:absolute;left:0;top:0;width:1000px;height:1000px';
                document.body.append(canvas);
                const context = canvas.getContext('2d');
                context.fillStyle = 'rgb(20,20,240)';
                context.fillRect(0,0,1000,1000);
                context.fillStyle = 'rgb(240,20,20)';
                context.fillRect(790,0,210,1000);
                context.fillStyle = 'rgb(20,240,20)';
                context.fillRect(0,440,1000,560);
            })()",
        )
        .discard()
        .await
        .unwrap();
        let observed = metrics(&page).await;
        if native_scale == 1.25 {
            let reported_scale = observed["scale"].as_f64().unwrap();
            assert!((reported_scale - 1.5).abs() <= 1.5 * f64::from(f32::EPSILON));
            assert_native_metrics(&page, &observed).await;
            assert_capture(&page, (1202, 677)).await;
        } else {
            assert_viewport(&page, 801, 451, 1.5).await;
        }
        let before = metrics(&page).await;
        let png = page.screenshot().await.unwrap();
        let points = [(0, 100), (100, 0), (1200, 100), (100, 675), (1200, 675)];
        let pixels = screenshot_pixels(&page, &png, "image/png", &points).await;
        let (blue, red, green) = ([20, 20, 240, 255], [240, 20, 20, 255], [20, 240, 20, 255]);
        assert_eq!(
            pixels,
            json!({"width": 1202, "height": 677, "samples": [blue, blue, red, green, green]}),
            "native DPR {native_scale}"
        );
        assert_eq!(metrics(&page).await, before);
        page.set_viewport(None).await.unwrap();
        assert_eq!(metrics(&page).await["scale"], native_scale);
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; a disconnected emulation controller must not break a surviving owner"]
async fn closed_attachment_controller_allows_owner_viewport_changes() {
    let owner = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let original = owner.new_page(FIXTURE).await.unwrap();
    let native = metrics(&original).await;
    let borrowed = Browser::connect(owner.endpoint().unwrap()).await.unwrap();
    let attached = borrowed.attach_page(original.target_id()).await.unwrap();
    attached
        .set_viewport(Some(eoka::Viewport::new(640, 360).scaled(2.0)))
        .await
        .unwrap();
    assert_viewport(&original, 640, 360, 2.0).await;
    borrowed.close().await.unwrap();
    original
        .set_viewport(Some(eoka::Viewport::new(320, 200).scaled(1.5)))
        .await
        .unwrap();
    assert_viewport(&original, 320, 200, 1.5).await;
    original.set_viewport(None).await.unwrap();
    assert_eq!(metrics(&original).await, native);
    owner.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; clipped emulated capture must preserve the visible scrolled viewport"]
async fn emulated_capture_preserves_scroll_position_and_visible_content() {
    let browser = support::pinned(|config| {
        config.stealth_mut().unwrap().fingerprint_spoofing = false;
        config.viewport.width = 640;
        config.viewport.height = 360;
        config.viewport.device_scale_factor = 2.0;
    })
    .await
    .unwrap();
    let page = browser.new_page(FIXTURE).await.unwrap();
    page.eval(
        r"(() => {
            document.querySelector('style').textContent =
                'html,body{margin:0}::-webkit-scrollbar{display:none}div{width:100vw;height:100vh}';
            const canvas = document.createElement('canvas');
            canvas.width = 640; canvas.height = 2000;
            const context = canvas.getContext('2d');
            context.fillStyle = 'rgb(20,20,240)'; context.fillRect(0,0,640,600);
            context.fillStyle = 'rgb(20,240,20)'; context.fillRect(0,600,640,1400);
            canvas.style.cssText = 'position:absolute;top:0;left:0';
            document.body.append(canvas);
            document.body.style.height = '2000px';
            scrollTo(0,500);
        })()",
    )
    .discard()
    .await
    .unwrap();
    let position: Value = page.eval("[scrollX,scrollY]").await.unwrap();
    assert_eq!(position, json!([0, 500]));
    assert_viewport(&page, 640, 360, 2.0).await;
    let png = page.screenshot().await.unwrap();
    let pixels = screenshot_pixels(&page, &png, "image/png", &[(640, 360)]).await;
    assert_eq!(pixels["samples"][0], json!([20, 240, 20, 255]));
    assert_eq!(
        page.eval::<Value>("[scrollX,scrollY]").await.unwrap(),
        position
    );
    page.set_viewport(None).await.unwrap();
    assert_eq!(
        page.eval::<Value>("[scrollX,scrollY]").await.unwrap(),
        position
    );
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; reset must synchronize a healthy borrowed background tab without activating it"]
async fn borrowed_background_reset_restores_native_layout_without_foregrounding() {
    let owner = support::launch(|config| config.mode = eoka::Mode::Plain).await;
    let original = owner.new_page(FIXTURE).await.unwrap();
    let active = owner
        .new_page("data:text/html,<title>foreground tab</title>")
        .await
        .unwrap();
    owner.activate_tab(active.target_id()).await.unwrap();
    assert!(original.eval::<bool>("document.hidden").await.unwrap());
    let native = metrics(&original).await;
    let window: Value = original
        .session()
        .transport()
        .send(
            "Browser.getWindowForTarget",
            &json!({"targetId": original.target_id()}),
        )
        .await
        .unwrap();
    let borrowed = Browser::connect(owner.endpoint().unwrap())
        .cdp_timeout(Duration::from_secs(5))
        .await
        .unwrap();
    let attached = borrowed.attach_page(original.target_id()).await.unwrap();
    assert_eq!(metrics(&attached).await, native);
    attached
        .set_viewport(Some(eoka::Viewport::new(640, 360).scaled(2.0)))
        .await
        .unwrap();
    attached.set_viewport(None).await.unwrap();
    let restored = metrics(&attached).await;
    for key in ["width", "height", "scale", "layoutWidth", "layoutHeight"] {
        assert_eq!(
            restored[key].as_f64().unwrap(),
            native[key].as_f64().unwrap(),
            "{key}"
        );
    }
    assert_eq!(metrics(&original).await, restored);
    assert_native_metrics(&attached, &restored).await;
    let after: Value = attached
        .session()
        .transport()
        .send(
            "Browser.getWindowForTarget",
            &json!({"targetId": attached.target_id()}),
        )
        .await
        .unwrap();
    assert_eq!(after, window);
    assert!(original.eval::<bool>("document.hidden").await.unwrap());
    assert!(!active.eval::<bool>("document.hidden").await.unwrap());
    borrowed.close().await.unwrap();
    owner.close().await.unwrap();
}

/// The size of an encoded image and its RGBA pixels at `points`.
async fn screenshot_pixels(
    page: &Page,
    bytes: &[u8],
    mime_type: &str,
    points: &[(u32, u32)],
) -> Value {
    let points = json!(points);
    let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
    page.eval(&format!(
        r"(async () => {{
            const image = new Image();
            image.src = 'data:{mime_type};base64,{encoded}';
            await image.decode();
            const canvas = document.createElement('canvas');
            canvas.width = image.width; canvas.height = image.height;
            const context = canvas.getContext('2d');
            context.drawImage(image,0,0);
            return {{
                width: image.width, height: image.height,
                samples: {points}.map(([x,y]) => Array.from(context.getImageData(x,y,1,1).data))
            }};
        }})()"
    ))
    .await
    .unwrap()
}

fn assert_capture_color(actual: &Value, expected: [u8; 3]) {
    for (channel, expected) in expected.into_iter().enumerate() {
        let actual = actual[channel].as_i64().unwrap();
        assert!(
            (actual - i64::from(expected)).abs() <= 5,
            "wrong color: {actual}"
        );
    }
    assert_eq!(actual[3], 255);
}

#[tokio::test]
#[ignore = "requires Chrome; verifies PNG/JPEG/WebP crop/full-page pixels and DPR without changing layout"]
async fn typed_capture_formats_crop_and_full_page_preserve_document_metrics() {
    let browser = support::pinned(|config| {
        config.stealth_mut().unwrap().fingerprint_spoofing = false;
        config.viewport.width = 240;
        config.viewport.height = 160;
        config.viewport.device_scale_factor = 2.0;
    })
    .await
    .unwrap();
    let page = browser.new_page("about:blank").await.unwrap();
    page.eval(
        r"document.documentElement.innerHTML = '<head><style>html,body{margin:0}::-webkit-scrollbar{display:none}div{width:300px;height:600px;background:linear-gradient(to bottom,rgb(20,20,240) 0px,rgb(20,20,240) 300px,rgb(20,240,20) 300px,rgb(20,240,20) 600px)}</style></head><body><div></div></body>'; scrollTo(0,350);",
    ).discard()
    .await
    .unwrap();
    let state = "[innerWidth,innerHeight,devicePixelRatio,scrollX,scrollY]";
    let before: Value = page.eval(state).await.unwrap();
    assert_eq!(before, json!([240, 160, 2, 0, 350]));
    for (format, mime_type) in [
        (ScreenshotFormat::Png, "image/png"),
        (ScreenshotFormat::Jpeg, "image/jpeg"),
        (ScreenshotFormat::Webp, "image/webp"),
    ] {
        let base = Shot {
            format,
            quality: if format == ScreenshotFormat::Png {
                None
            } else {
                Some(100)
            },
            ..Default::default()
        };
        let viewport = shoot(&page, &base).await.unwrap();
        assert_eq!(page.eval::<Value>(state).await.unwrap(), before);
        let pixels = screenshot_pixels(&page, &viewport, mime_type, &[(240, 10), (240, 310)]).await;
        assert_eq!(
            (pixels["width"].as_u64(), pixels["height"].as_u64()),
            (Some(480), Some(320))
        );
        assert_capture_color(&pixels["samples"][0], [20, 240, 20]);
        assert_capture_color(&pixels["samples"][1], [20, 240, 20]);

        let crop = shoot(
            &page,
            &Shot {
                extent: ScreenshotExtent::Clip(ScreenshotClip {
                    x: 250.0,
                    y: 20.0,
                    width: 40.0,
                    height: 80.0,
                }),
                ..base
            },
        )
        .await
        .unwrap();
        assert_eq!(page.eval::<Value>(state).await.unwrap(), before);
        let pixels = screenshot_pixels(&page, &crop, mime_type, &[(40, 10), (40, 150)]).await;
        assert_eq!(
            (pixels["width"].as_u64(), pixels["height"].as_u64()),
            (Some(80), Some(160))
        );
        assert_capture_color(&pixels["samples"][0], [20, 20, 240]);
        assert_capture_color(&pixels["samples"][1], [20, 20, 240]);

        let full = shoot(
            &page,
            &Shot {
                extent: ScreenshotExtent::FullPage,
                ..base
            },
        )
        .await
        .unwrap();
        let pixels = screenshot_pixels(&page, &full, mime_type, &[(300, 10), (300, 1190)]).await;
        assert_eq!(
            (pixels["width"].as_u64(), pixels["height"].as_u64()),
            (Some(600), Some(1200))
        );
        assert_capture_color(&pixels["samples"][0], [20, 20, 240]);
        assert_capture_color(&pixels["samples"][1], [20, 240, 20]);
        assert_eq!(page.eval::<Value>(state).await.unwrap(), before);
    }
    page.set_viewport(Some(eoka::Viewport::new(240, 160).scaled(1.5)))
        .await
        .unwrap();
    let before: Value = page.eval(state).await.unwrap();
    let crop = shoot(
        &page,
        &Shot {
            extent: ScreenshotExtent::Clip(ScreenshotClip {
                x: 10.0,
                y: 20.0,
                width: 80.0,
                height: 40.0,
            }),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(page.eval::<Value>(state).await.unwrap(), before);
    let pixels = screenshot_pixels(&page, &crop, "image/png", &[(60, 10)]).await;
    assert_eq!(
        (pixels["width"].as_u64(), pixels["height"].as_u64()),
        (Some(120), Some(60))
    );
    assert_capture_color(&pixels["samples"][0], [20, 20, 240]);
    browser.close().await.unwrap();
}

#[tokio::test]
#[ignore = "requires Chrome; invalid capture options fail locally even after disconnection"]
async fn invalid_capture_options_preserve_metrics_and_validate_before_connection() {
    let browser = support::pinned(|_| {}).await.unwrap();
    let page = browser.new_page(FIXTURE).await.unwrap();
    let before = metrics(&page).await;
    let invalid = [
        Shot {
            quality: Some(0),
            ..Default::default()
        },
        Shot {
            format: ScreenshotFormat::Jpeg,
            quality: Some(101),
            ..Default::default()
        },
        Shot {
            extent: ScreenshotExtent::Clip(ScreenshotClip {
                x: f64::NAN,
                y: 0.0,
                width: 10.0,
                height: 10.0,
            }),
            ..Default::default()
        },
        Shot {
            extent: ScreenshotExtent::Clip(ScreenshotClip {
                x: 0.0,
                y: -1.0,
                width: 10.0,
                height: 10.0,
            }),
            ..Default::default()
        },
        Shot {
            extent: ScreenshotExtent::Clip(ScreenshotClip {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 10.0,
            }),
            ..Default::default()
        },
        Shot {
            extent: ScreenshotExtent::Clip(ScreenshotClip {
                x: 0.0,
                y: 0.0,
                width: 10.0,
                height: f64::INFINITY,
            }),
            ..Default::default()
        },
    ];
    for options in &invalid {
        assert_eq!(
            shoot(&page, options).await.unwrap_err().code(),
            eoka::ErrorCode::InvalidArgument
        );
        assert_eq!(metrics(&page).await, before);
    }
    assert_eq!(
        page.screenshot().jpeg(101).await.unwrap_err().code(),
        eoka::ErrorCode::InvalidArgument
    );
    browser.close().await.unwrap();
    for options in &invalid {
        assert_eq!(
            shoot(&page, options).await.unwrap_err().code(),
            eoka::ErrorCode::InvalidArgument
        );
    }
}

/// Screenshot settings for table-driven tests.
#[derive(Clone, Copy, Default)]
struct Shot {
    format: ScreenshotFormat,
    quality: Option<u8>,
    extent: ScreenshotExtent,
}

async fn shoot(page: &Page, shot: &Shot) -> eoka::Result<Vec<u8>> {
    let mut screenshot = page.screenshot().format(shot.format).extent(shot.extent);
    if let Some(quality) = shot.quality {
        screenshot = screenshot.quality(quality);
    }
    screenshot.await
}

/// A crop as Chrome draws it when told to draw past the viewport.
async fn drawn_past_the_viewport(page: &Page, clip: ScreenshotClip) -> Vec<u8> {
    let reply: Value = page
        .session()
        .send(
            "Page.captureScreenshot",
            &json!({
                "format": "png", "captureBeyondViewport": true,
                "clip": {"x": clip.x, "y": clip.y, "width": clip.width, "height": clip.height, "scale": 1},
            }),
        )
        .await
        .unwrap();
    base64::engine::general_purpose::STANDARD
        .decode(reply["data"].as_str().unwrap())
        .unwrap()
}

async fn crop(page: &Page, clip: ScreenshotClip) -> Vec<u8> {
    page.screenshot()
        .extent(ScreenshotExtent::Clip(clip))
        .await
        .unwrap()
}

const LONG_PAGE: &str = r"(() => {
    document.head.innerHTML = '<style>body{margin:0;font:15.3px sans-serif}p{margin:0;height:21.7px;width:1500px;border-bottom:1px solid}#bar{position:fixed;bottom:0;width:100%;height:30px;background:tomato}</style>';
    document.body.innerHTML = Array.from({length: 4000}, (_, i) => `<p style='background:hsl(${i * 37 % 360} 60% 80%)'>Row ${i} <b>bold</b></p>`).join('') + '<div id=bar>bar</div>';
    globalThis.resized = 0;
    addEventListener('resize', () => resized++);
})()";

#[tokio::test]
#[ignore = "requires Chrome; compares screenshot pixels"]
async fn a_crop_in_view_of_a_long_page_draws_only_the_view_with_the_same_pixels() {
    for mode in [
        eoka::Mode::Plain,
        eoka::Mode::Stealth(eoka::Stealth::default()),
    ] {
        let browser = support::launch(|config| {
            config.mode = mode;
            config.viewport.width = 801;
            config.viewport.height = 451;
        })
        .await;
        let page = browser.new_page("about:blank").await.unwrap();
        page.eval(LONG_PAGE).discard().await.unwrap();
        let settled =
            "new Promise(done => requestAnimationFrame(() => requestAnimationFrame(() => done(resized))))";
        for scale in [1.0, 1.5, 2.0] {
            page.set_viewport(Some(eoka::Viewport::new(801, 451).scaled(scale)))
                .await
                .unwrap();
            for (left, top) in [(0.0, 0.0), (37.0, 734.5), (0.0, 40_000.0)] {
                page.eval(&format!("scrollTo({left}, {top})"))
                    .discard()
                    .await
                    .unwrap();
                let at: [f64; 2] = page.eval("[scrollX, scrollY]").await.unwrap();
                for (x, y, width, height) in [
                    (10.0, 20.0, 100.0, 50.0),
                    (10.3, 20.7, 99.5, 50.4),
                    (0.0, 380.0, 300.0, 40.0),
                ] {
                    let clip = ScreenshotClip {
                        x: at[0] + x,
                        y: at[1] + y,
                        width,
                        height,
                    };
                    let before: u32 = page.eval(settled).await.unwrap();
                    let shot = crop(&page, clip).await;
                    // Drawing the whole page resizes it for the moment.
                    assert_eq!(
                        page.eval::<u32>(settled).await.unwrap(),
                        before,
                        "the page was resized for {clip:?}"
                    );
                    assert!(
                        shot == drawn_past_the_viewport(&page, clip).await,
                        "other pixels at scale {scale} for {clip:?}"
                    );
                }
            }
        }
        browser.close().await.unwrap();
    }
}

#[tokio::test]
#[ignore = "requires Chrome; compares screenshot pixels"]
async fn a_crop_out_of_view_or_of_a_page_that_scrolls_shows_its_place_in_the_document() {
    let browser = support::launch(|config| {
        config.viewport.width = 801;
        config.viewport.height = 451;
    })
    .await;
    let page = browser.new_page("about:blank").await.unwrap();
    page.eval(LONG_PAGE).discard().await.unwrap();
    page.eval("document.querySelector('#bar').remove()")
        .discard()
        .await
        .unwrap();
    let clip = |y: f64| ScreenshotClip {
        x: 10.0,
        y,
        width: 100.0,
        height: 50.0,
    };
    for y in [430.0, 30_000.0] {
        assert!(
            crop(&page, clip(y)).await == drawn_past_the_viewport(&page, clip(y)).await,
            "crop at {y}"
        );
    }
    let still = drawn_past_the_viewport(&page, clip(500.0)).await;
    page.eval("(() => { let y = 0; const step = () => { y = (y + 90) % 900; scrollTo(0, y); requestAnimationFrame(step); }; step(); })()")
        .discard()
        .await
        .unwrap();
    for round in 0..15 {
        assert!(
            crop(&page, clip(500.0)).await == still,
            "round {round}: the crop moved with the page"
        );
    }
    browser.close().await.unwrap();
}
