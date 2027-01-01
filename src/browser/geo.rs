//! Timezone, language and geolocation alignment with a browser's or
//! context's apparent public IP, or with a country's defaults.

use std::future::Future;
use std::pin::pin;
use std::time::Duration;

use futures_util::future::{select, Either};
use serde_json::Value;
use tokio::sync::OnceCell;
use tokio::time::timeout;

use super::{discard_target, open_blank_page, SessionSetup};
use crate::cdp::Connection;
use crate::error::{Error, ErrorCode, Result};
use crate::page::Page;

/// One-shot navigation targets for geo alignment. The API returns JSON with
/// `timezone.id` and `country_code`; the trace endpoint is a fallback that
/// only yields the country (`loc=`).
const GEO_API_URL: &str = "https://ipwho.is/";
const GEO_TRACE_URL: &str = "https://www.cloudflare.com/cdn-cgi/trace";

/// Geo info resolved from the browser's apparent public IP.
#[derive(Debug, Clone)]
pub(super) struct GeoInfo {
    pub(super) timezone: Option<String>,
    pub(super) country: String,
    pub(super) geolocation: Option<Geolocation>,
}

/// Coordinates reported to `navigator.geolocation` (Chrome's
/// `Emulation.setGeolocationOverride`). The page still needs the
/// geolocation permission to read them.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Geolocation {
    /// Degrees north, -90..=90.
    pub latitude: f64,
    /// Degrees east, -180..=180.
    pub longitude: f64,
    /// Accuracy radius in meters.
    pub accuracy: f64,
}

impl Geolocation {
    /// A position with the city-level accuracy IP geolocation gives (5 km).
    pub fn new(latitude: f64, longitude: f64) -> Self {
        Self {
            latitude,
            longitude,
            accuracy: 5_000.0,
        }
    }

    /// Set the accuracy radius in meters.
    #[must_use]
    pub fn with_accuracy(mut self, meters: f64) -> Self {
        self.accuracy = meters;
        self
    }

    /// Whether the coordinates and accuracy are in range.
    pub(crate) fn is_valid(self) -> bool {
        (-90.0..=90.0).contains(&self.latitude)
            && (-180.0..=180.0).contains(&self.longitude)
            && self.accuracy.is_finite()
            && self.accuracy >= 0.0
    }
}

