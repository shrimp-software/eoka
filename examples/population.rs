//! Launch N fresh stealth browsers and report how their fingerprints spread.
//!
//! A detector sees many sessions, not one. Values that vary should vary the
//! way a real population does, and values that must agree (a GPU name and
//! what that GPU actually renders, a timezone and the network) must agree in
//! every session.
//!
//! cargo run --release --example population -- [-n 20] [--visible] [--json out.jsonl]

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;

use eoka::{Browser, Result};

const PROBE: &str = r"(async () => {
  const hash = (s) => { let h = 2166136261; for (let i = 0; i < s.length; i++) { h ^= s.charCodeAt(i); h = Math.imul(h, 16777619); } return (h >>> 0).toString(16); };
  const out = {
    timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    offset: new Date().getTimezoneOffset(),
    locale: Intl.DateTimeFormat().resolvedOptions().locale,
    languages: navigator.languages.join(','),
    platform: navigator.platform,
    ua_platform: navigator.userAgentData ? navigator.userAgentData.platform : null,
    cores: navigator.hardwareConcurrency,
    memory: navigator.deviceMemory,
    screen: `${screen.width}x${screen.height}x${devicePixelRatio}`,
  };
  const c = document.createElement('canvas');
  const gl = c.getContext('webgl');
  if (gl) {
    const ext = gl.getExtension('WEBGL_debug_renderer_info');
    out.webgl_vendor = ext ? gl.getParameter(ext.UNMASKED_VENDOR_WEBGL) : null;
    out.webgl_renderer = ext ? gl.getParameter(ext.UNMASKED_RENDERER_WEBGL) : null;
    const p = (k) => { const v = gl.getParameter(k); return v && v.length !== undefined ? Array.from(v).join('x') : v; };
    const hp = gl.getShaderPrecisionFormat(gl.FRAGMENT_SHADER, gl.HIGH_FLOAT);
    out.gpu_params = [p(gl.MAX_TEXTURE_SIZE), p(gl.MAX_VIEWPORT_DIMS), p(gl.MAX_RENDERBUFFER_SIZE),
      p(gl.MAX_VERTEX_UNIFORM_VECTORS), p(gl.MAX_FRAGMENT_UNIFORM_VECTORS), p(gl.ALIASED_LINE_WIDTH_RANGE),
      hp.precision, (gl.getSupportedExtensions() || []).join(',')].join('|');
    out.gpu_params_hash = hash(out.gpu_params);
    c.width = 64; c.height = 64;
    const vs = gl.createShader(gl.VERTEX_SHADER);
    gl.shaderSource(vs, 'attribute vec2 p;varying vec2 v;void main(){v=p;gl_Position=vec4(p,0.,1.);}'); gl.compileShader(vs);
    const fs = gl.createShader(gl.FRAGMENT_SHADER);
    gl.shaderSource(fs, 'precision highp float;varying vec2 v;void main(){gl_FragColor=vec4(sin(v.x*37.1)*.5+.5,cos(v.y*91.7)*.5+.5,fract(v.x*v.y*1e3),1.);}'); gl.compileShader(fs);
    const pr = gl.createProgram(); gl.attachShader(pr, vs); gl.attachShader(pr, fs); gl.linkProgram(pr); gl.useProgram(pr);
    const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, 0,1]), gl.STATIC_DRAW);
    gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
    gl.viewport(0, 0, 64, 64); gl.drawArrays(gl.TRIANGLES, 0, 3);
    const px = new Uint8Array(64 * 64 * 4); gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, px);
    out.webgl_pixels_hash = hash(String.fromCharCode.apply(null, px.subarray(0, 8192)) + String.fromCharCode.apply(null, px.subarray(8192)));
  }
  const c2 = document.createElement('canvas'); c2.width = 200; c2.height = 40;
  const x = c2.getContext('2d'); x.font = '16px Arial'; x.fillStyle = '#f60'; x.fillRect(5, 5, 60, 20);
  x.fillStyle = '#069'; x.fillText('eoka population \u{1F600}', 4, 24);
  out.canvas_hash = hash(c2.toDataURL());
  return out;
})()";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let count = args
        .iter()
        .position(|a| a == "-n")
        .and_then(|i| args.get(i + 1))
        .and_then(|n| n.parse::<usize>().ok())
        .unwrap_or(20);
    let visible = args.iter().any(|a| a == "--visible");
    let json_path = args
        .iter()
        .position(|a| a == "--json")
        .and_then(|i| args.get(i + 1));
    let mut sink = match json_path {
        Some(path) => Some(std::fs::File::create(path)?),
        None => None,
    };

    let mut seen: BTreeMap<String, BTreeMap<String, usize>> = BTreeMap::new();
    let mut renderer_to_params: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut params_to_renderer: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for run in 0..count {
        let browser = Browser::launch_with(|c| c.launch.headless = !visible).await?;
        let page = browser.new_page("data:text/html,<title>p</title>").await?;
        let value: serde_json::Value = page.eval(PROBE).await?;
        browser.close().await?;
        if let Some(file) = sink.as_mut() {
            writeln!(file, "{value}")?;
        }
        let Some(object) = value.as_object() else {
            continue;
        };
        for (key, field) in object {
            if key == "gpu_params" {
                continue;
            }
            let text = field
                .as_str()
                .map_or_else(|| field.to_string(), str::to_string);
            *seen
                .entry(key.clone())
                .or_default()
                .entry(text)
                .or_default() += 1;
        }
        let field = |key: &str| {
            object
                .get(key)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let (renderer, params) = (field("webgl_renderer"), field("gpu_params_hash"));
        renderer_to_params
            .entry(renderer.clone())
            .or_default()
            .insert(params.clone());
        params_to_renderer
            .entry(params)
            .or_default()
            .insert(renderer);
        eprintln!("session {}/{count} done", run + 1);
    }

    println!("## Distinct values over {count} fresh sessions\n");
    println!("| field | distinct | most common (share) |");
    println!("|---|---|---|");
    for (key, values) in &seen {
        let (top, top_count) = values
            .iter()
            .max_by_key(|(_, n)| **n)
            .map_or(("", 0), |(v, n)| (v.as_str(), *n));
        let shown: String = top.chars().take(70).collect();
        println!(
            "| {key} | {} | `{shown}` ({top_count}/{count}) |",
            values.len()
        );
    }
    println!("\n## Coherence: claimed GPU vs what the GPU reports\n");
    for (params, renderers) in &params_to_renderer {
        if renderers.len() > 1 {
            println!(
                "- one real GPU (params {params}) claimed {} different renderers: {:?}",
                renderers.len(),
                renderers
            );
        }
    }
    if params_to_renderer.values().all(|r| r.len() <= 1) {
        println!("- every renderer string maps to one parameter set");
    }
    Ok(())
}
