//! Compares the page's URL with the one an expectation names. Chrome reports
//! `/日本` as `/%E6%97%A5%E6%9C%AC` and `münchen.de` as `xn--mnchen-3ya.de`; a
//! caller may write either.

use super::TextMatch;
use std::fmt::Write as _;

/// Whether `url` is `wanted`, or contains it, in the spelling of either.
pub(super) fn url_matches(url: &str, wanted: &str, matching: TextMatch) -> bool {
    let same = |url: &str, wanted: &str| match matching {
        TextMatch::Contains => url.contains(wanted),
        TextMatch::Exact => url_is(url, wanted),
    };
    if same(url, wanted) {
        return true;
    }
    let wanted = escaped(wanted);
    same(&escaped(url), &wanted)
        || unicode_host(url).is_some_and(|url| same(&escaped(&url), &wanted))
}

/// Whether the page's URL is `wanted`: a full URL, or a path such as
/// `/home?tab=1` on any host. A path without a fragment matches whatever
/// fragment the page has.
fn url_is(url: &str, wanted: &str) -> bool {
    if !wanted.starts_with('/') || wanted.starts_with("//") {
        return url == wanted;
    }
    let Some((scheme, rest)) = url.split_once("://") else {
        return false;
    };
    // The "://" of a data: or blob: URL belongs to its content.
    if scheme.contains(|c: char| !c.is_ascii_alphanumeric() && !"+-.".contains(c)) {
        return false;
    }
    let path = rest.trim_start_matches(|c| c != '/');
    let path = if wanted.contains('#') {
        path
    } else {
        path.split('#').next().unwrap_or(path)
    };
    path == wanted
}

/// `text` with every character that no URL holds as it is (beyond ASCII, a
/// space, `"`, `<`, `>`) as `%XX`, and the escapes it has in upper case. A `%`
/// that starts no escape stays, as Chrome leaves it.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    // Hex digits of an escape still to come.
    let mut hex = 0;
    for (at, byte) in text.bytes().enumerate() {
        let escape = text.as_bytes().get(at + 1..at + 3);
        if hex > 0 {
            hex -= 1;
            out.push(char::from(byte.to_ascii_uppercase()));
        } else if byte == b'%' && escape.is_some_and(|two| two.iter().all(u8::is_ascii_hexdigit)) {
            hex = 2;
            out.push('%');
        } else if !byte.is_ascii() || matches!(byte, b' ' | b'"' | b'<' | b'>') {
            // Writing to a `String` cannot fail.
            let _ = write!(out, "%{byte:02X}");
        } else {
            out.push(char::from(byte));
        }
    }
    out
}

/// `url` with the `xn--` labels of its host decoded, or `None` if it has none.
fn unicode_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let host = rest.split(['/', '?', '#']).next()?;
    let after = rest.strip_prefix(host)?;
    if !host.contains("xn--") {
        return None;
    }
    let mut out = format!("{scheme}://");
    for part in host.split_inclusive(['.', ':', '@']) {
        let label = part.trim_end_matches(['.', ':', '@']);
        match label.strip_prefix("xn--").and_then(decode_punycode) {
            Some(decoded) => {
                out.push_str(&decoded);
                out.push_str(part.strip_prefix(label)?);
            }
            None => out.push_str(part),
        }
    }
    out.push_str(after);
    Some(out)
}

