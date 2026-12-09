//! Stealth regression checks: launch with the default (shipping) config and
//! read the signals common bot detectors look at from a local page.

use crate::support;

use serde_json::Value;
use std::time::Duration;
use support::{launch, HttpFixture, Response};

const PROBE: &str = r"(async () => {
  const gl = document.createElement('canvas').getContext('webgl');
  const debug = gl && gl.getExtension('WEBGL_debug_renderer_info');
  const brands = navigator.userAgentData
    ? navigator.userAgentData.brands.map(b => b.brand) : [];
  let permission = null;
  try { permission = (await navigator.permissions.query({ name: 'notifications' })).state; } catch (_) {}
  return {
    webdriver: navigator.webdriver,
    cdcGlobals: Object.keys(window).filter(k => /^\$?cdc_|^\$wdc_/.test(k)),
    chromeKeys: typeof window.chrome === 'object' && window.chrome !== null ? Object.keys(window.chrome).sort() : null,
    plugins: navigator.plugins.length,
    mimeTypes: navigator.mimeTypes.length,
    languages: navigator.languages,
    userAgent: navigator.userAgent,
    appVersion: navigator.appVersion,
    brands,
    notification: typeof Notification === 'undefined' ? null : Notification.permission,
    permission,
    webglVendor: debug ? gl.getParameter(debug.UNMASKED_VENDOR_WEBGL) : null,
    webglRenderer: debug ? gl.getParameter(debug.UNMASKED_RENDERER_WEBGL) : null,
    outer: [window.outerWidth, window.outerHeight],
    inner: [window.innerWidth, window.innerHeight],
    screen: [screen.width, screen.height],
    position: [window.screenX, window.screenY],
    hardwareConcurrency: navigator.hardwareConcurrency,
  };
})()";

const LINUX_UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36";

async fn blank_fixture() -> HttpFixture {
    HttpFixture::html("<!doctype html><title>blank</title>").await
}

