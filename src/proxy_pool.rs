//! [`ProxyPool`]: bring-your-own proxies handed out in rotation, sticky per
//! session, with blocked proxies cooled down.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::error::{Error, ErrorCode, Result};
use crate::util::LockExt;
use crate::Proxy;

/// How [`ProxyPool::pick`] chooses among the proxies not cooling down.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Rotation {
    /// Each in turn, in list order.
    #[default]
    RoundRobin,
    /// Uniformly at random.
    Random,
}

/// A set of proxies handed out in rotation.
///
/// [`pick`](Self::pick) gives the next proxy, [`sticky`](Self::sticky) the
/// same one for a session key (an account, a task) until it is reported
/// blocked, and [`rotate`](Self::rotate) is the rotate-on-block hook: it
/// cools the key's proxy down and moves the key to another. A blocked proxy
/// is skipped for the cooldown (10 minutes by default). The pool hands out
/// proxies; give each to a [`BrowserContext`](crate::BrowserContext) with
/// [`NewContext::proxy`](crate::NewContext::proxy), whose timezone and
/// languages then follow it. Chrome fixes a context's proxy when the context
/// is created, so rotating means a new context.
///
/// Thread-safe: share it in an `Arc` between tasks.
///
/// # Examples
///
/// ```no_run
/// # #[tokio::main] async fn main() -> eoka::Result<()> {
/// let pool = eoka::ProxyPool::parse(
///     "# one per line, optional country after a space
///      http://user:pass@203.0.113.7:8080 DE
///      203.0.113.8:8080:user:pass US",
/// )?;
/// // WebRTC stays behind proxies browser-wide, as context proxies need.
/// let browser = eoka::Browser::launch_with(|config| {
///     config.launch.extra_args.push("--webrtc-ip-handling-policy=disable_non_proxied_udp".into());
/// })
/// .await?;
/// let mut context = browser.new_context().proxy(pool.sticky("alice")?).await?;
/// let page = context.new_page("https://example.com").await?;
/// if page.text().await?.contains("Access denied") {
///     drop(page);
///     context.close().await?;
///     context = browser.new_context().proxy(pool.rotate("alice")?).await?;
/// }
/// # drop(context);
/// # Ok(()) }
/// ```
#[derive(Debug)]
pub struct ProxyPool {
    rotation: Rotation,
    cooldown: Duration,
    state: Mutex<PoolState>,
}

#[derive(Debug, Default)]
struct PoolState {
    proxies: Vec<Entry>,
    /// Round-robin position: the index tried first by the next pick.
    cursor: usize,
    /// Session key to proxy index.
    sticky: HashMap<String, usize>,
}

#[derive(Debug)]
struct Entry {
    proxy: Proxy,
    cooling_until: Option<Instant>,
}

impl Entry {
    fn is_ready(&self, now: Instant) -> bool {
        self.cooling_until.is_none_or(|until| until <= now)
    }
}

impl ProxyPool {
    /// A round-robin pool of `proxies` with a 10-minute cooldown. Duplicate
    /// proxies (same server and username) are kept once.
    pub fn new(proxies: impl IntoIterator<Item = Proxy>) -> Self {
        let mut seen = HashSet::new();
        let mut entries: Vec<Entry> = Vec::new();
        for proxy in proxies {
            if seen.insert((proxy.server.clone(), proxy.username.clone())) {
                entries.push(Entry {
                    proxy,
                    cooling_until: None,
                });
            }
        }
        Self {
            rotation: Rotation::default(),
            cooldown: Duration::from_secs(600),
            state: Mutex::new(PoolState {
                proxies: entries,
                ..PoolState::default()
            }),
        }
    }