/// A country's most populous timezone and a point in its largest city, for
/// a proxy whose country is known but whose IP was not looked up.
pub(super) fn country_defaults(country: &str) -> Option<(&'static str, Geolocation)> {
    let (timezone, latitude, longitude) = match country {
        "US" => ("America/New_York", 40.71, -74.01),
        "GB" => ("Europe/London", 51.51, -0.13),
        "AU" => ("Australia/Sydney", -33.87, 151.21),
        "NZ" => ("Pacific/Auckland", -36.85, 174.76),
        "CA" => ("America/Toronto", 43.65, -79.38),
        "IE" => ("Europe/Dublin", 53.35, -6.26),
        "IN" => ("Asia/Kolkata", 19.08, 72.88),
        "SG" => ("Asia/Singapore", 1.35, 103.82),
        "ZA" => ("Africa/Johannesburg", -26.20, 28.05),
        "DE" => ("Europe/Berlin", 52.52, 13.40),
        "AT" => ("Europe/Vienna", 48.21, 16.37),
        "CH" => ("Europe/Zurich", 47.37, 8.54),
        "FR" => ("Europe/Paris", 48.86, 2.35),
        "LU" => ("Europe/Luxembourg", 49.61, 6.13),
        "BE" => ("Europe/Brussels", 50.85, 4.35),
        "ES" => ("Europe/Madrid", 40.42, -3.70),
        "MX" => ("America/Mexico_City", 19.43, -99.13),
        "AR" => ("America/Argentina/Buenos_Aires", -34.60, -58.38),
        "CL" => ("America/Santiago", -33.45, -70.67),
        "CO" => ("America/Bogota", 4.71, -74.07),
        "BR" => ("America/Sao_Paulo", -23.55, -46.63),
        "PT" => ("Europe/Lisbon", 38.72, -9.14),
        "IT" => ("Europe/Rome", 41.90, 12.50),
        "NL" => ("Europe/Amsterdam", 52.37, 4.90),
        "SE" => ("Europe/Stockholm", 59.33, 18.07),
        "NO" => ("Europe/Oslo", 59.91, 10.75),
        "DK" => ("Europe/Copenhagen", 55.68, 12.57),
        "FI" => ("Europe/Helsinki", 60.17, 24.94),
        "PL" => ("Europe/Warsaw", 52.23, 21.01),
        "CZ" => ("Europe/Prague", 50.08, 14.44),
        "SK" => ("Europe/Bratislava", 48.15, 17.11),
        "HU" => ("Europe/Budapest", 47.50, 19.04),
        "RO" => ("Europe/Bucharest", 44.43, 26.10),
        "GR" => ("Europe/Athens", 37.98, 23.73),
        "TR" => ("Europe/Istanbul", 41.01, 28.98),
        "RU" => ("Europe/Moscow", 55.76, 37.62),
        "BY" => ("Europe/Minsk", 53.90, 27.57),
        "KZ" => ("Asia/Almaty", 43.24, 76.89),
        "UA" => ("Europe/Kyiv", 50.45, 30.52),
        "JP" => ("Asia/Tokyo", 35.68, 139.69),
        "KR" => ("Asia/Seoul", 37.57, 126.98),
        "CN" => ("Asia/Shanghai", 31.23, 121.47),
        "TW" => ("Asia/Taipei", 25.03, 121.57),
        "HK" => ("Asia/Hong_Kong", 22.32, 114.17),
        "VN" => ("Asia/Ho_Chi_Minh", 10.82, 106.63),
        "TH" => ("Asia/Bangkok", 13.76, 100.50),
        "ID" => ("Asia/Jakarta", -6.21, 106.85),
        "SA" => ("Asia/Riyadh", 24.71, 46.68),
        "AE" => ("Asia/Dubai", 25.20, 55.27),
        "EG" => ("Africa/Cairo", 30.04, 31.24),
        "IL" => ("Asia/Jerusalem", 31.77, 35.21),
        _ => return None,
    };
    Some((timezone, Geolocation::new(latitude, longitude)))
}

/// Parse an ipwho.is response into [`GeoInfo`].
fn parse_geo_api(text: &str) -> Option<GeoInfo> {
    let value: Value = serde_json::from_str(text).ok()?;
    let timezone = value.pointer("/timezone/id")?.as_str()?.to_string();
    let country = country_code(value.get("country_code")?.as_str()?)?;
    if timezone.is_empty() {
        return None;
    }
    let geolocation = value
        .get("latitude")
        .and_then(Value::as_f64)
        .zip(value.get("longitude").and_then(Value::as_f64))
        .map(|(latitude, longitude)| Geolocation::new(latitude, longitude))
        .filter(|geolocation| geolocation.is_valid());
    Some(GeoInfo {
        timezone: Some(timezone),
        country,
        geolocation,
    })
}

/// Parse a Cloudflare trace response into [`GeoInfo`] (country only — the
/// trace response has no timezone field).
fn parse_geo_trace(text: &str) -> Option<GeoInfo> {
    let country = text
        .lines()
        .filter_map(|line| line.strip_prefix("loc="))
        .next_back()?;
    Some(GeoInfo {
        timezone: None,
        country: country_code(country.trim())?,
        geolocation: None,
    })
}