async fn probe() -> (Value, String) {
    let fixture = HttpFixture::start(|request| async move {
        let accept_language = request
            .headers
            .get("accept-language")
            .cloned()
            .unwrap_or_default();
        Response::html(&format!(
            "<!doctype html><title>probe</title><meta name=al content=\"{accept_language}\">"
        ))
    })
    .await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let signals: Value = page.eval(PROBE).await.unwrap();
    let accept_language: String = page
        .eval("document.querySelector('meta[name=al]').content")
        .await
        .unwrap();
    browser.close().await.unwrap();
    eprintln!("signals: {signals:#}\naccept-language: {accept_language}");
    (signals, accept_language)
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn default_launch_hides_automation_signals() {
    let (s, accept_language) = probe().await;

    assert_ne!(s["webdriver"], Value::Bool(true), "navigator.webdriver");
    assert_eq!(s["cdcGlobals"], serde_json::json!([]), "driver globals");
    // Real Chrome exposes window.chrome with app/csi/loadTimes on every page.
    let chrome_keys = s["chromeKeys"].as_array().expect("window.chrome missing");
    for key in ["app", "csi", "loadTimes"] {
        assert!(
            chrome_keys.iter().any(|k| k == key),
            "window.chrome.{key}: {chrome_keys:?}"
        );
    }
    assert!(s["plugins"].as_u64().unwrap() > 0, "navigator.plugins");
    assert!(s["mimeTypes"].as_u64().unwrap() > 0, "navigator.mimeTypes");
    assert!(s["hardwareConcurrency"].as_u64().unwrap() > 0);

    for field in ["userAgent", "appVersion"] {
        let value = s[field].as_str().unwrap();
        assert!(!value.contains("Headless"), "{field}: {value}");
    }
    let brands = s["brands"].as_array().unwrap();
    assert!(
        brands
            .iter()
            .all(|b| !b.as_str().unwrap().contains("Headless")),
        "userAgentData brands: {brands:?}"
    );

    // One well-formed quality value per language (Chrome formats it).
    assert!(
        accept_language
            .split(',')
            .all(|part| part.matches(";q=").count() <= 1),
        "malformed Accept-Language: {accept_language}"
    );
    // The JS language list and the Accept-Language header must agree.
    let first_language = s["languages"][0].as_str().unwrap();
    assert!(
        accept_language.starts_with(first_language),
        "navigator.languages {} vs Accept-Language {accept_language}",
        s["languages"]
    );

    // Headless Chrome reports Notification.permission "denied" while the
    // Permissions API says "prompt"; real browsers agree.
    if let (Some(notification), Some(permission)) =
        (s["notification"].as_str(), s["permission"].as_str())
    {
        let expected = if notification == "default" {
            "prompt"
        } else {
            notification
        };
        assert_eq!(permission, expected, "Notification vs permissions.query");
    }

    assert!(
        s["webglVendor"].is_string(),
        "WebGL vendor: {}",
        s["webglVendor"]
    );
    assert!(
        s["webglRenderer"].is_string(),
        "WebGL renderer: {}",
        s["webglRenderer"]
    );
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn outer_window_is_larger_than_viewport() {
    let (s, _) = probe().await;
    let (outer, inner, screen) = (&s["outer"], &s["inner"], &s["screen"]);
    assert_eq!(inner, &serde_json::json!([1920, 1080]), "viewport");
    assert!(
        outer[0].as_u64() >= inner[0].as_u64() && outer[1].as_u64() > inner[1].as_u64(),
        "outer {outer} vs inner {inner}"
    );
    // A window cannot be larger than the screen it is on.
    assert!(
        screen[0].as_u64() >= outer[0].as_u64() && screen[1].as_u64() >= outer[1].as_u64(),
        "screen {screen} vs outer {outer}"
    );
    let position = &s["position"];
    assert!(
        position[0].as_u64().unwrap() + outer[0].as_u64().unwrap() <= screen[0].as_u64().unwrap()
            && position[1].as_u64().unwrap() + outer[1].as_u64().unwrap()
                <= screen[1].as_u64().unwrap(),
        "window at {position} sized {outer} leaves screen {screen}"
    );
}

#[tokio::test]
#[ignore = "requires Chrome"]
async fn webgl_renderer_is_not_software() {
    let (s, _) = probe().await;
    let renderer = s["webglRenderer"].as_str().unwrap_or_default();
    assert!(!renderer.is_empty(), "WebGL renderer missing");
    for software in ["SwiftShader", "llvmpipe"] {
        assert!(!renderer.contains(software), "{renderer}");
    }
}

// Regression: timezone.js replaced getTimezoneOffset with a month-based DST
// guess (wrong in early March / early November for US zones, a number for
// invalid dates) and replaced Intl.DateTimeFormat with a non-native function.
// The native Emulation.setTimezoneOverride is exact on its own.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn timezone_is_native_and_exact() {
    let fixture = blank_fixture().await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().timezone = eoka::Timezone::Fixed("America/New_York".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page
        .eval(
            r"({
            nov15: new Date('2026-11-15T12:00Z').getTimezoneOffset(),
            mar5: new Date('2026-03-05T12:00Z').getTimezoneOffset(),
            mar9: new Date('2026-03-09T12:00Z').getTimezoneOffset(),
            oct30: new Date('2026-10-30T12:00Z').getTimezoneOffset(),
            nov2: new Date('2026-11-02T12:00Z').getTimezoneOffset(),
            nan: String(new Date(NaN).getTimezoneOffset()),
            zone: Intl.DateTimeFormat().resolvedOptions().timeZone,
            dtfLength: Intl.DateTimeFormat.length,
            dtfCtor: Intl.DateTimeFormat.prototype.constructor === Intl.DateTimeFormat,
            dtfSource: Function.prototype.toString.call(Intl.DateTimeFormat),
            tzoSource: Function.prototype.toString.call(Date.prototype.getTimezoneOffset),
        })",
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    assert_eq!(v["nov15"], 300, "{v}");
    assert_eq!(v["mar5"], 300, "EST before the 2026-03-08 transition: {v}");
    assert_eq!(v["mar9"], 240, "{v}");
    assert_eq!(v["oct30"], 240, "{v}");
    assert_eq!(v["nov2"], 300, "EST after the 2026-11-01 transition: {v}");
    assert_eq!(v["nan"], "NaN", "{v}");
    assert_eq!(v["zone"], "America/New_York");
    assert_eq!(v["dtfLength"], 0);
    assert_eq!(v["dtfCtor"], true);
    assert_eq!(
        v["dtfSource"],
        "function DateTimeFormat() { [native code] }"
    );
    assert_eq!(
        v["tzoSource"],
        "function getTimezoneOffset() { [native code] }"
    );
}

/// For each patched member: [name, length, has prototype, `new` throws a
/// `TypeError`, toString]. Native values were captured from unpatched Chrome 156.
const SHAPE_PROBE: &str = r"(async () => {
  const shape = (f) => {
    if (typeof f !== 'function') return null;
    let newThrows = false;
    try { new f(); } catch (e) { newThrows = e instanceof TypeError; }
    return [f.name, f.length, 'prototype' in f, newThrows, Function.prototype.toString.call(f)];
  };
  const getter = (o, p) => { const d = Object.getOwnPropertyDescriptor(o, p); return d && shape(d.get); };
  const methods = {
    query: Permissions.prototype.query,
    getVoices: SpeechSynthesis.prototype.getVoices,
    enumerateDevices: MediaDevices.prototype.enumerateDevices,
    check: FontFaceSet.prototype.check,
    getHighEntropyValues: NavigatorUAData.prototype.getHighEntropyValues,
    getParameter: WebGLRenderingContext.prototype.getParameter,
    getParameter2: WebGL2RenderingContext.prototype.getParameter,
    toDataURL: HTMLCanvasElement.prototype.toDataURL,
    toBlob: HTMLCanvasElement.prototype.toBlob,
    getImageData: CanvasRenderingContext2D.prototype.getImageData,
    getChannelData: AudioBuffer.prototype.getChannelData,
    getBattery: Navigator.prototype.getBattery,
    getLayoutMap: Keyboard.prototype.getLayoutMap,
  };
  const out = { methods: {}, getters: {} };
  for (const [k, f] of Object.entries(methods)) out.methods[k] = shape(f);
  for (const p of ['languages', 'platform', 'hardwareConcurrency', 'deviceMemory', 'plugins', 'webdriver'])
    out.getters[p] = getter(Navigator.prototype, p);
  const own = { navigator, permissions: navigator.permissions, speechSynthesis,
    mediaDevices: navigator.mediaDevices, fonts: document.fonts, connection: navigator.connection,
    userAgentData: navigator.userAgentData, keyboard: navigator.keyboard };
  out.ownKeys = {};
  for (const [k, o] of Object.entries(own)) out.ownKeys[k] = Reflect.ownKeys(o).map(String);
  out.languagesStable = navigator.languages === navigator.languages && Object.isFrozen(navigator.languages);
  const first = JSON.stringify(chrome.loadTimes());
  await new Promise(r => setTimeout(r, 50));
  out.loadTimesStable = first === JSON.stringify(chrome.loadTimes());
  out.chromeSource = Function.prototype.toString.call(chrome.loadTimes);
  out.ownerDocument = document.createElement('div').ownerDocument === document;
  out.permission = [Notification.permission, (await navigator.permissions.query({ name: 'notifications' })) instanceof PermissionStatus];
  out.layoutMap = (await navigator.keyboard.getLayoutMap()).get('KeyA');
  let illegal = null;
  try { HTMLCanvasElement.prototype.toDataURL.call({}); } catch (e) { illegal = e.constructor.name; }
  out.illegalInvocation = illegal;
  const receiver = (f) => { try { f(); return 'no throw'; } catch (e) { return e.constructor.name; } };
  out.foreignReceivers = [
    receiver(() => Object.getOwnPropertyDescriptor(Navigator.prototype, 'platform').get.call({})),
    receiver(() => Object.getOwnPropertyDescriptor(Navigator.prototype, 'languages').get.call({})),
    receiver(() => WebGLRenderingContext.prototype.getParameter.call({}, 37445)),
  ];
  // A canvas from another realm must get the same noise as a direct export.
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 8;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#336699';
  ctx.fillRect(0, 0, 8, 8);
  out.crossRealmExport = frame.contentWindow.HTMLCanvasElement.prototype.toDataURL.call(canvas) === canvas.toDataURL();
  return out;
})()";

