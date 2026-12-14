//! Performance benchmark: startup, page and context creation, action
//! latency, memory per browser/context/page, and throughput under parallel
//! sessions. Everything runs against a local HTTP fixture, so results don't
//! depend on the network.
//!
//! ```bash
//! cargo run --release --example bench                    # full run (~3 min)
//! cargo run --release --example bench -- --quick         # smaller samples (~1 min)
//! cargo run --release --example bench -- --json out.json # also write JSON
//! cargo run --release --example bench -- --only startup,actions
//! ```
//!
//! Sections: `startup`, `pages`, `fetch`, `actions`, `memory`, `throughput`.
//! Memory (PSS) and CPU come from `/proc` and are reported on Linux only.
//! Set `EOKA_TEST_CHROME_PATH` to pick the Chrome binary.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eoka::{
    Action, Browser, BrowserConfig, BrowserContext, BrowserPool, ClickCount, Expectation,
    InputMode, LocatorSpec, Pace, Page,
};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type BenchResult<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const FORM_PAGE: &str = "<!doctype html><title>bench</title>\
<input id=name><button id=go onclick=\"document.getElementById('out').textContent='Hello '+document.getElementById('name').value\">Go</button>\
<p id=out></p>";

/// A JSON body for `/api`, the call a page would make for its data.
const API_BODY: &str = r#"{"items":[{"id":1,"name":"Item one","price":9.99},{"id":2,"name":"Item two","price":19.99}],"next":"cursor-2"}"#;

/// Start a minimal HTTP server on `host`: `/` is a small form, `/big` a page
/// with 5,000 list items and a button at the end, `/api` a JSON response.
async fn serve_fixture(host: &str) -> BenchResult<String> {
    let listener = tokio::net::TcpListener::bind((host, 0)).await?;
    let address = listener.local_addr()?;
    let big: Arc<str> = {
        let mut html = String::from("<!doctype html><title>big</title><ul>");
        for index in 0..5000 {
            let _ = write!(html, "<li class=item>Item number {index}</li>");
        }
        html.push_str(
            "</ul><button id=last onclick=\"this.textContent='done'\">Last button</button>",
        );
        html.into()
    };
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                continue;
            };
            let big = Arc::clone(&big);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buffer = [0u8; 2048];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => return,
                        Ok(read) => request.extend_from_slice(buffer.get(..read).unwrap_or(&[])),
                    }
                }
                let line = String::from_utf8_lossy(&request);
                let (status, body): (&str, &str) = if line.starts_with("GET /big ") {
                    ("200 OK", &big)
                } else if line.starts_with("GET /api ") {
                    ("200 OK", API_BODY)
                } else if line.starts_with("GET / ") || line.starts_with("GET /visit") {
                    ("200 OK", FORM_PAGE)
                } else {
                    ("404 Not Found", "")
                };
                // `/visit` pages may enter the back/forward cache; `no-store`
                // keeps the others out of it.
                let cache = if line.starts_with("GET /visit") {
                    "max-age=0"
                } else {
                    "no-store"
                };
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nCache-Control: {cache}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
            });
        }
    });
    Ok(format!("http://{address}"))
}

fn configure(config: &mut BrowserConfig) {
    config.launch.chrome_path = std::env::var_os("EOKA_TEST_CHROME_PATH").map(Into::into);
}

fn config() -> BrowserConfig {
    let mut config = BrowserConfig::default();
    configure(&mut config);
    config
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Summary statistics (milliseconds) of a sample.
fn summarize(mut samples: Vec<f64>) -> Value {
    if samples.is_empty() {
        return json!({ "n": 0 });
    }
    samples.sort_by(f64::total_cmp);
    let at = |quantile: f64| {
        let last = samples.len() - 1;
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a percentile index of a small sample"
        )]
        let index = ((last as f64) * quantile).round() as usize;
        samples.get(index.min(last)).copied().unwrap_or_default()
    };
    #[expect(clippy::cast_precision_loss, reason = "a small sample count")]
    let mean = samples.iter().sum::<f64>() / samples.len() as f64;
    json!({
        "n": samples.len(),
        "p50": round(at(0.5)),
        "p95": round(at(0.95)),
        "min": round(at(0.0)),
        "max": round(at(1.0)),
        "mean": round(mean),
    })
}