    /// Parse a proxy list: one proxy per line in any form [`Proxy::parse`]
    /// takes, optionally followed by whitespace and the two-letter country it
    /// exits in. Blank lines and lines starting with `#` are skipped.
    ///
    /// Fails with `invalid_argument` naming the first bad line (without its
    /// credentials).
    pub fn parse(list: &str) -> Result<Self> {
        let mut proxies = Vec::new();
        for (number, line) in list.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut fields = line.split_whitespace();
            let address = fields.next().unwrap_or_default();
            let country = fields.next();
            let bad_line = |why: String| {
                Error::coded(
                    ErrorCode::InvalidArgument,
                    format!("Proxy list line {}: {why}", number + 1),
                )
            };
            if fields.next().is_some() {
                return Err(bad_line("expected `proxy [COUNTRY]`".into()));
            }
            let mut proxy =
                Proxy::parse(address).map_err(|error| bad_line(error.message().to_owned()))?;
            if let Some(country) = country {
                if country.len() != 2 || !country.bytes().all(|byte| byte.is_ascii_alphabetic()) {
                    return Err(bad_line(format!(
                        "{country:?} is not a two-letter country code"
                    )));
                }
                proxy = proxy.with_country(country);
            }
            proxies.push(proxy);
        }
        Ok(Self::new(proxies))
    }

    /// Choose proxies this way (default [`Rotation::RoundRobin`]).
    #[must_use]
    pub fn with_rotation(mut self, rotation: Rotation) -> Self {
        self.rotation = rotation;
        self
    }

    /// How long a proxy reported blocked is skipped (default 10 minutes).
    #[must_use]
    pub fn with_cooldown(mut self, cooldown: Duration) -> Self {
        self.cooldown = cooldown;
        self
    }

    /// How many proxies the pool holds.
    pub fn len(&self) -> usize {
        self.state.lock_unpoisoned().proxies.len()
    }

    /// Whether the pool holds no proxy.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// How many proxies are not cooling down.
    pub fn available(&self) -> usize {
        let now = Instant::now();
        let state = self.state.lock_unpoisoned();
        state
            .proxies
            .iter()
            .filter(|entry| entry.is_ready(now))
            .count()
    }

    /// The next proxy that is not cooling down.
    ///
    /// Fails with `proxy_unavailable` when the pool is empty or every proxy
    /// is cooling down.
    pub fn pick(&self) -> Result<Proxy> {
        let mut state = self.state.lock_unpoisoned();
        let index = self.choose(&mut state, None)?;
        Ok(state.proxies[index].proxy.clone())
    }

    /// The proxy assigned to `key`, assigning the next one on first use or
    /// when the assigned one is cooling down. Use one key per logged-in
    /// account or task so its IP stays put across contexts.
    ///
    /// Fails with `proxy_unavailable` as [`pick`](Self::pick) does.
    pub fn sticky(&self, key: &str) -> Result<Proxy> {
        let mut state = self.state.lock_unpoisoned();
        // A cooldown drops the key, so an assigned proxy is always ready.
        if let Some(&index) = state.sticky.get(key) {
            return Ok(state.proxies[index].proxy.clone());
        }
        let index = self.choose(&mut state, None)?;
        state.sticky.insert(key.to_owned(), index);
        Ok(state.proxies[index].proxy.clone())
    }

    /// The rotate-on-block hook: report `key`'s proxy blocked and assign
    /// `key` another. Without an assignment yet it acts as
    /// [`sticky`](Self::sticky).
    ///
    /// Fails with `proxy_unavailable` when no other proxy is ready.
    pub fn rotate(&self, key: &str) -> Result<Proxy> {
        let mut state = self.state.lock_unpoisoned();
        let blocked = state.sticky.remove(key);
        if let Some(index) = blocked {
            self.cool_down(&mut state, index);
        }
        let index = self.choose(&mut state, blocked)?;
        state.sticky.insert(key.to_owned(), index);
        Ok(state.proxies[index].proxy.clone())
    }

    /// Report `proxy` blocked (a 403, a CAPTCHA wall, a ban page): it is
    /// skipped for the cooldown, and keys stuck to it move on at their next
    /// [`sticky`](Self::sticky). A proxy not in the pool is ignored.
    pub fn report_blocked(&self, proxy: &Proxy) {
        let mut state = self.state.lock_unpoisoned();
        if let Some(index) = state
            .proxies
            .iter()
            .position(|entry| same_proxy(&entry.proxy, proxy))
        {
            self.cool_down(&mut state, index);
        }
    }

    fn cool_down(&self, state: &mut PoolState, index: usize) {
        if let Some(entry) = state.proxies.get_mut(index) {
            let now = Instant::now();
            // A cooldown past what `Instant` can hold benches the proxy for
            // good; thirty years stands in for that.
            let forever = Duration::from_secs(86_400 * 365 * 30);
            entry.cooling_until = Some(
                now.checked_add(self.cooldown)
                    .unwrap_or_else(|| now + forever),
            );
        }
        state.sticky.retain(|_, assigned| *assigned != index);
    }

    /// Index of a ready proxy other than `avoid`, advancing the cursor.
    fn choose(&self, state: &mut PoolState, avoid: Option<usize>) -> Result<usize> {
        let now = Instant::now();
        let ready: Vec<usize> = (0..state.proxies.len())
            .map(|offset| (state.cursor + offset) % state.proxies.len())
            .filter(|&index| Some(index) != avoid && state.proxies[index].is_ready(now))
            .collect();
        let chosen = match self.rotation {
            Rotation::RoundRobin => ready.first().copied(),
            Rotation::Random => (!ready.is_empty()).then(|| ready[fastrand::usize(..ready.len())]),
        };
        let Some(index) = chosen else {
            return Err(Self::exhausted(state, now));
        };
        state.cursor = (index + 1) % state.proxies.len();
        Ok(index)
    }

    fn exhausted(state: &PoolState, now: Instant) -> Error {
        let message = match state
            .proxies
            .iter()
            .filter_map(|entry| entry.cooling_until)
            .min()
        {
            _ if state.proxies.is_empty() => "The proxy pool is empty".to_owned(),
            Some(until) => format!(
                "All {} proxies are cooling down; the first is ready in {}s",
                state.proxies.len(),
                until
                    .saturating_duration_since(now)
                    .as_millis()
                    .div_ceil(1000)
                    .max(1)
            ),
            None => "No other proxy in the pool".to_owned(),
        };
        Error::coded(ErrorCode::ProxyUnavailable, message)
    }
}