// Regression: overrides were installed on instances with constructible
// function expressions of the wrong length, window.chrome was replaced with
// per-call random loadTimes, and navigator.languages returned a new array per
// read. Every patched member must keep its native shape.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn patched_apis_keep_native_shape() {
    let fixture = blank_fixture().await;
    // A Windows identity exercises the keyboard and voice fallbacks too.
    let browser = launch(|c| {
        c.stealth_mut().unwrap().user_agent = Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(SHAPE_PROBE).await.unwrap();
    browser.close().await.unwrap();
    eprintln!("{v:#}");

    let native = |name: &str, length: u64| {
        serde_json::json!([
            name,
            length,
            false,
            true,
            format!("function {name}() {{ [native code] }}")
        ])
    };
    for (key, name, length) in [
        ("query", "query", 1),
        ("getVoices", "getVoices", 0),
        ("enumerateDevices", "enumerateDevices", 0),
        ("check", "check", 1),
        ("getHighEntropyValues", "getHighEntropyValues", 1),
        ("getParameter", "getParameter", 1),
        ("getParameter2", "getParameter", 1),
        ("toDataURL", "toDataURL", 0),
        ("toBlob", "toBlob", 1),
        ("getImageData", "getImageData", 4),
        ("getChannelData", "getChannelData", 1),
        ("getBattery", "getBattery", 0),
        ("getLayoutMap", "getLayoutMap", 0),
    ] {
        assert_eq!(v["methods"][key], native(name, length), "{key}");
    }
    for prop in [
        "languages",
        "platform",
        "hardwareConcurrency",
        "deviceMemory",
        "plugins",
        "webdriver",
    ] {
        let name = format!("get {prop}");
        assert_eq!(v["getters"][prop], native(&name, 0), "getter {prop}");
    }
    for (instance, keys) in v["ownKeys"].as_object().unwrap() {
        assert_eq!(keys, &serde_json::json!([]), "own properties on {instance}");
    }
    assert_eq!(v["languagesStable"], true);
    assert_eq!(v["loadTimesStable"], true);
    assert_eq!(v["chromeSource"], "function () { [native code] }");
    assert_eq!(v["ownerDocument"], true);
    assert_eq!(v["permission"], serde_json::json!(["default", true]));
    assert_eq!(v["layoutMap"], "a");
    assert_eq!(v["illegalInvocation"], "TypeError");
    assert_eq!(
        v["foreignReceivers"],
        serde_json::json!(["TypeError", "TypeError", "TypeError"])
    );
    assert_eq!(v["crossRealmExport"], true);
}

// Pages and dedicated workers run one navigator script, so a worker reports
// the page's identity and its getters keep the native shape.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn worker_navigator_matches_the_page() {
    const PROBE: &str = r"(async () => {
  const read = () => {
    const proto = typeof WorkerNavigator === 'undefined' ? Navigator.prototype : WorkerNavigator.prototype;
    const d = Object.getOwnPropertyDescriptor(proto, 'platform');
    return {
      languages: navigator.languages, language: navigator.language,
      platform: navigator.platform, deviceMemory: navigator.deviceMemory,
      frozen: Object.isFrozen(navigator.languages),
      getter: Function.prototype.toString.call(d.get),
    };
  };
  const source = 'postMessage((' + read + ')())';
  const worker = new Worker(URL.createObjectURL(new Blob([source], { type: 'text/javascript' })));
  const fromWorker = await new Promise(resolve => { worker.onmessage = e => resolve(e.data); });
  worker.terminate();
  return { page: read(), worker: fromWorker };
})()";
    let fixture = blank_fixture().await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().user_agent = Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(PROBE).await.unwrap();
    browser.close().await.unwrap();
    eprintln!("{v:#}");
    assert_eq!(v["page"]["platform"], "Win32", "{v}");
    assert_eq!(v["page"]["frozen"], true, "{v}");
    assert_eq!(
        v["page"]["getter"], "function get platform() { [native code] }",
        "{v}"
    );
    assert_eq!(v["worker"], v["page"], "{v}");
}