/// A two-letter country code, uppercased.
pub(super) fn country_code(code: &str) -> Option<String> {
    (code.len() == 2 && code.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .then(|| code.to_ascii_uppercase())
}

/// Browser `Accept-Language`-style list for an IP country code, matching how
/// Chrome orders locales for a default install in that country.
pub(super) fn languages_for_country(country: &str) -> Vec<String> {
    let languages: &[&str] = match country {
        "GB" => &["en-GB", "en"],
        "AU" | "NZ" => &["en-AU", "en"],
        "CA" => &["en-CA", "fr-CA", "en", "fr"],
        "IE" => &["en-IE", "en"],
        "IN" => &["en-IN", "hi-IN", "en", "hi"],
        "DE" | "AT" => &["de-DE", "de"],
        "CH" => &["de-CH", "fr-CH", "it-CH", "de", "fr", "it"],
        "FR" | "LU" => &["fr-FR", "fr"],
        "BE" => &["nl-BE", "fr-BE", "nl", "fr"],
        "ES" | "MX" | "AR" | "CL" | "CO" => &["es-ES", "es"],
        "BR" => &["pt-BR", "pt"],
        "PT" => &["pt-PT", "pt"],
        "IT" => &["it-IT", "it"],
        "NL" => &["nl-NL", "nl"],
        "SE" => &["sv-SE", "sv"],
        "NO" => &["nb-NO", "no"],
        "DK" => &["da-DK", "da"],
        "FI" => &["fi-FI", "fi"],
        "PL" => &["pl-PL", "pl"],
        "CZ" | "SK" => &["cs-CZ", "cs"],
        "HU" => &["hu-HU", "hu"],
        "RO" => &["ro-RO", "ro"],
        "GR" => &["el-GR", "el"],
        "TR" => &["tr-TR", "tr"],
        "RU" | "BY" | "KZ" => &["ru-RU", "ru"],
        "UA" => &["uk-UA", "ru", "uk"],
        "JP" => &["ja-JP", "ja"],
        "KR" => &["ko-KR", "ko"],
        "CN" => &["zh-CN", "zh"],
        "TW" | "HK" => &["zh-TW", "zh"],
        "VN" => &["vi-VN", "vi"],
        "TH" => &["th-TH", "th"],
        "ID" => &["id-ID", "id"],
        "SA" | "AE" | "EG" => &["ar-SA", "ar"],
        "IL" => &["he-IL", "he"],
        "SG" => &["en-SG", "en"],
        "ZA" => &["en-ZA", "en"],
        _ => &["en-US", "en"],
    };
    languages.iter().map(|s| (*s).to_string()).collect()
}

/// How long the lookup takes at most, unless commands have less time.
const LIMIT: Duration = Duration::from_secs(30);

/// Navigate `page` to `url` and parse the body text.
async fn ask(page: &Page, url: &str, parse: fn(&str) -> Option<GeoInfo>) -> Result<GeoInfo> {
    page.goto(url).await?;
    parse(&page.text().await?).ok_or_else(|| Error::decode("geo response missing the country"))
}

/// The first answer, or the last error.
async fn either(
    first: impl Future<Output = Result<GeoInfo>>,
    other: impl Future<Output = Result<GeoInfo>>,
) -> Result<GeoInfo> {
    match select(pin!(first), pin!(other)).await {
        Either::Left((Ok(geo), _)) | Either::Right((Ok(geo), _)) => Ok(geo),
        Either::Left((Err(_), other)) => other.await,
        Either::Right((Err(_), first)) => first.await,
    }
}

/// Locate the exit IP of the browser, or of `browser_context`.
///
/// The fallback is asked when the API fails, or beside it once it has taken a
/// third of the time. A proxy that takes connections and never answers then
/// fails after one time limit, not after one for each service.
pub(super) async fn lookup(
    connection: &Connection,
    setup: &SessionSetup,
    browser_context: Option<&str>,
) -> Result<GeoInfo> {
    let page = open_blank_page(connection, setup, browser_context).await?;
    let beside = OnceCell::new();
    let limit = LIMIT.min(connection.transport().command_timeout());
    let patience = limit / 3;
    let geo = {
        let mut asking = pin!(ask(&page, GEO_API_URL, parse_geo_api));
        match timeout(patience, &mut asking).await {
            Ok(Ok(geo)) => Ok(geo),
            Ok(Err(_)) => ask(&page, GEO_TRACE_URL, parse_geo_trace).await,
            Err(_) => {
                let fallback = async {
                    let open = || open_blank_page(connection, setup, browser_context);
                    let page = beside.get_or_try_init(open).await?;
                    ask(page, GEO_TRACE_URL, parse_geo_trace).await
                };
                timeout(limit.saturating_sub(patience), either(asking, fallback))
                    .await
                    .unwrap_or_else(|_| {
                        let took = format!("No geo service answered within {limit:?}");
                        Err(Error::coded(ErrorCode::Timeout, took))
                    })
            }
        }
    };
    for page in [Some(&page), beside.get()].into_iter().flatten() {
        discard_target(connection, page.target_id().as_str()).await;
    }
    geo
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_geo_api_response() {
        let body = r#"{"ip":"203.0.113.9","country_code":"DE","latitude":52.52,"longitude":13.4,"timezone":{"id":"Europe/Berlin","abbr":"CEST"}}"#;
        let geo = parse_geo_api(body).expect("valid geo api response");
        assert_eq!(geo.timezone.as_deref(), Some("Europe/Berlin"));
        assert_eq!(geo.country, "DE");
        assert_eq!(geo.geolocation, Some(Geolocation::new(52.52, 13.4)));
        let no_coordinates = r#"{"country_code":"DE","timezone":{"id":"Europe/Berlin"}}"#;
        assert_eq!(
            parse_geo_api(no_coordinates).and_then(|geo| geo.geolocation),
            None
        );
        assert!(parse_geo_api("not json").is_none());
        assert!(parse_geo_api(r#"{"success":false,"message":"rate limited"}"#).is_none());
    }

    #[test]
    fn parses_geo_trace_response() {
        let trace = "fl=123\n\nip=203.0.113.9\nloc=DE\nsnf=oia\n";
        let geo = parse_geo_trace(trace).expect("valid trace");
        assert_eq!(geo.timezone, None);
        assert_eq!(geo.country, "DE");
    }

    #[test]
    fn rejects_malformed_geo_trace() {
        assert!(parse_geo_trace("fl=1\nip=1.2.3.4\n").is_none());
        assert!(parse_geo_trace("loc=\n").is_none());
        assert!(parse_geo_trace("loc=DEU\n").is_none());
        assert!(parse_geo_trace("").is_none());
    }

    #[test]
    fn every_language_country_has_defaults() {
        for country in [
            "US", "GB", "AU", "NZ", "CA", "IE", "IN", "DE", "AT", "CH", "FR", "LU", "BE", "ES",
            "MX", "AR", "CL", "CO", "BR", "PT", "IT", "NL", "SE", "NO", "DK", "FI", "PL", "CZ",
            "SK", "HU", "RO", "GR", "TR", "RU", "BY", "KZ", "UA", "JP", "KR", "CN", "TW", "HK",
            "VN", "TH", "ID", "SA", "AE", "EG", "IL", "SG", "ZA",
        ] {
            let (timezone, geolocation) = country_defaults(country).expect(country);
            assert!(timezone.contains('/'), "{country}: {timezone}");
            assert!(geolocation.is_valid(), "{country}");
        }
        assert!(country_defaults("ZZ").is_none());
        assert!(!Geolocation::new(91.0, 0.0).is_valid());
        assert!(!Geolocation::new(0.0, 0.0)
            .with_accuracy(f64::NAN)
            .is_valid());
    }

    #[test]
    fn languages_match_ip_country() {
        assert_eq!(languages_for_country("DE"), vec!["de-DE", "de"]);
        assert_eq!(languages_for_country("JP"), vec!["ja-JP", "ja"]);
        assert_eq!(
            languages_for_country("CA"),
            vec!["en-CA", "fr-CA", "en", "fr"]
        );
        assert_eq!(languages_for_country("ZZ"), vec!["en-US", "en"]);
    }
}
