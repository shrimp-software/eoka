//! Stealth regression checks: launch with the default (shipping) config and
//! read the signals common bot detectors look at from a local page.

use crate::support;

use serde_json::Value;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};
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

const WINDOWS_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36";

/// What a page and its workers report about themselves.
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

async fn blank_fixture() -> HttpFixture {
    HttpFixture::html("<!doctype html><title>blank</title>").await
}

async fn windows_browser() -> eoka::Browser {
    launch(|c| c.stealth_mut().unwrap().user_agent = Some(WINDOWS_UA.into())).await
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
    // Chrome's own hidden pages, such as the address bar's, cost 25 MB or more.
    let all: Value = page
        .session()
        .transport()
        .send("Target.getTargets", &serde_json::json!({"filter": [{}]}))
        .await
        .unwrap();
    for target in all["targetInfos"].as_array().unwrap() {
        assert!(
            ["page", "tab"].contains(&target["type"].as_str().unwrap()),
            "{target}"
        );
    }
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

    // The window is larger than its viewport.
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

    // The graphics card is not a software one.
    let renderer = s["webglRenderer"].as_str().unwrap_or_default();
    assert!(!renderer.is_empty(), "WebGL renderer missing");
    for software in ["SwiftShader", "llvmpipe"] {
        assert!(!renderer.contains(software), "{renderer}");
    }
}