// Regression: headed Chrome on a host without a usable GPU (Xvfb in CI)
// refused the SwiftShader fallback and had no WebGL, so Sannysoft failed its
// WebGL vendor and renderer rows. Real desktops always have WebGL.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn headed_launch_has_webgl() {
    let fixture = blank_fixture().await;
    let browser = launch(|c| c.launch.headless = false).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let renderer: Value = page
        .eval(
            "(() => { const gl = document.createElement('canvas').getContext('webgl'); \
             const d = gl && gl.getExtension('WEBGL_debug_renderer_info'); \
             return d ? gl.getParameter(d.UNMASKED_RENDERER_WEBGL) : null; })()",
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    let renderer = renderer.as_str().expect("headed WebGL context");
    assert!(!renderer.contains("SwiftShader"), "{renderer}");
}

// Regression: CreepJS reads its worker values from a service worker. eoka set
// up only dedicated workers, so a service worker reported the host's
// platform, CPU count, memory, client hints and WebGL renderer, and the
// mismatch with the page scored as headless and stealth. Values read while
// the worker's own script first runs must match too.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn service_worker_matches_the_page() {
    const INFO: &str = r"const info = () => {
  let gl = null;
  try {
    const c = new OffscreenCanvas(1, 1).getContext('webgl');
    const d = c && c.getExtension('WEBGL_debug_renderer_info');
    gl = d ? c.getParameter(d.UNMASKED_RENDERER_WEBGL) : null;
  } catch (e) {}
  return {
    platform: navigator.platform, hardwareConcurrency: navigator.hardwareConcurrency,
    deviceMemory: navigator.deviceMemory, languages: navigator.languages, gl,
    uaPlatform: navigator.userAgentData.platform,
    brands: navigator.userAgentData.brands.map(b => b.brand).sort(),
  };
};";
    const PAGE: &str = r"<!doctype html><title>sw</title><script>
