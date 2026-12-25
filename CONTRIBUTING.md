# Contributing

Thanks for helping improve eoka.

## Development

Install a stable Rust toolchain (1.85 or newer). Unit and regression tests
need no browser:

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets -- -D warnings
cargo test --lib
```

The full set of checks CI runs:

```bash
cargo fmt --all --check
cargo clippy --all-features --all-targets --locked -- -D warnings
cargo test --all-features --locked
cargo build --examples --locked
cargo +1.85.0 check --lib --all-features --locked
cargo semver-checks check-release --all-features
xvfb-run -a cargo test --all-features --locked --no-fail-fast --tests -- --ignored --test-threads=1
```

The semver check needs `cargo install cargo-semver-checks --locked`. The last
command requires Chrome and Xvfb and runs every ignored browser test.
Set `EOKA_TEST_CHROME_PATH` to test a specific Chrome. All browser tests build
into one binary, `tests/integration/main.rs`; run one file with
`cargo test --test integration -- --ignored page_coverage::`. CI pins Chrome for
Testing (`.github/chrome-version`, currently 156.0.8078.80), runs the browser
tests with nextest in four shards and uploads a JUnit report. These local HTTP
fixtures check browser behavior; they do not establish detector bypass.

## Pull requests

Keep changes focused and include tests for behavior changes. If a change affects
the public API, document it in the matching guide under `docs/` and in `CHANGELOG.md`.
Rust snippets in `docs/` compile as doctests: after editing a guide, run
`EOKA_UPDATE_GUIDES=1 cargo test --lib guides` and commit
`tests/guide_snippets.md`.

CI runs `cargo semver-checks check-release --all-features` against the newest
release on crates.io. A breaking change to the public API needs a minor version
bump in `Cargo.toml` (eoka is 0.x, so 0.18 to 0.19) in the same pull request,
unless main already carries that unreleased minor. Changelog entries go under
`## [Unreleased]`; merging does not publish. Releases go out weekly through the
release train described in [RELEASING.md](RELEASING.md).

For stealth or CDP changes, include the detector or regression case you used to
validate the behavior.