/// Every member eoka replaces, called the way a lie detector calls it: with
/// a foreign receiver, with `Error.stackTraceLimit` at 1 and through a page's
/// own `Error.prepareStackTrace`; plus the shape of each patched prototype
/// (`new` on a member must throw a `TypeError`), own properties of the
/// instances, a canvas export through another realm, and whether using the
/// patched APIs calls anything a page can hook. The script is inline in the
/// page, so both browsers report the same frames.
const BEHAVIOUR_PAGE: &str = r"<!doctype html><title>behaviour</title><script>
window.behaviour = (async () => {
  const P = (o, n) => Object.getOwnPropertyDescriptor(o, n);
  const members = {
    'Navigator.languages': () => P(Navigator.prototype, 'languages').get.call({}),
    'Navigator.language': () => P(Navigator.prototype, 'language').get.call({}),
    'SpeechSynthesis.getVoices': () => SpeechSynthesis.prototype.getVoices.call({}),
    'SpeechSynthesisVoice.name': () => P(SpeechSynthesisVoice.prototype, 'name').get.call({}),
    'SpeechSynthesisVoice.default': () => P(SpeechSynthesisVoice.prototype, 'default').get.call({}),
    'MediaDevices.enumerateDevices': () => MediaDevices.prototype.enumerateDevices.call({}),
    'MediaDeviceInfo.kind': () => P(MediaDeviceInfo.prototype, 'kind').get.call({}),
    'MediaDeviceInfo.toJSON': () => MediaDeviceInfo.prototype.toJSON.call({}),
    'InputDeviceInfo.getCapabilities': () => InputDeviceInfo.prototype.getCapabilities.call({}),
    'WebGL.getParameter': () => WebGLRenderingContext.prototype.getParameter.call({}, 37446),
    'WebGL2.getParameter': () => WebGL2RenderingContext.prototype.getParameter.call({}, 37446),
    'Canvas.toDataURL': () => HTMLCanvasElement.prototype.toDataURL.call({}),
    'Canvas.toBlob': () => HTMLCanvasElement.prototype.toBlob.call({}, () => {}),
    'Context.getImageData': () => CanvasRenderingContext2D.prototype.getImageData.call({}, 0, 0, 1, 1),
    'OffscreenCanvas.convertToBlob': () => OffscreenCanvas.prototype.convertToBlob.call({}),
    'AudioBuffer.getChannelData': () => AudioBuffer.prototype.getChannelData.call({}, 0),
    'Function.toString': () => Function.prototype.toString.call({}),
    'Function.toString.create': () => Object.create(WebGLRenderingContext.prototype.getParameter).toString(),
  };
  const outcome = async (fn) => {
    try {
      const value = fn();
      if (value instanceof Promise) {
        try { await value; return 'resolved'; } catch (e) { return ['rejected', String(e.stack)]; }
      }
      return 'returned';
    } catch (e) {
      return ['threw', String(e.stack)];
    }
  };
  const out = { plain: {}, limit1: {}, prepared: {}, shapes: {}, instances: {} };
  for (const [name, fn] of Object.entries(members)) out.plain[name] = await outcome(fn);
  Error.stackTraceLimit = 1;
  for (const [name, fn] of Object.entries(members)) out.limit1[name] = await outcome(fn);
  Error.stackTraceLimit = 10;
  Error.prepareStackTrace = (error, sites) => sites.map(s => [s.getFunctionName(), s.getLineNumber(), s.isNative()].join(':')).join('|');
  for (const [name, fn] of Object.entries(members)) out.prepared[name] = await outcome(fn);
  delete Error.prepareStackTrace;

  const newThrows = (fn) => { try { new fn(); return false; } catch (e) { return e instanceof TypeError; } };
  for (const proto of [Navigator.prototype, SpeechSynthesis.prototype, SpeechSynthesisVoice.prototype,
      MediaDevices.prototype, MediaDeviceInfo.prototype, InputDeviceInfo.prototype,
      WebGLRenderingContext.prototype, WebGL2RenderingContext.prototype, FontFaceSet.prototype, HTMLCanvasElement.prototype, CanvasRenderingContext2D.prototype,
      AudioBuffer.prototype, Function.prototype]) {
    out.shapes[proto[Symbol.toStringTag] || proto.constructor.name] = Reflect.ownKeys(proto).map(key => {
      const d = P(proto, key);
      const fn = d.value || d.get;
      return [String(key), typeof d.value, typeof d.get, typeof d.set, d.enumerable, d.configurable, d.writable,
        typeof fn === 'function' ? [fn.name, fn.length, 'prototype' in fn, newThrows(fn), Function.prototype.toString.call(fn)] : null];
    });
  }

  const own = { navigator, permissions: navigator.permissions, speechSynthesis,
    mediaDevices: navigator.mediaDevices, fonts: document.fonts, connection: navigator.connection,
    userAgentData: navigator.userAgentData, keyboard: navigator.keyboard };
  for (const [name, object] of Object.entries(own)) out.instances[name] = Reflect.ownKeys(object).map(String);
  out.instances.languagesStable = navigator.languages === navigator.languages && Object.isFrozen(navigator.languages);
  // A canvas exported through another realm must get the same noise.
  const frame = document.createElement('iframe');
  document.documentElement.appendChild(frame);
  const painted = document.createElement('canvas');
  painted.width = painted.height = 8;
  const paint = painted.getContext('2d');
  paint.fillStyle = '#336699';
  paint.fillRect(0, 0, 8, 8);
  out.instances.crossRealmExport = frame.contentWindow.HTMLCanvasElement.prototype.toDataURL.call(painted) === painted.toDataURL();
  frame.remove();

  // Use every patched API with real receivers while a page hooks the
  // builtins an implementation might call: none may be called.
  const gl = document.createElement('canvas').getContext('webgl');
  const canvas = document.createElement('canvas');
  canvas.width = canvas.height = 4;
  const ctx = canvas.getContext('2d');
  ctx.fillRect(0, 0, 4, 4);
  const hooked = [
    [Function.prototype, 'apply'], [Function.prototype, 'call'], [Function.prototype, 'bind'],
    [Reflect, 'apply'], [Reflect, 'getPrototypeOf'], [Reflect, 'setPrototypeOf'], [Reflect, 'defineProperty'],
    [Object, 'getOwnPropertyDescriptor'], [Object, 'defineProperty'], [Object, 'create'],
    [Object, 'getPrototypeOf'], [Object, 'keys'], [Object, 'entries'], [Object.prototype, 'hasOwnProperty'],
    [WeakMap.prototype, 'get'], [WeakMap.prototype, 'has'], [WeakMap.prototype, 'set'],
    [WeakSet.prototype, 'has'], [WeakSet.prototype, 'add'],
    [RegExp.prototype, 'exec'], [RegExp.prototype, 'test'], [String.prototype, 'startsWith'],
    [Array.prototype, 'map'], [Array.prototype, 'filter'], [Array.prototype, 'slice'], [Array.prototype, 'push'],
    [Array.prototype, Symbol.iterator], [Array, 'from'], [Promise.prototype, 'then'], [Promise, 'reject'],
    [Math, 'imul'], [Document.prototype, 'createElement'],
    [CanvasRenderingContext2D.prototype, 'drawImage'], [CanvasRenderingContext2D.prototype, 'putImageData'],
    [HTMLCanvasElement.prototype, 'getContext'],
  ];
  // The hooks themselves use only `Reflect.apply`, captured first, and
  // indexed writes, so they call nothing they hook.
  const apply = Reflect.apply;
  let calls = [];
  const saved = [];
  for (let i = 0; i < hooked.length; i++) {
    const [owner, key] = hooked[i];
    const original = owner[key];
    saved[i] = [owner, key, original];
    owner[key] = function (...args) { calls[calls.length] = String(key); return apply(original, this, args); };
  }
  const exercised = [];
  const exercise = (fn) => { calls = []; fn(); exercised[exercised.length] = calls; };
  exercise(() => [navigator.languages, navigator.language]);
  exercise(() => [gl.getParameter(37445), gl.getParameter(37446), gl.getParameter(gl.MAX_TEXTURE_SIZE)]);
  exercise(() => [canvas.toDataURL(), ctx.getImageData(1, 1, 2, 2)]);
  exercise(() => {
    const voices = speechSynthesis.getVoices();
    for (let i = 0; i < voices.length; i++) [voices[i].name, voices[i].lang, voices[i].default];
  });
  exercise(() => new AudioBuffer({ length: 200, sampleRate: 8000 }).getChannelData(0));
  exercise(() => [gl.getParameter.toString(), canvas.toDataURL.toString()]);
  calls = [];
  const devices = await navigator.mediaDevices.enumerateDevices();
  for (let i = 0; i < devices.length; i++) {
    const d = devices[i];
    [d.kind, d.deviceId, d.label, d.groupId, d.toJSON()];
  }
  exercised[exercised.length] = calls;
  for (let i = 0; i < saved.length; i++) saved[i][0][saved[i][1]] = saved[i][2];
  out.hookCalls = exercised;
  return out;
})();
</script>";