window.result = (async () => {
  await navigator.serviceWorker.register('/sw.js');
  const registration = await navigator.serviceWorker.ready;
  const channel = new MessageChannel();
  registration.active.postMessage('go', [channel.port2]);
  const worker = await new Promise(r => channel.port1.onmessage = e => r(e.data));
  return { page: info(), worker: worker.late, early: worker.early };
})();
</script>";
    let fixture = HttpFixture::start(|request| async move {
        if request.target == "/sw.js" {
            Response {
                status: "200 OK",
                headers: vec![("Content-Type".into(), "text/javascript".into())],
                body: format!(
                    "{INFO} const early = info(); \
                     self.addEventListener('install', () => self.skipWaiting()); \
                     self.onmessage = e => e.ports[0].postMessage({{ early, late: info() }});"
                )
                .into_bytes(),
                body_gate: None,
            }
        } else {
            Response::html(&PAGE.replace("<script>", &format!("<script>{INFO}")))
        }
    })
    .await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().user_agent = Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval("window.result").await.unwrap();
    browser.close().await.unwrap();
    eprintln!("{v:#}");
    assert_eq!(v["page"]["platform"], "Win32", "{v}");
    assert_eq!(v["page"]["uaPlatform"], "Windows", "{v}");
    assert_eq!(v["worker"], v["page"], "{v}");
    assert_eq!(v["early"], v["page"], "{v}");
}

// Regression: shared workers belong to no page, so page-level auto-attach
// never reached them and they reported the host machine (CreepJS reads them
// when no service worker answers).
#[tokio::test]
#[ignore = "requires Chrome"]
async fn shared_worker_matches_the_page() {
    const INFO: &str = r"const info = () => {
  let gl = null;
  try {
    const c = new OffscreenCanvas(1, 1).getContext('webgl');
    const d = c && c.getExtension('WEBGL_debug_renderer_info');
    gl = d ? c.getParameter(d.UNMASKED_RENDERER_WEBGL) : null;
  } catch (e) {}
  return {
    platform: navigator.platform, hardwareConcurrency: navigator.hardwareConcurrency,
    deviceMemory: navigator.deviceMemory, languages: navigator.languages, gl,
    uaPlatform: navigator.userAgentData.platform,
    brands: navigator.userAgentData.brands.map(b => b.brand).sort(),
  };
};";
    const PAGE: &str = r"<!doctype html><title>shared</title><script>
window.result = new Promise(resolve => {
  const worker = new SharedWorker('/shared.js');
  worker.port.onmessage = e => resolve({ page: info(), worker: e.data.late, early: e.data.early });
  worker.port.start();
  worker.port.postMessage('go');
});
</script>";
    let fixture = HttpFixture::start(|request| async move {
        if request.target == "/shared.js" {
            Response {
                status: "200 OK",
                headers: vec![("Content-Type".into(), "text/javascript".into())],
                body: format!(
                    "{INFO} const early = info(); \
                     onconnect = e => {{ const port = e.ports[0]; \
                     port.onmessage = () => port.postMessage({{ early, late: info() }}); }};"
                )
                .into_bytes(),
                body_gate: None,
            }
        } else {
            Response::html(&PAGE.replace("<script>", &format!("<script>{INFO}")))
        }
    })
    .await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().user_agent = Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval("window.result").await.unwrap();
    browser.close().await.unwrap();
    eprintln!("{v:#}");
    assert_eq!(v["page"]["platform"], "Win32", "{v}");
    assert_eq!(v["worker"], v["page"], "{v}");
    assert_eq!(v["early"], v["page"], "{v}");
}

// Regression: with browser-level auto-attach on (the shared-worker setup),
// Chrome holds every new page until an attached client resumes it. Excluding
// pages from the filter left a click-opened popup held forever, and the
// opener's click never completed.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn click_opened_popups_open_with_shared_worker_setup() {
    let fixture = HttpFixture::start(|request| async move {
        Response::html(if request.target == "/popup" {
            "<!doctype html><title>popup</title><p>popup</p>"
        } else {
            "<!doctype html><button id=open onclick=\"window.open('/popup')\">Open</button>"
        })
    })
    .await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), page.locator("#open").click())
        .await
        .expect("the click completes")
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let tabs = browser.tabs().await.unwrap();
        if tabs.iter().any(|tab| tab.url.ends_with("/popup")) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "popup never loaded: {tabs:?}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    browser.close().await.unwrap();
}