/// Decodes a host label without its `xn--` (RFC 3492, section 6.2).
fn decode_punycode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const MAX_THRESHOLD: u32 = 26;
    let (plain, coded) = label.rsplit_once('-').unwrap_or(("", label));
    if coded.is_empty() {
        return None;
    }
    let mut out: Vec<char> = plain.chars().collect();
    let mut digits = coded.bytes().peekable();
    let (mut code, mut at, mut bias) = (128_u32, 0_u32, 72_u32);
    while digits.peek().is_some() {
        let start = at;
        let (mut weight, mut position) = (1_u32, BASE);
        loop {
            let digit = match digits.next()? {
                letter @ b'a'..=b'z' => letter - b'a',
                number @ b'0'..=b'9' => number - b'0' + 26,
                _ => return None,
            };
            let digit = u32::from(digit);
            at = at.checked_add(digit.checked_mul(weight)?)?;
            let threshold = position.saturating_sub(bias).clamp(1, MAX_THRESHOLD);
            if digit < threshold {
                break;
            }
            weight = weight.checked_mul(BASE - threshold)?;
            position += BASE;
        }
        let length = u32::try_from(out.len()).ok()? + 1;
        let mut delta = (at - start) / if start == 0 { 700 } else { 2 };
        delta += delta / length;
        bias = 0;
        while delta > (BASE - 1) * MAX_THRESHOLD / 2 {
            delta /= BASE - 1;
            bias += BASE;
        }
        bias += BASE * delta / (delta + 38);
        code = code.checked_add(at / length)?;
        at %= length;
        out.insert(usize::try_from(at).ok()?, char::from_u32(code)?);
        at += 1;
    }
    Some(out.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_expectation_compares_path_and_query() {
        let page = "https://example.com:8443/home?tab=1#top";
        for wanted in [page, "/home?tab=1", "/home?tab=1#top"] {
            assert!(url_is(page, wanted), "{wanted}");
        }
        for wanted in [
            "https://example.com:8443/home?tab=1",
            "example.com:8443/home?tab=1#top",
            "home?tab=1",
            "/home",
            "/home/?tab=1",
            "/home?tab=1#",
            "/home?tab=1#other",
            "/Home?tab=1",
            "/",
            "",
            "//example.com:8443/home?tab=1#top",
        ] {
            assert!(!url_is(page, wanted), "{wanted}");
        }
        for (page, wanted, same) in [
            ("https://example.com/", "/", true),
            ("https://example.com/a#/b", "/a", true),
            ("https://example.com/a#/b", "/b", false),
            ("https://example.com/go?to=https://x.y/home", "/home", false),
            (
                "https://example.com/go?to=https://x.y/home",
                "/go?to=https://x.y/home",
                true,
            ),
            ("file:///tmp/a.html", "/tmp/a.html", true),
            // Two slashes name a host, even where the path has them.
            ("https://example.com//home", "//home", false),
            ("about:blank", "/home", false),
            ("data:text/html,https://x.y/home", "/home", false),
            ("blob:https://x.y/home", "/home", false),
        ] {
            assert_eq!(url_is(page, wanted), same, "{page} {wanted}");
        }
    }

    #[test]
    fn a_url_matches_in_either_spelling() {
        let city =
            "https://example.com/%E6%97%A5%E6%9C%AC/%E6%9D%B1%E4%BA%AC?q=Z%C3%BCrich&x=1#%C3%BCber";
        for wanted in [
            city,
            "https://example.com/日本/東京?q=Zürich&x=1#über",
            "https://example.com/%e6%97%a5%e6%9c%ac/%e6%9d%b1%e4%ba%ac?q=Z%c3%bcrich&x=1#%c3%bcber",
            // Partly escaped.
            "https://example.com/日本/%E6%9D%B1京?q=Zürich&x=1#über",
            "/日本/東京?q=Zürich&x=1",
            "/日本/東京?q=Zürich&x=1#über",
        ] {
            assert!(url_matches(city, wanted, TextMatch::Exact), "{wanted}");
            assert!(url_matches(city, wanted, TextMatch::Contains), "{wanted}");
        }
        for wanted in [
            "日本",
            "/東京?q=",
            "q=Zürich",
            "q=Z%c3%bcrich",
            "#über",
            "e6%97",
        ] {
            assert_eq!(
                url_matches(city, wanted, TextMatch::Contains),
                wanted != "e6%97",
                "{wanted}"
            );
            assert!(!url_matches(city, wanted, TextMatch::Exact), "{wanted}");
        }
        for wanted in [
            "/日本",
            "/日本/東京",
            "/日本/東京?q=Zurich&x=1",
            "/日本/東京?q=Zu\u{308}rich&x=1",
            "/日本/東京?q=Zürich&x=1#uber",
            "/日本/京東?q=Zürich&x=1",
        ] {
            assert!(!url_matches(city, wanted, TextMatch::Exact), "{wanted}");
        }
        // The page keeps an escape in the case it was written in.
        assert!(url_matches(
            "https://x.y/%e6%97%a5",
            "/日",
            TextMatch::Exact
        ));
    }

    #[test]
    fn a_percent_sign_and_a_space_are_compared_as_chrome_writes_them() {
        for (url, wanted, same) in [
            ("https://x.y/a%20b", "/a b", true),
            ("https://x.y/a%20b", "/a%20b", true),
            ("https://x.y/a+b", "/a b", false),
            // `href="/100% sicher"` and `href="/100%"`.
            ("https://x.y/100%%20sicher", "/100% sicher", true),
            ("https://x.y/100%", "/100%", true),
            ("https://x.y/100%25", "/100%", false),
            ("https://x.y/100%", "/100%25", false),
            ("https://x.y/100%25%20sicher", "/100%25 sicher", true),
            // An escaped "%" does not start another escape.
            ("https://x.y/%25C3%25BC", "/ü", false),
            ("https://x.y/%25c3", "/%25C3", false),
            // An escaped slash or letter is another URL.
            ("https://x.y/a%2Fb", "/a/b", false),
            ("https://x.y/%61", "/a", false),
            ("https://x.y/?q=%22a%22%3Cb%3E", "/?q=\"a\"<b>", true),
            ("https://x.y/%F", "/%F", true),
        ] {
            assert_eq!(
                url_matches(url, wanted, TextMatch::Exact),
                same,
                "{url} {wanted}"
            );
        }
    }

    #[test]
    fn a_host_name_matches_as_people_write_it() {
        for (url, wanted, same) in [
            (
                "https://xn--mnchen-3ya.de/b%C3%BCro",
                "https://münchen.de/büro",
                true,
            ),
            (
                "https://xn--mnchen-3ya.de/",
                "https://xn--mnchen-3ya.de/",
                true,
            ),
            (
                "https://xn--mnchen-3ya.de/%C3%BC",
                "https://xn--mnchen-3ya.de/ü",
                true,
            ),
            (
                "http://u:p@www.xn--r8jz45g.xn--zckzah:81/?a",
                "http://u:p@www.例え.テスト:81/?a",
                true,
            ),
            ("https://xn--e1afmkfd.xn--p1ai/", "https://пример.рф/", true),
            ("https://xn--mnchen-3ya.de/", "https://munchen.de/", false),
            // Another letter that looks the same: a Cyrillic "а".
            ("https://xn--pple-43d.com/", "https://apple.com/", false),
            (
                "https://xn--pple-43d.com/",
                "https://\u{430}pple.com/",
                true,
            ),
            // Not a host.
            ("https://x.y/xn--mnchen-3ya", "/münchen", false),
            (
                "https://x.y/?u=https://xn--mnchen-3ya.de/",
                "/?u=https://münchen.de/",
                false,
            ),
            // Not a valid label.
            ("https://xn--99999999999.de/", "https://ü.de/", false),
            ("https://xn--.de/", "https://.de/", false),
            ("https://xn--abc-.de/", "https://abc.de/", false),
        ] {
            assert_eq!(
                url_matches(url, wanted, TextMatch::Exact),
                same,
                "{url} {wanted}"
            );
        }
        assert!(url_matches(
            "https://xn--mnchen-3ya.de/a",
            "münchen.de/",
            TextMatch::Contains
        ));
    }
}