fn round(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

/// Time `iterations` runs of an async step, in milliseconds.
async fn sample<F, Fut, T>(iterations: usize, mut step: F) -> BenchResult<Value>
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = BenchResult<T>>,
{
    let mut samples = Vec::with_capacity(iterations);
    for iteration in 0..iterations {
        let start = Instant::now();
        step(iteration).await?;
        samples.push(ms(start.elapsed()));
    }
    Ok(summarize(samples))
}

fn print_row(name: &str, stats: &Value) {
    println!(
        "  {name:<34} p50 {:>8.1} ms   p95 {:>8.1} ms   (n={})",
        stats["p50"].as_f64().unwrap_or_default(),
        stats["p95"].as_f64().unwrap_or_default(),
        stats["n"]
    );
}

// ---------------------------------------------------------------------------
// /proc accounting (Linux only)

/// Processes descended from this one: Chrome and its helpers.
#[cfg(target_os = "linux")]
fn descendants() -> Vec<u32> {
    let mut parents: Vec<(u32, u32)> = Vec::new();
    if let Ok(entries) = std::fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
            else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            let Some((_, rest)) = stat.rsplit_once(')') else {
                continue;
            };
            if let Some(ppid) = rest.split_whitespace().nth(1).and_then(|p| p.parse().ok()) {
                parents.push((pid, ppid));
            }
        }
    }
    let mut found = vec![std::process::id()];
    let mut index = 0;
    while let Some(&parent) = found.get(index) {
        for &(pid, ppid) in &parents {
            if ppid == parent && !found.contains(&pid) {
                found.push(pid);
            }
        }
        index += 1;
    }
    found.remove(0);
    found
}

/// Proportional set size of all descendant processes, in MiB.
#[cfg(target_os = "linux")]
#[expect(clippy::unnecessary_wraps, reason = "None where /proc is missing")]
fn tree_pss_mib() -> Option<f64> {
    let mut kib = 0u64;
    for pid in descendants() {
        let Ok(rollup) = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")) else {
            continue;
        };
        for line in rollup.lines() {
            if let Some(value) = line.strip_prefix("Pss:") {
                kib += value
                    .trim()
                    .trim_end_matches("kB")
                    .trim()
                    .parse::<u64>()
                    .unwrap_or(0);
            }
        }
    }
    #[expect(clippy::cast_precision_loss, reason = "KiB totals fit in f64")]
    Some(round(kib as f64 / 1024.0))
}

/// CPU seconds (user + system) used by descendant processes that are still
/// running.
#[cfg(target_os = "linux")]
#[expect(clippy::unnecessary_wraps, reason = "None where /proc is missing")]
fn tree_cpu_seconds() -> Option<f64> {
    let mut ticks = 0u64;
    for pid in descendants() {
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        let Some((_, rest)) = stat.rsplit_once(')') else {
            continue;
        };
        let fields: Vec<&str> = rest.split_whitespace().collect();
        // utime and stime are fields 14 and 15; `rest` starts at field 3.
        for field in [11, 12] {
            ticks += fields
                .get(field)
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0);
        }
    }
    #[expect(clippy::cast_precision_loss, reason = "tick totals fit in f64")]
    Some(ticks as f64 / 100.0)
}

/// CPU seconds (user + system) used by this process: eoka itself.
#[cfg(target_os = "linux")]
fn own_cpu_seconds() -> Option<f64> {
    let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
    let (_, rest) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ticks = fields.get(11)?.parse::<u64>().ok()? + fields.get(12)?.parse::<u64>().ok()?;
    #[expect(clippy::cast_precision_loss, reason = "tick totals fit in f64")]
    Some(ticks as f64 / 100.0)
}

#[cfg(not(target_os = "linux"))]
fn own_cpu_seconds() -> Option<f64> {
    None
}

#[cfg(not(target_os = "linux"))]
fn tree_pss_mib() -> Option<f64> {
    None
}

#[cfg(not(target_os = "linux"))]
fn tree_cpu_seconds() -> Option<f64> {
    None
}