// Regression: a fresh iframe's own (unpatched) Function.prototype.toString
// printed the source of every eoka replacement, Function.prototype.toString
// included. Replacements are proxies over the natives, which any realm prints
// as native code. The iframe is created the way CreepJS creates it. Then
// `Object.create(replacement).toString()` threw from a frame named
// `Object.toString` where Chrome names it `Function.toString`.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn replacements_look_native_from_another_realm() {
    let fixture = blank_fixture().await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().fingerprint_noise = true;
        c.stealth_mut().unwrap().user_agent = Some("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36".into());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page
        .eval(
            r"(() => {
  const count = self.length;
  const fragment = new DocumentFragment();
  const holder = document.createElement('div');
  fragment.appendChild(holder);
  holder.innerHTML = '<iframe></iframe>';
  document.body.appendChild(fragment);
  const toString = self[count].Function.prototype.toString;
  const members = {
    toString: Function.prototype.toString,
    getParameter: WebGLRenderingContext.prototype.getParameter,
    toDataURL: HTMLCanvasElement.prototype.toDataURL,
    getBattery: Navigator.prototype.getBattery,
    platform: Object.getOwnPropertyDescriptor(Navigator.prototype, 'platform').get,
  };
  const out = {};
  for (const [key, fn] of Object.entries(members)) out[key] = toString.call(fn);
  const frame = (spawn) => { try { spawn(); return 'no error'; } catch (e) { return e.stack.split('\n')[1].trim(); } };
  out.frames = Object.values(members).map(fn => [
    frame(() => Object.create(fn).toString()),
    frame(() => Object.create(new Proxy(fn, {})).toString()),
  ]);
  out.cycle = (() => {
    const fn = Function.prototype.toString;
    try { Object.setPrototypeOf(fn, Object.create(fn)); return 'accepted'; }
    catch (e) { return e.constructor.name; }
  })();
  return out;
})()",
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    for key in [
        "toString",
        "getParameter",
        "toDataURL",
        "getBattery",
        "platform",
    ] {
        assert_eq!(v[key], "function () { [native code] }", "{key}: {v}");
    }
    assert_eq!(v["cycle"], "TypeError", "{v}");
    // V8 names the frame after the receiver's constructor and stops at a
    // Proxy; CreepJS expects `Function` for the API and `Object` once it
    // wraps the API in its own Proxy.
    for pair in v["frames"].as_array().unwrap() {
        assert_eq!(pair[0], "at Function.toString (<anonymous>)", "{v}");
        assert_eq!(pair[1], "at Object.toString (<anonymous>)", "{v}");
    }
}

// Regression: the fonts.check hook reported families the page registered
// with @font-face as missing. check() is native: page fonts report their load
// state and other families report true, as in stock Chrome.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn fonts_check_reports_page_registered_fonts() {
    let font = [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/System/Library/Fonts",
        "/Library/Fonts",
        r"C:\Windows\Fonts",
    ]
    .iter()
    .flat_map(|root| walk(std::path::Path::new(root)))
    .find(|path| path.extension().is_some_and(|e| e == "ttf"))
    .expect("a .ttf system font for the fixture");
    let bytes = std::fs::read(font).unwrap();
    let fixture = HttpFixture::start(move |request| {
        let bytes = bytes.clone();
        async move {
            if request.target == "/font.ttf" {
                Response {
                    status: "200 OK",
                    headers: vec![("Content-Type".into(), "font/ttf".into())],
                    body: bytes,
                    body_gate: None,
                }
            } else {
                Response::html("<!doctype html><style>@font-face { font-family: 'Eoka Page Font'; src: url(/font.ttf); }</style><p style=\"font-family: 'Eoka Page Font'\">x</p>")
            }
        }
    })
    .await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page
        .eval(
            r#"(async () => {
            await document.fonts.load("16px 'Eoka Page Font'");
            return {
                page: document.fonts.check("16px 'Eoka Page Font'"),
                pageWithGeneric: document.fonts.check("16px 'Eoka Page Font', sans-serif"),
                unclaimed: document.fonts.check('16px "Eoka Unclaimed System Font"'),
            };
        })()"#,
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    assert_eq!(v["page"], true, "{v}");
    assert_eq!(v["pageWithGeneric"], true, "{v}");
    assert_eq!(v["unclaimed"], true, "{v}");
}