/// Proxies are the same when they reach the same server as the same user.
fn same_proxy(left: &Proxy, right: &Proxy) -> bool {
    left.server == right.server && left.username == right.username
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(servers: &[&str]) -> ProxyPool {
        ProxyPool::new(servers.iter().map(|server| Proxy::new(*server)))
    }

    #[test]
    fn round_robin_visits_each_proxy_in_turn() {
        let pool = pool(&["http://a:1", "http://b:1", "http://c:1", "http://a:1"]);
        assert_eq!(pool.len(), 3);
        let picked: Vec<String> = (0..4).map(|_| pool.pick().unwrap().server).collect();
        assert_eq!(
            picked,
            ["http://a:1", "http://b:1", "http://c:1", "http://a:1"]
        );
    }

    #[test]
    fn a_duplicate_is_the_same_server_and_user_and_the_first_is_kept() {
        let pool = ProxyPool::parse(
            "http://a:p1@h:1 DE\nhttp://b:p1@h:1\nhttp://h:1\nhttp://a:p2@h:1 US\nhttp://h:1\nhttp://a:p1@h:2",
        )
        .unwrap();
        assert_eq!(pool.len(), 4);
        let picked: Vec<Proxy> = (0..4).map(|_| pool.pick().unwrap()).collect();
        let users: Vec<_> = picked
            .iter()
            .map(|proxy| proxy.username.as_deref())
            .collect();
        assert_eq!(users, [Some("a"), Some("b"), None, Some("a")]);
        assert_eq!(picked[0].password.as_deref(), Some("p1"));
        assert_eq!(picked[0].country.as_deref(), Some("DE"));
        assert_eq!(picked[3].server, "http://h:2");
    }

    #[test]
    fn an_unbounded_cooldown_does_not_overflow() {
        let pool = pool(&["http://a:1", "http://b:1"]).with_cooldown(Duration::MAX);
        let first = pool.pick().unwrap();
        pool.report_blocked(&first);
        assert_eq!(pool.available(), 1);
        assert_ne!(pool.pick().unwrap(), first);
    }

    #[test]
    fn sticky_keeps_a_key_on_its_proxy_until_rotated() {
        let pool = pool(&["http://a:1", "http://b:1"]);
        let alice = pool.sticky("alice").unwrap();
        let bob = pool.sticky("bob").unwrap();
        assert_ne!(alice, bob);
        assert_eq!(pool.sticky("alice").unwrap(), alice);
        let rotated = pool.rotate("alice").unwrap();
        assert_ne!(rotated, alice);
        assert_eq!(pool.sticky("alice").unwrap(), rotated);
        assert_eq!(pool.available(), 1);
        assert_eq!(pool.sticky("bob").unwrap(), rotated);
    }

    #[test]
    fn blocked_proxies_are_skipped_until_the_cooldown_ends() {
        let pool = pool(&["http://a:1", "http://b:1"]).with_cooldown(Duration::from_secs(60));
        pool.report_blocked(&Proxy::new("http://a:1"));
        for _ in 0..3 {
            assert_eq!(pool.pick().unwrap().server, "http://b:1");
        }
        pool.report_blocked(&Proxy::new("http://b:1"));
        let error = pool.pick().unwrap_err();
        assert_eq!(error.code(), ErrorCode::ProxyUnavailable);
        assert!(error.is_retryable());
        assert!(
            error.message().contains("ready in 60s"),
            "{}",
            error.message()
        );

        let instant = ProxyPool::new([Proxy::new("http://a:1")]).with_cooldown(Duration::ZERO);
        instant.report_blocked(&Proxy::new("http://a:1"));
        assert_eq!(instant.pick().unwrap().server, "http://a:1");
    }

    #[test]
    fn rotate_never_returns_the_blocked_proxy() {
        let single = pool(&["http://a:1"]);
        single.sticky("k").unwrap();
        assert_eq!(
            single.rotate("k").unwrap_err().code(),
            ErrorCode::ProxyUnavailable
        );
        let empty = pool(&[]);
        assert!(empty.is_empty());
        assert!(empty.pick().unwrap_err().message().contains("empty"));
    }

    #[test]
    fn random_rotation_only_returns_ready_proxies() {
        let pool =
            pool(&["http://a:1", "http://b:1", "http://c:1"]).with_rotation(Rotation::Random);
        pool.report_blocked(&Proxy::new("http://b:1"));
        for _ in 0..50 {
            assert_ne!(pool.pick().unwrap().server, "http://b:1");
        }
    }

    #[test]
    fn parses_lists_with_countries_and_comments() {
        let pool = ProxyPool::parse(
            "# list\n\nhttp://u:p@203.0.113.7:8080 de\n  203.0.113.8:8080:u2:p2\nsocks5://203.0.113.9:1080 JP\n",
        )
        .unwrap();
        let proxies: Vec<Proxy> = (0..3).map(|_| pool.pick().unwrap()).collect();
        assert_eq!(proxies[0].server, "http://203.0.113.7:8080");
        assert_eq!(proxies[0].country.as_deref(), Some("DE"));
        assert_eq!(proxies[0].password.as_deref(), Some("p"));
        assert_eq!(proxies[1].username.as_deref(), Some("u2"));
        assert_eq!(proxies[1].country, None);
        assert_eq!(proxies[2].server, "socks5://203.0.113.9:1080");

        let error = ProxyPool::parse("http://a:1\nhttp://u:secret@b:1 Germany").unwrap_err();
        assert_eq!(error.code(), ErrorCode::InvalidArgument);
        assert!(
            error.message().starts_with("Proxy list line 2"),
            "{}",
            error.message()
        );
        assert!(!error.message().contains("secret"), "{}", error.message());
        assert!(ProxyPool::parse("socks5://u:p@h:1").is_err());
    }
}