fn process_count() -> usize {
    #[cfg(target_os = "linux")]
    {
        descendants().len()
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

/// Let Chrome settle (GC, lazy helper processes) before reading memory.
async fn settled_pss() -> Option<f64> {
    tokio::time::sleep(Duration::from_millis(1500)).await;
    tree_pss_mib()
}

// ---------------------------------------------------------------------------
// Sections

async fn bench_startup(quick: bool) -> BenchResult<Value> {
    println!("startup");
    let runs = if quick { 3 } else { 8 };
    let mut launch = Vec::new();
    let mut first_page = Vec::new();
    let mut close = Vec::new();
    for _ in 0..runs {
        let start = Instant::now();
        let browser = Browser::launch_with(configure).await?;
        launch.push(ms(start.elapsed()));
        let start = Instant::now();
        let page = browser.new_blank_page().await?;
        first_page.push(ms(start.elapsed()));
        drop(page);
        let start = Instant::now();
        browser.close().await?;
        close.push(ms(start.elapsed()));
    }
    let first_launch = launch.first().copied().unwrap_or_default();
    let launch = summarize(launch);
    let first_page = summarize(first_page);
    let close = summarize(close);
    println!("  first launch in this process          {first_launch:>8.1} ms");
    print_row("launch", &launch);
    print_row("first blank page", &first_page);
    print_row("close", &close);

    let pool_size = if quick { 2 } else { 4 };
    let start = Instant::now();
    let pool = BrowserPool::new(config(), pool_size).await?;
    let pool_fill = ms(start.elapsed());
    let acquire = sample(pool_size, |_| async {
        let browser = pool.acquire().await?;
        browser.close().await?;
        Ok(())
    })
    .await?;
    pool.close().await?;
    println!("  BrowserPool::new({pool_size})                  {pool_fill:>8.1} ms");
    print_row("pool acquire + close (warm)", &acquire);

    Ok(json!({
        "first_launch_ms": round(first_launch),
        "launch_ms": launch,
        "first_blank_page_ms": first_page,
        "close_ms": close,
        "pool_new_ms": round(pool_fill),
        "pool_size": pool_size,
        "pool_acquire_close_ms": acquire,
    }))
}

async fn bench_pages(base: &str, quick: bool) -> BenchResult<Value> {
    println!("pages and contexts");
    let runs = if quick { 5 } else { 20 };
    let browser = Browser::launch_with(configure).await?;
    let url = format!("{base}/");

    let blank = sample(runs, |_| async {
        let page = browser.new_blank_page().await?;
        browser.close_tab(page.target_id()).await?;
        Ok(())
    })
    .await?;
    let with_url = sample(runs, |_| async {
        let page = browser.new_page(&url).await?;
        browser.close_tab(page.target_id()).await?;
        Ok(())
    })
    .await?;
    let context_create = sample(runs, |_| async {
        let context = browser.new_context().await?;
        context.close().await?;
        Ok(())
    })
    .await?;
    let context_page = sample(runs, |_| async {
        let context = browser.new_context().await?;
        context.new_page(&url).await?;
        context.close().await?;
        Ok(())
    })
    .await?;
    browser.close().await?;

    print_row("new_blank_page + close_tab", &blank);
    print_row("new_page(fixture) + close_tab", &with_url);
    print_row("new_context + close", &context_create);
    print_row("new_context + new_page + close", &context_page);
    Ok(json!({
        "new_blank_page_ms": blank,
        "new_page_fixture_ms": with_url,
        "new_context_close_ms": context_create,
        "context_page_close_ms": context_page,
    }))
}

/// A site's data through a page load versus a request through Chrome.
async fn bench_fetch(base: &str, quick: bool) -> BenchResult<Value> {
    println!("requests through Chrome");
    let runs = if quick { 10 } else { 50 };
    let browser = Browser::launch_with(configure).await?;
    let api = eoka::FetchRequest::get(format!("{base}/api"));
    let big = format!("{base}/big");
    let page = browser.new_blank_page().await?;

    let load = sample(runs, |_| async {
        page.goto(&big).await?;
        Ok(())
    })
    .await?;
    let first = sample(runs, |_| async {
        let context = browser.new_context().await?;
        context.fetch(&api).await?;
        context.close().await?;
        Ok(())
    })
    .await?;
    let context_only = sample(runs, |_| async {
        browser.new_context().await?.close().await?;
        Ok(())
    })
    .await?;
    browser.fetch(&api).await?;
    let warm = sample(runs, |_| async {
        browser.fetch(&api).await?;
        Ok(())
    })
    .await?;
    let from_page = sample(runs, |_| async {
        page.fetch(&api).await?;
        Ok(())
    })
    .await?;
    browser.close().await?;

    print_row("goto(5,000-item page)", &load);
    print_row("new_context + fetch + close", &first);
    print_row("new_context + close", &context_only);
    print_row("browser.fetch (warm origin)", &warm);
    print_row("page.fetch", &from_page);
    Ok(json!({
        "goto_big_ms": load,
        "context_first_fetch_ms": first,
        "context_only_ms": context_only,
        "browser_fetch_warm_ms": warm,
        "page_fetch_ms": from_page,
    }))
}

fn out_text(value: &str) -> Expectation {
    Expectation::Text {
        target: LocatorSpec::css("#out"),
        value: value.into(),
        matching: eoka::TextMatch::Exact,
    }
}

/// Type into `#name` at machine speed, not a stealth page's human pace.
fn sequential_fill(value: String) -> Action {
    Action::Fill {
        target: "#name".into(),
        value,
        input_mode: Some(InputMode::Sequential),
    }
}

/// A click that jumps to its target: the engine's own cost, without the
/// human path a stealth page's clicks take by default.
fn native_click(selector: &str) -> Action {
    Action::Click {
        target: selector.into(),
        pace: Some(Pace::Native),
        count: ClickCount::Single,
    }
}

/// Fill the field, then time a click that must change `#out`.
async fn click_expecting(page: &Page, pace: Option<Pace>, runs: usize) -> BenchResult<Value> {
    sample(runs, |iteration| async move {
        page.act(sequential_fill(format!("c{iteration}"))).await?;
        let start = Instant::now();
        page.act(Action::Click {
            target: "#go".into(),
            pace,
            count: ClickCount::Single,
        })
        .expect(out_text(&format!("Hello c{iteration}")))
        .await?;
        Ok(start.elapsed())
    })
    .await
}

async fn bench_actions(base: &str, quick: bool) -> BenchResult<Value> {
    println!("actions (one page, local fixture)");
    let runs = if quick { 10 } else { 40 };
    let browser = Browser::launch_with(configure).await?;
    let page = browser.new_page(&format!("{base}/")).await?;
    let url = format!("{base}/");
    let mut results = BTreeMap::new();
    let (go, absent) = (&page.locator("#go"), &page.locator("#absent"));

    results.insert(
        "goto",
        sample(runs, |_| async { Ok(page.goto(&url).await?) }).await?,
    );
    results.insert(
        "eval",
        sample(runs, |_| async { Ok(page.eval::<i64>("1 + 1").await?) }).await?,
    );
    results.insert(
        "find",
        sample(runs, |_| async { Ok(go.element().await.map(drop)?) }).await?,
    );
    results.insert(
        "exists_missing",
        sample(runs, |_| async { Ok(absent.exists().await?) }).await?,
    );
    results.insert(
        "fill",
        sample(runs, |iteration| {
            let page = &page;
            async move { Ok(page.act(sequential_fill(format!("v{iteration}"))).await?) }
        })
        .await?,
    );
    results.insert(
        "click_expecting",
        click_expecting(&page, Some(Pace::Native), runs).await?,
    );
    // A stealth page's default click: the human path.
    results.insert(
        "click_expecting_human",
        click_expecting(&page, None, runs).await?,
    );
    results.insert(
        "click_unverified",
        sample(runs, |_| async { Ok(page.act(native_click("#go")).await?) }).await?,
    );
    results.insert(
        "screenshot",
        sample(runs, |_| async { Ok(page.screenshot().await?) }).await?,
    );
    results.insert(
        "text",
        sample(runs, |_| async { Ok(page.text().await?) }).await?,
    );

    // A 5,000-element page.
    page.goto(format!("{base}/big")).await?;
    results.insert(
        "big_find_by_text_last",
        sample(runs, |_| async {
            Ok(page.locator("text:Last button").element().await.map(drop)?)
        })
        .await?,
    );
    results.insert(
        "big_find_all_items",
        sample(runs, |_| async {
            Ok(page.locator("li.item").count().await?)
        })
        .await?,
    );
    // A miss right after load (nothing to reuse), then repeated misses, as
    // in a wait for an element that never comes.
    let mut first_miss = Vec::with_capacity(runs);
    for _ in 0..runs {
        page.goto(format!("{base}/big")).await?;
        let start = Instant::now();
        let _ = absent.exists().await?;
        first_miss.push(ms(start.elapsed()));
    }
    results.insert("big_exists_missing_first", summarize(first_miss));
    results.insert(
        "big_exists_missing_repeated",
        sample(runs, |_| async { Ok(absent.exists().await?) }).await?,
    );
    results.insert(
        "big_text",
        sample(runs, |_| async { Ok(page.text().await?) }).await?,
    );
    results.insert(
        "big_click_unverified",
        sample(runs, |_| async {
            Ok(page.act(native_click("#last")).await?)
        })
        .await?,
    );
    browser.close().await?;

    for (name, stats) in &results {
        print_row(name, stats);
    }
    Ok(json!(results))
}

/// Memory of one scenario: open `setup` and read the process tree's PSS.
async fn bench_memory(base: &str, quick: bool) -> BenchResult<Value> {
    println!("memory (PSS of Chrome's process tree)");
    let n = if quick { 4 } else { 10 };
    let url = format!("{base}/");
    let mut results = BTreeMap::new();

    let baseline = tree_pss_mib();
    if baseline.is_none() {
        println!("  (memory is measured on Linux only)");
        return Ok(Value::Null);
    }

    let browser = Browser::launch_with(configure).await?;
    let first = browser.new_page(&url).await?;
    let one_page = settled_pss().await;
    let processes_one = process_count();
    let mut pages = Vec::new();
    for _ in 1..n {
        pages.push(browser.new_page(&url).await?);
    }
    let n_pages = settled_pss().await;
    let processes_pages = process_count();
    drop(pages);
    drop(first);
    browser.close().await?;

    // One tab visiting n sites: what the back/forward cache keeps alive.
    // Each site has its own renderer; Linux routes all of 127/8 to loopback.
    let browser = Browser::launch_with(configure).await?;
    let page = browser.new_page(&url).await?;
    for index in 0..n {
        let site = serve_fixture(&format!("127.0.0.{}", index + 2)).await?;
        page.goto(format!("{site}/visit")).await?;
    }
    let browsed = settled_pss().await;
    let processes_browsed = process_count();
    drop(page);
    browser.close().await?;

    let browser = Browser::launch_with(configure).await?;
    let mut contexts: Vec<(BrowserContext, Page)> = Vec::new();
    for _ in 0..n {
        let context = browser.new_context().await?;
        let page = context.new_page(&url).await?;
        contexts.push((context, page));
    }
    let n_contexts = settled_pss().await;
    let processes_contexts = process_count();
    drop(contexts);
    browser.close().await?;

    let mut browsers = Vec::new();
    for _ in 0..n {
        let browser = Browser::launch_with(configure).await?;
        let page = browser.new_page(&url).await?;
        browsers.push((browser, page));
    }
    let n_browsers = settled_pss().await;
    let processes_browsers = process_count();
    for (browser, _) in browsers {
        browser.close().await?;
    }

    let line = |name: &str, mib: Option<f64>, processes: usize| {
        println!(
            "  {name:<34} {:>8.1} MiB   ({processes} processes)",
            mib.unwrap_or_default()
        );
    };
    line("1 browser, 1 page", one_page, processes_one);
    line(&format!("1 browser, {n} pages"), n_pages, processes_pages);
    line(
        &format!("1 tab after visiting {n} sites"),
        browsed,
        processes_browsed,
    );
    line(
        &format!("1 browser, {n} contexts x 1 page"),
        n_contexts,
        processes_contexts,
    );
    line(
        &format!("{n} browsers x 1 page"),
        n_browsers,
        processes_browsers,
    );

    results.insert("n", json!(n));
    results.insert("one_browser_one_page_mib", json!(one_page));
    results.insert("one_browser_n_pages_mib", json!(n_pages));
    results.insert("one_tab_n_visits_mib", json!(browsed));
    results.insert("one_browser_n_contexts_mib", json!(n_contexts));
    results.insert("n_browsers_mib", json!(n_browsers));
    results.insert(
        "processes",
        json!({
            "one_page": processes_one,
            "n_pages": processes_pages,
            "n_visits": processes_browsed,
            "n_contexts": processes_contexts,
            "n_browsers": processes_browsers,
        }),
    );
    Ok(json!(results))
}

/// One task: navigate, fill, click with verification.
async fn task(page: &Page, url: &str, worker: usize, iteration: usize) -> BenchResult<()> {
    page.goto(url).await?;
    let value = format!("w{worker}i{iteration}");
    page.act(sequential_fill(value.clone())).await?;
    page.act(native_click("#go"))
        .expect(out_text(&format!("Hello {value}")))
        .await?;
    Ok(())
}

#[derive(Clone, Copy, Debug)]
enum Isolation {
    /// Each worker gets a tab in one browser's default context.
    Tabs,
    /// Each worker gets its own context in one browser.
    Contexts,
    /// Each worker gets its own browser.
    Browsers,
}

/// One worker's session: its own browser or context (when it has one) and
/// its page.
type Session = (Option<Browser>, Option<BrowserContext>, Page);

/// Open `workers` sessions with `isolation`, returning the shared browser
/// (for tabs and contexts), the sessions and how long opening took.
async fn open_sessions(
    url: &str,
    isolation: Isolation,
    workers: usize,
) -> BenchResult<(Option<Arc<Browser>>, Vec<Session>, Duration)> {
    let shared = match isolation {
        Isolation::Browsers => None,
        Isolation::Tabs | Isolation::Contexts => {
            Some(Arc::new(Browser::launch_with(configure).await?))
        }
    };
    let setup_start = Instant::now();
    let mut sessions = Vec::with_capacity(workers);
    for _ in 0..workers {
        let session = match (&shared, isolation) {
            (Some(browser), Isolation::Tabs) => (None, None, browser.new_page(url).await?),
            (Some(browser), _) => {
                let context = browser.new_context().await?;
                let page = context.new_page(url).await?;
                (None, Some(context), page)
            }
            (None, _) => {
                let browser = Browser::launch_with(configure).await?;
                let page = browser.new_page(url).await?;
                (Some(browser), None, page)
            }
        };
        sessions.push(session);
    }
    Ok((shared, sessions, setup_start.elapsed()))
}

async fn run_workers(
    base: &str,
    isolation: Isolation,
    workers: usize,
    duration: Duration,
) -> BenchResult<Value> {
    let url = format!("{base}/");
    let (shared, sessions, setup) = open_sessions(&url, isolation, workers).await?;

    let cpu_before = tree_cpu_seconds();
    let own_before = own_cpu_seconds();
    let start = Instant::now();
    let deadline = start + duration;
    let mut handles = Vec::new();
    for (worker, (browser, context, page)) in sessions.into_iter().enumerate() {
        let url = url.clone();
        handles.push(tokio::spawn(async move {
            let mut latencies = Vec::new();
            let mut errors = 0usize;
            let mut iteration = 0;
            while Instant::now() < deadline {
                let started = Instant::now();
                match task(&page, &url, worker, iteration).await {
                    Ok(()) => latencies.push(ms(started.elapsed())),
                    Err(error) => {
                        errors += 1;
                        if errors <= 3 {
                            eprintln!("    worker {worker}: {error}");
                        }
                    }
                }
                iteration += 1;
            }
            (latencies, errors, browser, context)
        }));
    }
    let mut latencies = Vec::new();
    let mut errors = 0;
    let mut owned = Vec::new();
    for handle in handles {
        let (worker_latencies, worker_errors, browser, context) = handle.await?;
        latencies.extend(worker_latencies);
        errors += worker_errors;
        owned.push((browser, context));
    }
    let elapsed = start.elapsed();
    let cpu = match (cpu_before, tree_cpu_seconds()) {
        (Some(before), Some(after)) => Some(round(after - before)),
        _ => None,
    };
    let own_cpu = match (own_before, own_cpu_seconds()) {
        (Some(before), Some(after)) => Some(round(after - before)),
        _ => None,
    };
    let pss = tree_pss_mib();
    for (browser, context) in owned {
        if let Some(context) = context {
            context.close().await?;
        }
        if let Some(browser) = browser {
            browser.close().await?;
        }
    }
    if let Some(browser) = shared.and_then(|browser| Arc::try_unwrap(browser).ok()) {
        browser.close().await?;
    }

    #[expect(clippy::cast_precision_loss, reason = "task counts are small")]
    let throughput = latencies.len() as f64 / elapsed.as_secs_f64();
    let tasks = latencies.len();
    #[expect(clippy::cast_precision_loss, reason = "task counts are small")]
    let cpu_per_task = cpu
        .filter(|_| tasks > 0)
        .map(|seconds| round(seconds * 1000.0 / tasks as f64));
    let stats = summarize(latencies);
    println!(
        "  {:<9} x{workers:<3} {:>7.1} tasks/s   p50 {:>7.1} ms   p95 {:>7.1} ms   errors {errors}   setup {:>7.1} ms   cpu chrome {:>5.1}s ({:>5.1} ms/task) eoka {:>4.1}s   pss {:>7.1} MiB",
        format!("{isolation:?}"),
        throughput,
        stats["p50"].as_f64().unwrap_or_default(),
        stats["p95"].as_f64().unwrap_or_default(),
        ms(setup),
        cpu.unwrap_or_default(),
        cpu_per_task.unwrap_or_default(),
        own_cpu.unwrap_or_default(),
        pss.unwrap_or_default(),
    );
    Ok(json!({
        "isolation": format!("{isolation:?}").to_lowercase(),
        "workers": workers,
        "tasks": tasks,
        "errors": errors,
        "tasks_per_second": round(throughput),
        "task_ms": stats,
        "setup_ms": round(ms(setup)),
        "chrome_cpu_seconds": cpu,
        "chrome_cpu_ms_per_task": cpu_per_task,
        "eoka_cpu_seconds": own_cpu,
        "pss_mib": pss,
    }))
}

async fn bench_throughput(base: &str, quick: bool) -> BenchResult<Value> {
    println!("throughput (goto + fill + verified click per task)");
    let duration = Duration::from_secs(if quick { 4 } else { 10 });
    let counts: &[usize] = if quick { &[1, 4, 8] } else { &[1, 4, 8, 16] };
    let mut runs = Vec::new();
    for isolation in [Isolation::Tabs, Isolation::Contexts, Isolation::Browsers] {
        for &workers in counts {
            runs.push(run_workers(base, isolation, workers, duration).await?);
        }
    }
    Ok(json!({ "duration_s": duration.as_secs(), "runs": runs }))
}

#[tokio::main]
async fn main() -> BenchResult<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let quick = args.iter().any(|arg| arg == "--quick");
    let value_of = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|index| args.get(index + 1))
            .cloned()
    };
    let only: Option<Vec<String>> =
        value_of("--only").map(|list| list.split(',').map(str::to_owned).collect());
    let wants = |section: &str| {
        only.as_ref()
            .is_none_or(|list| list.iter().any(|s| s == section))
    };

    let base = serve_fixture("127.0.0.1").await?;
    let probe = Browser::launch_with(configure).await?;
    let chrome = probe.version().await?;
    probe.close().await?;
    println!("eoka {} on {chrome}\n", env!("CARGO_PKG_VERSION"));

    let mut report = BTreeMap::new();
    report.insert("eoka", json!(env!("CARGO_PKG_VERSION")));
    report.insert("chrome", json!(chrome));
    report.insert("quick", json!(quick));
    report.insert(
        "cpus",
        json!(std::thread::available_parallelism().map_or(0, std::num::NonZero::get)),
    );
    if wants("startup") {
        report.insert("startup", bench_startup(quick).await?);
    }
    if wants("pages") {
        report.insert("pages", bench_pages(&base, quick).await?);
    }
    if wants("fetch") {
        report.insert("fetch", bench_fetch(&base, quick).await?);
    }
    if wants("actions") {
        report.insert("actions", bench_actions(&base, quick).await?);
    }
    if wants("memory") {
        report.insert("memory", bench_memory(&base, quick).await?);
    }
    if wants("throughput") {
        report.insert("throughput", bench_throughput(&base, quick).await?);
    }

    if let Some(path) = value_of("--json") {
        std::fs::write(&path, serde_json::to_string_pretty(&report)?)?;
        println!("\nwrote {path}");
    }
    Ok(())
}