// Regression: the fonts.check hook said a claimed font (Ubuntu, FreeSerif,
// DejaVu Serif on a machine without them) was installed while text set in it
// measured as the fallback, and said an unclaimed one was missing while it
// measured as present. Stock Chrome's check() skips platform fonts and
// answers true for every family the page did not register, so it can never
// contradict measurement; eoka now leaves it native. Every name (the Linux
// identity's fonts, the ones it used to claim, other installed fonts and an
// invented one) must get the invented name's answer, whatever measurement
// shows.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn fonts_check_does_not_contradict_measurement() {
    const FONTS: &[&str] = &[
        "Liberation Sans",
        "Liberation Serif",
        "Liberation Mono",
        "DejaVu Sans",
        "Noto Sans",
        "Noto Serif",
        "Noto Sans Mono",
        "Noto Sans Arabic",
        "Noto Color Emoji",
        "Cantarell",
        "Carlito",
        "Caladea",
        "Droid Sans Fallback",
        "Droid Sans Thai",
        // Claimed by Linux identities before 0.19.0.
        "Ubuntu",
        "DejaVu Serif",
        "DejaVu Sans Mono",
        "FreeSans",
        "FreeSerif",
        "Noto Mono",
        // Claimed by Windows and macOS identities.
        "Segoe UI",
        "Helvetica Neue",
        // Never claimed.
        "Montserrat",
        "Open Sans",
        "Eoka Invented Font",
    ];
    let fixture = blank_fixture().await;
    let browser = launch(|config| {
        config.stealth_mut().unwrap().user_agent = Some(LINUX_UA.to_string());
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page
        .eval_fn(
            r"(fonts) => {
            const samples = ['mmmmmmmmmmlli WW@ 0123', 'مرحبا بالعالم', 'สวัสดีครับ', '你好世界漢字', '😀🎉🚀'];
            const span = document.createElement('span');
            span.style.cssText = 'position:absolute;font-size:72px;white-space:nowrap';
            document.body.append(span);
            const width = (family, text) => {
                span.style.fontFamily = family;
                span.textContent = text;
                return span.getBoundingClientRect().width;
            };
            const rows = fonts.map((font) => ({
                font,
                measured: ['serif', 'sans-serif', 'monospace'].some((base) =>
                    samples.some((text) => width(JSON.stringify(font) + ', ' + base, text) !== width(base, text))),
                check: document.fonts.check('16px ' + JSON.stringify(font)),
            }));
            span.remove();
            return rows;
        }",
            &[serde_json::json!(FONTS)],
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    let rows = v.as_array().unwrap();
    assert_eq!(rows.len(), FONTS.len(), "{v}");
    let invented = rows.last().unwrap();
    assert_eq!(
        invented["measured"], false,
        "control must measure as absent: {v}"
    );
    assert_eq!(invented["check"], true, "stock check() answers true: {v}");
    for row in rows {
        assert_eq!(row["check"], invented["check"], "{row} vs {invented}");
    }
    // Measurement must see at least one installed font, or it proves nothing.
    assert!(rows.iter().any(|row| row["measured"] == true), "{v}");
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk(&path));
        } else {
            files.push(path);
        }
    }
    files
}

const WEBRTC_PROBE: &str = r"(async () => {
  const a = new RTCPeerConnection(), b = new RTCPeerConnection();
  const candidates = [];
  a.onicecandidate = e => { if (e.candidate) { candidates.push(e.candidate.candidate); b.addIceCandidate(e.candidate); } };
  b.onicecandidate = e => { if (e.candidate) a.addIceCandidate(e.candidate); };
  const channel = a.createDataChannel('probe');
  const state = new Promise(r => { channel.onopen = () => r('open'); setTimeout(() => r('timeout'), 5000); });
  await a.setLocalDescription(await a.createOffer());
  await b.setRemoteDescription(a.localDescription);
  await b.setLocalDescription(await b.createAnswer());
  await a.setRemoteDescription(b.localDescription);
  return { state: await state, udp: candidates.filter(c => / udp /i.test(c)).length };
})()";

// Regression: webrtc.js removed every STUN/TURN server from the caller's
// config (mutating it) without stopping the leak. With a proxy, Chrome's
// IP-handling policy keeps WebRTC from sending UDP around it; without one,
// WebRTC keeps working with mDNS-obfuscated host candidates.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn webrtc_bypasses_no_configured_proxy() {
    let fixture = blank_fixture().await;
    let direct = launch(|_| {}).await;
    let page = direct.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(WEBRTC_PROBE).await.unwrap();
    direct.close().await.unwrap();
    // macOS resolves the mDNS host candidates only for apps granted Local
    // Network access, which a headless CI runner never prompts for; there
    // gathering UDP candidates is the proof that nothing blocks WebRTC.
    if cfg!(target_os = "macos") {
        assert!(
            v["udp"].as_u64() > Some(0),
            "WebRTC must gather UDP candidates without a proxy: {v}"
        );
    } else {
        assert_eq!(v["state"], "open", "WebRTC must work without a proxy: {v}");
    }

    // Loopback fixtures bypass the (unreachable) proxy, so the page loads.
    let proxied = launch(|c| {
        c.proxy = Some(eoka::Proxy::new("http://127.0.0.1:9"));
    })
    .await;
    let page = proxied.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(WEBRTC_PROBE).await.unwrap();
    proxied.close().await.unwrap();
    assert_eq!(v["udp"], 0, "no non-proxied UDP candidates: {v}");
}

// Regression: Chromium keeps only the last --blink-settings/--disable-features,
// so a user's own flag silently dropped eoka's pointer/hover pinning and
// AutomationControlled. User lists are merged into eoka's.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn user_feature_flags_merge_with_stealth_flags() {
    let fixture = blank_fixture().await;
    let browser = launch(|c| {
        c.launch.extra_args = vec![
            "--blink-settings=imagesEnabled=true".into(),
            "--disable-blink-features=NotificationTriggers".into(),
            "--disable-features=Translate".into(),
        ];
    })
    .await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page
        .eval(
            r"({
            hover: matchMedia('(hover: hover)').matches,
            pointer: matchMedia('(pointer: fine)').matches,
            webdriver: Object.getOwnPropertyDescriptor(Navigator.prototype, 'webdriver').get.call(navigator),
        })",
        )
        .await
        .unwrap();
    browser.close().await.unwrap();
    assert_eq!(v["hover"], true, "{v}");
    assert_eq!(v["pointer"], true, "{v}");
    assert_eq!(v["webdriver"], false, "{v}");
}

