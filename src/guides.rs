//! The `docs/` guides' Rust snippets, compiled as doctests.
//!
//! The guides show fragments (`page.click("#go").await?;`) so they read as
//! recipes. `tests/guide_snippets.md` wraps each one in an async function whose
//! parameters supply the names fragments use without defining (`page`,
//! `browser`, `frame_id`, ...; a `let` in the fragment shadows them), and `lib.rs` includes that file as doctests,
//! so `cargo test --doc` compiles every snippet. This test keeps the file in
//! step with the guides: after editing a guide, run
//! `EOKA_UPDATE_GUIDES=1 cargo test --lib guides` and commit the result.

const GUIDES: [(&str, &str); 5] = [
    ("docs/actions.md", include_str!("../docs/actions.md")),
    ("docs/browser.md", include_str!("../docs/browser.md")),
    (
        "docs/configuration.md",
        include_str!("../docs/configuration.md"),
    ),
    ("docs/network.md", include_str!("../docs/network.md")),
    ("docs/pages.md", include_str!("../docs/pages.md")),
];

const SNIPPETS_PATH: &str = "tests/guide_snippets.md";
const SNIPPETS: &str = include_str!("../tests/guide_snippets.md");

/// Names a fragment may use without defining, and their types.
const BINDINGS: [(&str, &str); 8] = [
    ("browser", "eoka::Browser"),
    ("config", "eoka::BrowserConfig"),
    ("page", "eoka::Page"),
    ("frame_id", "String"),
    ("target_id", "String"),
    ("headers", "std::collections::HashMap<String, String>"),
    ("saved_cookies", "Vec<eoka::SessionCookie>"),
    ("options", "eoka::ScreenshotOptions"),
];

fn uses_word(code: &str, word: &str) -> bool {
    code.match_indices(word).any(|(at, _)| {
        let before = code.get(..at).and_then(|s| s.chars().next_back());
        let after = code.get(at + word.len()..).and_then(|s| s.chars().next());
        let ident = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
        !ident(before) && !ident(after) && before != Some('.')
    })
}

fn render() -> String {
    let mut out = String::from(
        "<!-- Generated from docs/*.md by src/guides.rs; do not edit. \
         Regenerate: EOKA_UPDATE_GUIDES=1 cargo test --lib guides -->\n",
    );
    for (path, text) in GUIDES {
        let mut snippet: Option<(usize, Vec<&str>)> = None;
        for (index, line) in text.lines().enumerate() {
            match (&mut snippet, line.trim_end()) {
                (None, "```rust") => snippet = Some((index + 1, Vec::new())),
                (Some((start, lines)), "```") => {
                    out.push_str(&wrap(path, *start, &lines.join("\n")));
                    snippet = None;
                }
                (Some((_, lines)), _) => lines.push(line),
                (None, _) => {}
            }
        }
    }
    out
}

fn wrap(path: &str, line: usize, code: &str) -> String {
    let params: Vec<String> = BINDINGS
        .iter()
        .filter(|(name, _)| uses_word(code, name))
        .map(|(name, ty)| format!("{name}: {ty}"))
        .collect();
    format!(
        "\n{path}:{line}\n\n```rust,no_run\n\
         #![allow(unused)]\n\
         use eoka::*;\n\
         use std::time::Duration;\n\
         async fn snippet({}) -> std::result::Result<(), Box<dyn std::error::Error>> {{\n\
         {code}\n\
         Ok(())\n\
         }}\n\
         fn main() {{}}\n\
         ```\n",
        params.join(", ")
    )
}

#[test]
fn guide_snippets_are_current() {
    let rendered = render();
    // A Windows checkout may have CRLF line endings.
    if rendered == SNIPPETS.replace("\r\n", "\n") {
        return;
    }
    if std::env::var_os("EOKA_UPDATE_GUIDES").is_some() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(SNIPPETS_PATH);
        std::fs::write(path, rendered).expect("write tests/guide_snippets.md");
        return;
    }
    panic!(
        "{SNIPPETS_PATH} is out of date with docs/: run \
         `EOKA_UPDATE_GUIDES=1 cargo test --lib guides` and commit it"
    );
}