// Regression: a patched getter or method called with a foreign receiver
// threw with eoka's Proxy trap on the stack (`at Object.apply
// (<anonymous>:80:21)`), the standard illegal-invocation lie probe, and the
// old tests only compared `toString`. Every patch must be indistinguishable
// from plain Chrome on the same binary: stack text, stack depth under
// `Error.stackTraceLimit`, the frames a page's `prepareStackTrace` sees,
// descriptor shapes, and no calls into builtins a page can hook.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn patched_members_behave_like_plain_chrome() {
    let fixture = HttpFixture::html(BEHAVIOUR_PAGE).await;
    let read = |browser: eoka::Browser| {
        let url = fixture.url.clone();
        async move {
            let page = browser.new_page(&url).await.unwrap();
            let v: Value = page.eval("window.behaviour").await.unwrap();
            browser.close().await.unwrap();
            v
        }
    };
    let plain = launch(|c| c.mode = eoka::Mode::Plain).await;
    let version = plain.version().await.unwrap();
    let version = version.rsplit('/').next().unwrap().to_string();
    let plain = read(plain).await;
    // Every patch on: noise, spoofing, and a Windows identity on this Linux
    // host for the speech voices.
    let stealth = read(
        launch(|c| {
            let stealth = c.stealth_mut().unwrap();
            stealth.fingerprint_noise = true;
            stealth.user_agent = Some(format!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{version} Safari/537.36"));
        })
        .await,
    )
    .await;
    let mut differences = Vec::new();
    for section in ["plain", "limit1", "prepared", "shapes", "instances"] {
        for (name, native) in plain[section].as_object().unwrap() {
            let ours = &stealth[section][name];
            match (native.as_array(), ours.as_array()) {
                (Some(native), Some(ours)) if section == "shapes" => {
                    for (index, entry) in native.iter().enumerate() {
                        if ours.get(index) != Some(entry) {
                            differences.push(format!(
                                "{section} {name}[{index}]: {entry} vs {:?}",
                                ours.get(index)
                            ));
                        }
                    }
                    if ours.len() != native.len() {
                        differences.push(format!(
                            "{section} {name}: {} vs {} members",
                            native.len(),
                            ours.len()
                        ));
                    }
                }
                _ if ours != native => {
                    differences.push(format!("{section} {name}: {native} vs {ours}"));
                }
                _ => {}
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    for calls in stealth["hookCalls"].as_array().unwrap() {
        assert_eq!(calls, &serde_json::json!([]), "{:#}", stealth["hookCalls"]);
    }
}

// Regression: identities drew `deviceMemory` (4 or 8) and the CPU count
// (4..16) at random, so a 4-core host claimed 16 cores, which worker timing
// refutes, and Chrome 147+ reports up to 32 GB anyway. They also claimed a
// fixed `Not?A_Brand` brand, which Chrome derives from its major version.
// The default identity reports what the host's Chrome reports, including its
// reduced user agent (Chrome/156.0.0.0, never the full version).
#[tokio::test]
#[ignore = "requires Chrome"]
async fn default_identity_reports_the_hosts_chrome() {
    const PROBE: &str = r"(async () => {
  const read = () => {
    const grease = navigator.userAgentData.brands.find(b => b.brand !== 'Chromium' && b.brand !== 'Google Chrome');
    return [navigator.hardwareConcurrency, navigator.deviceMemory, grease.brand, grease.version,
      /Chrome\/([\d.]+)/.exec(navigator.userAgent)[1]];
  };
  const source = 'postMessage((' + read + ')())';
  const worker = new Worker(URL.createObjectURL(new Blob([source], { type: 'text/javascript' })));
  const fromWorker = await new Promise(resolve => { worker.onmessage = e => resolve(e.data); });
  worker.terminate();
  return { page: read(), worker: fromWorker };
})()";
    let fixture = blank_fixture().await;
    let mut seen = Vec::new();
    for plain in [true, false] {
        let browser = launch(|c| {
            if plain {
                c.mode = eoka::Mode::Plain;
            }
        })
        .await;
        let page = browser.new_page(&fixture.url).await.unwrap();
        let v: Value = page.eval(PROBE).await.unwrap();
        let product = browser.version().await.unwrap();
        browser.close().await.unwrap();
        assert_eq!(v["page"], v["worker"], "{v}");
        let major = product
            .rsplit('/')
            .next()
            .unwrap()
            .split('.')
            .next()
            .unwrap();
        assert_eq!(
            v["page"][4],
            format!("{major}.0.0.0"),
            "Chrome reduces its user agent to the major version"
        );
        seen.push(v["page"].clone());
    }
    assert_eq!(seen[0], seen[1], "plain vs stealth");
}

// Voices and media devices are made by eoka where the host has none. They
// must look like Chrome's own: no own properties, the interface's getters
// answer, new objects in a new array on each call, and the
// empty pre-permission values Chrome gives every page.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn made_up_voices_and_devices_look_native() {
    const PROBE: &str = r"(async () => {
  const voices = speechSynthesis.getVoices();
  const devices = await navigator.mediaDevices.enumerateDevices();
  return {
    voices: voices.map(v => [v.name, v.lang, v.voiceURI, v.localService, v.default,
      Object.getOwnPropertyNames(v).length, v instanceof SpeechSynthesisVoice, JSON.stringify(v)]),
    freshArray: speechSynthesis.getVoices() !== voices,
    sameVoices: speechSynthesis.getVoices()[0] === voices[0],
    devices: devices.map(d => [d.kind, d.deviceId, d.label, d.groupId, Object.getOwnPropertyNames(d).length,
      d.constructor.name, Object.prototype.toString.call(d), JSON.stringify(d),
      d instanceof InputDeviceInfo ? JSON.stringify(d.getCapabilities()) : null]),
  };
})()";
    let fixture = blank_fixture().await;
    let browser = windows_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(PROBE).await.unwrap();
    browser.close().await.unwrap();
    eprintln!("{v:#}");
    let voices = v["voices"].as_array().unwrap();
    assert!(!voices.is_empty(), "{v}");
    assert!(
        voices[0][0].as_str().unwrap().starts_with("Microsoft"),
        "{v}"
    );
    for voice in voices {
        assert_eq!(voice[5], 0, "own properties: {voice}");
        assert_eq!(voice[6], true, "{voice}");
        assert_eq!(voice[7], "{}", "{voice}");
    }
    assert_eq!(v["freshArray"], true);
    assert_eq!(
        v["sameVoices"], false,
        "Chrome on Windows makes new voices per call"
    );
    let devices = v["devices"].as_array().unwrap();
    assert!(!devices.is_empty(), "{v}");
    let mut kinds = Vec::new();
    for device in devices {
        let kind = device[0].as_str().unwrap();
        kinds.push(kind);
        assert_eq!(device[1], "", "{device}");
        assert_eq!(device[2], "", "{device}");
        assert_eq!(device[3], "", "{device}");
        assert_eq!(device[4], 0, "own properties: {device}");
        let interface = if kind == "audiooutput" {
            "MediaDeviceInfo"
        } else {
            "InputDeviceInfo"
        };
        assert_eq!(device[5], interface, "{device}");
        assert_eq!(device[6], format!("[object {interface}]"), "{device}");
        assert_eq!(
            device[7],
            format!(r#"{{"deviceId":"","kind":"{kind}","label":"","groupId":""}}"#),
            "{device}"
        );
        if kind != "audiooutput" {
            assert_eq!(device[8], "{}", "{device}");
        }
    }
    let mut unique = kinds.clone();
    unique.dedup();
    assert_eq!(unique, kinds, "at most one device of each kind: {kinds:?}");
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
    let browser = windows_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval(PROBE).await.unwrap();
    browser.close().await.unwrap();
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
            // The first context waits until Chrome's graphics have started, which took
            // a busy runner 11 s. A worker waits for that without holding the page.
            "(async () => { \
             const source = `new OffscreenCanvas(1, 1).getContext('webgl'); postMessage(1)`; \
             const started = new Worker(URL.createObjectURL(new Blob([source]))); \
             await new Promise(done => { started.onmessage = done; }); \
             const gl = document.createElement('canvas').getContext('webgl'); \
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
    let browser = windows_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval("window.result").await.unwrap();
    browser.close().await.unwrap();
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
    let browser = windows_browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let v: Value = page.eval("window.result").await.unwrap();
    browser.close().await.unwrap();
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

/// Clicks `selector` and returns the tab it opens.
async fn popup_opened_by(
    browser: &eoka::Browser,
    page: &eoka::Page,
    selector: &str,
) -> eoka::TabInfo {
    let tabs = browser.tabs().await.unwrap();
    let before: Vec<_> = tabs.into_iter().map(|tab| tab.id).collect();
    page.locator(selector).click().await.unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let tabs = browser.tabs().await.unwrap();
        if let Some(tab) = tabs.into_iter().find(|tab| !before.contains(&tab.id)) {
            return tab;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the popup never opened"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// Regression: a popup opened at about:blank and written by its opener ran the
// evasions several times in one realm, and each toString handed a function
// to another, which handed it back: every `toString` there,
// and every eval that printed a function, threw "Maximum call stack size".
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_blank_popup_written_by_its_opener_prints_functions() {
    let fixture = blank_fixture().await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    page.eval("document.body.innerHTML = '<button id=go>Go</button>'; go.onclick = () => { const child = window.open('about:blank'); child.document.body.innerHTML = '<p id=ready>Ready</p>' }")
        .discard()
        .await
        .unwrap();
    let child = popup_opened_by(&browser, &page, "#go").await;
    let child = browser.attach_page(&child.id).await.unwrap();
    let printed: Value = child
        .eval(
            r"[
  Function.prototype.toString.call(Function.prototype.toString),
  String(Object.getOwnPropertyDescriptor(Navigator.prototype, 'languages').get),
  String(() => 1),
  document.querySelector('#ready').textContent,
]",
        )
        .await
        .unwrap();
    assert_eq!(
        printed,
        serde_json::json!([
            "function toString() { [native code] }",
            "function get languages() { [native code] }",
            "() => 1",
            "Ready"
        ])
    );
    browser.close().await.unwrap();
}

// Regression: a fresh iframe's own Function.prototype.toString printed the
// source of every eoka replacement, Function.prototype.toString included, and
// then (replacements being proxies) each without its name. The iframe is created the way CreepJS creates it. Then
// `Object.create(replacement).toString()` threw from a frame named
// `Object.toString` where Chrome names it `Function.toString`.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn replacements_look_native_from_another_realm() {
    let fixture = blank_fixture().await;
    let browser = launch(|c| {
        c.stealth_mut().unwrap().fingerprint_noise = true;
        c.stealth_mut().unwrap().user_agent = Some(WINDOWS_UA.into());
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
    enumerateDevices: MediaDevices.prototype.enumerateDevices,
    languages: Object.getOwnPropertyDescriptor(Navigator.prototype, 'languages').get,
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
    // As in Chrome, each realm prints another realm's natives with their
    // names. A native toString prints a foreign Proxy as `function () {
    // [native code] }`; Nordstrom flagged that.
    for (key, name) in [
        ("toString", "toString"),
        ("getParameter", "getParameter"),
        ("toDataURL", "toDataURL"),
        ("enumerateDevices", "enumerateDevices"),
        ("languages", "get languages"),
    ] {
        assert_eq!(
            v[key],
            format!("function {name}() {{ [native code] }}"),
            "{key}: {v}"
        );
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
    let owner = launch(|c| c.mode = eoka::Mode::Plain).await;
    let native: Value = owner
        .new_page("data:text/html,<title>n</title>")
        .await
        .unwrap()
        .eval("[navigator.platform, navigator.userAgent]")
        .await
        .unwrap();
    let browser = eoka::Browser::connect(owner.endpoint().unwrap())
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

// A headless screen had no panel: availHeight equal to height is a
// server's screen. Stealth pages keep room for the platform's panel.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn the_screen_keeps_room_for_a_panel() {
    let fixture = blank_fixture().await;
    let browser = support::browser().await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let (height, avail): (u32, u32) = page
        .eval("[screen.height, screen.availHeight]")
        .await
        .unwrap();
    assert!(avail < height, "availHeight {avail} of {height}");
    browser.close().await.unwrap();
}

/// Serves a blank page and records each request's header names in order.
async fn header_order_fixture() -> (HttpFixture, Arc<Mutex<Vec<Vec<String>>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let fixture = HttpFixture::start(move |request| {
        record.lock().unwrap().push(request.header_names);
        async { Response::html("<title>t</title>") }
    })
    .await;
    (fixture, seen)
}

/// Regression: a stealth client connected to a running Chrome (how the CLI
/// and MCP drive their shared Chrome) sent its user-agent override with
/// `acceptLanguage`, which moves `Accept-Language` from last to right after
/// `User-Agent`, an order no browser sends. Akamai (Lowe's) denied every such
/// session. Launched and connected stealth pages keep Chrome's order.
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn stealth_pages_send_accept_language_last() {
    let (fixture, seen) = header_order_fixture().await;
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
    })
    .await;
    let connected = eoka::Browser::connect(host.endpoint().unwrap())
        .stealth(eoka::Stealth::default(), eoka::Viewport::default())
        .cdp_timeout(Duration::from_secs(5))
        .await
        .unwrap();
    for browser in [&host, &connected] {
        seen.lock().unwrap().clear();
        browser.new_page(&fixture.url).await.unwrap();
        let requests = seen.lock().unwrap().clone();
        let navigation = requests
            .iter()
            .find(|names| names.iter().any(|name| name == "upgrade-insecure-requests"))
            .unwrap_or_else(|| panic!("no navigation request: {requests:?}"));
        assert_eq!(
            navigation.last().map(String::as_str),
            Some("accept-language"),
            "{navigation:?}"
        );
    }
}

/// A stealth client connected to a Chrome that runs other languages takes
/// that Chrome's languages instead of overriding them, so `Accept-Language`
/// stays last (an override moves it right after `User-Agent`).
#[tokio::test]
#[ignore = "requires Chrome; local HTTP fixture"]
async fn connected_stealth_keeps_the_running_chromes_languages() {
    let (fixture, seen) = header_order_fixture().await;
    let host = support::launch(|c| {
        c.launch.extra_args.push("--remote-debugging-port=0".into());
        c.launch.extra_args.push("--accept-lang=de-DE,de".into());
    })
    .await;
    let connect = || {
        eoka::Browser::connect(host.endpoint().unwrap())
            .stealth(eoka::Stealth::default(), eoka::Viewport::default())
            .cdp_timeout(Duration::from_secs(5))
    };
    let first = connect().await.unwrap();
    let native = first.native_languages().unwrap().to_vec();
    assert_eq!(native, ["de-DE", "de"]);
    // The second is told what the first read.
    let second = connect().native_languages(native).await.unwrap();
    for connected in [first, second] {
        seen.lock().unwrap().clear();
        let page = connected.new_page(&fixture.url).await.unwrap();
        let requests = seen.lock().unwrap().clone();
        let navigation = requests
            .iter()
            .find(|names| names.iter().any(|name| name == "upgrade-insecure-requests"))
            .unwrap_or_else(|| panic!("no navigation request: {requests:?}"));
        assert_eq!(
            navigation.last().map(String::as_str),
            Some("accept-language"),
            "{navigation:?}"
        );
        let languages: Vec<String> = page.eval("navigator.languages").await.unwrap();
        assert_eq!(languages, ["de-DE", "de"]);
    }
    // It does not look again.
    let told = connect().native_languages(vec!["fr".into()]).await.unwrap();
    assert_eq!(told.native_languages().unwrap(), ["fr"]);
}

/// A replaced getter is a tell (Nordstrom flagged eoka for it), so the
/// languages getters stay native when Chrome already reports the identity's
/// languages, as a launch passes them to Chrome.
#[tokio::test]
#[ignore = "requires Chrome"]
async fn languages_stay_native_when_chrome_reports_them() {
    let fixture = blank_fixture().await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    let languages: Vec<String> = page.eval("navigator.languages").await.unwrap();
    assert_eq!(languages, ["en-US", "en"]);
    for name in ["languages", "language"] {
        let getter = format!("Object.getOwnPropertyDescriptor(Navigator.prototype, '{name}').get");
        assert_eq!(proxy_layers(&page, &getter).await, 0, "{name} was replaced");
    }
    // The check itself sees a replacement.
    assert_eq!(proxy_layers(&page, "Function.prototype.toString").await, 1);
    browser.close().await.unwrap();
}

/// How many replacements are stacked over the value `expression` returns:
/// 0 for a native, 1 for one eoka proxy.
async fn proxy_layers(page: &eoka::Page, expression: &str) -> usize {
    let evaluated: Value = page
        .session()
        .send(
            "Runtime.evaluate",
            &serde_json::json!({ "expression": expression }),
        )
        .await
        .unwrap();
    let mut object = evaluated["result"]["objectId"]
        .as_str()
        .unwrap()
        .to_string();
    let mut layers = 0;
    loop {
        let properties: Value = page
            .session()
            .send(
                "Runtime.getProperties",
                &serde_json::json!({ "objectId": object, "ownProperties": true }),
            )
            .await
            .unwrap();
        let internal = properties["internalProperties"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !internal.iter().any(|p| p["name"] == "[[Handler]]") {
            return layers;
        }
        layers += 1;
        let target = internal.iter().find(|p| p["name"] == "[[Target]]").unwrap();
        object = target["value"]["objectId"].as_str().unwrap().to_string();
    }
}

/// Regression: Chrome runs a popup's first document's init scripts twice in
/// one window, and every attach to a popup ran them again in its live
/// document, so a blank popup stacked up to four replacements over each
/// patch (toString about 3x slower than the opener's).
#[tokio::test]
#[ignore = "requires Chrome"]
async fn a_popup_runs_the_evasions_once() {
    let fixture = blank_fixture().await;
    let browser = launch(|_| {}).await;
    let page = browser.new_page(&fixture.url).await.unwrap();
    page.eval("document.body.innerHTML = '<button id=blank>Blank</button><button id=none>None</button>'; blank.onclick = () => window.open('about:blank'); none.onclick = () => window.open('')")
        .discard()
        .await
        .unwrap();
    assert_eq!(proxy_layers(&page, "Function.prototype.toString").await, 1);
    for button in ["#blank", "#none"] {
        let popup = popup_opened_by(&browser, &page, button).await;
        // Attaching again must not run the evasions again either.
        browser.attach_page(&popup.id).await.unwrap();
        let popup = browser.attach_page(&popup.id).await.unwrap();
        assert_eq!(
            proxy_layers(&popup, "Function.prototype.toString").await,
            1,
            "{button}"
        );
    }
    browser.close().await.unwrap();
}