// Regression: Human::move_to started each path at a random point within 300px
// of the target (teleporting from the previous position), and scroll sent
// wheel events at random coordinates. Both follow the real pointer now.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn human_paths_start_at_the_pointer() {
    let fixture = HttpFixture::html("<!doctype html><body style='height:5000px;margin:0'><script>window.events = []; addEventListener('mousemove', e => events.push(['move', e.clientX, e.clientY, e.movementX, e.movementY])); addEventListener('wheel', e => events.push(['wheel', e.clientX, e.clientY, e.deltaY]));</script>").await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let human = eoka::stealth::Human::new(&page).with_speed(eoka::HumanSpeed::Fast);
    human.move_to(100.0, 120.0).await.unwrap();
    page.eval::<Value>("window.events = []").await.unwrap();
    human.move_to(500.0, 400.0).await.unwrap();
    let second: Value = page.eval("window.events").await.unwrap();
    page.eval::<Value>("window.events = []").await.unwrap();
    human.scroll(300.0).await.unwrap();
    // Wheel listeners are passive: the last event can land after the ack.
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    let wheel: Value = page.eval("window.events").await.unwrap();
    browser.close().await.unwrap();

    let second = second.as_array().unwrap();
    // The first move leaves the pointer's position (the path does not repeat
    // it as a move without movement): its origin is where the last path ended.
    let first = second.first().unwrap();
    let origin = (
        first[1].as_f64().unwrap() - first[3].as_f64().unwrap(),
        first[2].as_f64().unwrap() - first[4].as_f64().unwrap(),
    );
    assert!(
        (origin.0 - 100.0).abs() <= 1.0 && (origin.1 - 120.0).abs() <= 1.0,
        "{second:?}"
    );
    assert_ne!(
        first[3].as_f64().unwrap().abs() + first[4].as_f64().unwrap().abs(),
        0.0
    );
    let last = second.last().unwrap();
    assert_eq!(
        (&last[1], &last[2]),
        (&serde_json::json!(500), &serde_json::json!(400)),
        "{second:?}"
    );
    let wheel = wheel.as_array().unwrap();
    assert!(!wheel.is_empty());
    assert!(
        wheel.iter().all(|e| e[1] == 500 && e[2] == 400),
        "{wheel:?}"
    );
    // Whole notches of the claimed platform's size, like a wheel mouse
    // (Chromium: 120px on Linux, 100 on Windows, 40 on macOS).
    let notch = wheel[0][3].as_f64().unwrap();
    assert!([120.0, 100.0, 40.0].contains(&notch), "{wheel:?}");
    assert!(
        wheel.iter().all(|e| e[3].as_f64() == Some(notch)),
        "{wheel:?}"
    );
    assert_eq!(
        wheel.len() as f64,
        (300.0 / notch).round().max(1.0),
        "{wheel:?}"
    );
}

// Regression: a stealth connection with no configured user agent used to
// claim a random Windows or macOS identity whatever Chrome it drove; it now
// follows that Chrome's own user agent, so the platform matches the host.
#[tokio::test]
#[ignore = "requires Chrome; a stealth connection claims the platform Chrome runs on"]
async fn a_stealth_connection_claims_the_running_chrome_platform() {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let owner = eoka::Browser::launch_with(|config| {
        config.mode = eoka::Mode::Plain;
        config
            .launch
            .extra_args
            .push(format!("--remote-debugging-port={port}"));
    })
    .await
    .unwrap();
    let native: Value = owner
        .new_page("data:text/html,<title>n</title>")
        .await
        .unwrap()
        .eval("[navigator.platform, navigator.userAgent]")
        .await
        .unwrap();
    let browser = eoka::Browser::connect(port)
        .stealth(eoka::Stealth::default(), eoka::Viewport::default())
        .await
        .unwrap();
    let page = browser
        .new_page("data:text/html,<title>s</title>")
        .await
        .unwrap();
    let claimed: Value = page
        .eval("[navigator.platform, navigator.userAgent]")
        .await
        .unwrap();
    assert_eq!(claimed[0], native[0], "platform: {claimed} vs {native}");
    let agent = claimed[1].as_str().unwrap();
    assert!(!agent.contains("HeadlessChrome"), "{agent}");
    assert_eq!(
        agent,
        native[1]
            .as_str()
            .unwrap()
            .replace("HeadlessChrome/", "Chrome/")
    );
    drop(browser);
    owner.close().await.unwrap();
}
