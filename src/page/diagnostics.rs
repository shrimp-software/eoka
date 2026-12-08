use super::{Page, PageState};
use crate::error::Result;

/// Encoding used for a screenshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ScreenshotFormat {
    /// Lossless PNG (the default).
    #[default]
    Png,
    /// JPEG, with optional quality from 0 through 100.
    Jpeg,
    /// WebP, with optional quality from 0 through 100.
    Webp,
}

/// A document-relative crop in CSS pixels, independent of device pixel ratio.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenshotClip {
    /// Nonnegative horizontal document position.
    pub x: f64,
    /// Nonnegative vertical document position.
    pub y: f64,
    /// Positive crop width.
    pub width: f64,
    /// Positive crop height.
    pub height: f64,
}

/// What a screenshot covers. One value, so a crop and a full-page capture
/// cannot both be asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub enum ScreenshotExtent {
    /// The visible viewport (the default).
    #[default]
    Viewport,
    /// The complete CSS document content.
    FullPage,
    /// A document-relative crop in CSS pixels.
    Clip(ScreenshotClip),
}

/// Screenshot encoding and extent, as built by [`Screenshot`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct ScreenshotOptions {
    /// Image encoding.
    pub format: ScreenshotFormat,
    /// JPEG/WebP quality from 0 through 100; invalid for PNG.
    pub quality: Option<u8>,
    /// What the image covers.
    pub extent: ScreenshotExtent,
}

/// A screenshot, captured when awaited: what [`Page::screenshot`] returns.
/// The default is the visible viewport as PNG, at the viewport's device pixel
/// ratio; no second render scale is applied.
///
/// Capture shares the tab's viewport coordinator and preserves emulated
/// metrics and scrolling. Invalid settings (a quality above 100, quality for
/// PNG, a crop that is not finite, negative or empty) fail before any CDP
/// command.
///
/// ```no_run
/// use eoka::{ScreenshotClip, ScreenshotExtent, ScreenshotFormat};
/// # async fn example(page: eoka::Page) -> eoka::Result<()> {
/// let png = page.screenshot().await?;
/// let jpeg = page.screenshot().jpeg(80).full_page().await?;
/// let crop = page
///     .screenshot()
///     .format(ScreenshotFormat::Webp)
///     .extent(ScreenshotExtent::Clip(ScreenshotClip { x: 0.0, y: 0.0, width: 320.0, height: 200.0 }))
///     .await?;
/// # Ok(()) }
/// ```
#[must_use = "a screenshot is taken only when awaited"]
pub struct Screenshot<'a> {
    page: &'a Page,
    options: ScreenshotOptions,
}

impl Screenshot<'_> {
    /// Encode as `format` (PNG by default).
    pub fn format(mut self, format: ScreenshotFormat) -> Self {
        self.options.format = format;
        self
    }

    /// JPEG or WebP quality, from 0 through 100.
    pub fn quality(mut self, quality: u8) -> Self {
        self.options.quality = Some(quality);
        self
    }

    /// Encode as JPEG with `quality` from 0 through 100.
    pub fn jpeg(self, quality: u8) -> Self {
        self.format(ScreenshotFormat::Jpeg).quality(quality)
    }

    /// Capture `extent`: the viewport, the full page or a crop.
    pub fn extent(mut self, extent: ScreenshotExtent) -> Self {
        self.options.extent = extent;
        self
    }

    /// Capture the complete CSS document content; the same as
    /// `.extent(ScreenshotExtent::FullPage)`.
    pub fn full_page(self) -> Self {
        self.extent(ScreenshotExtent::FullPage)
    }
}

impl<'a> std::future::IntoFuture for Screenshot<'a> {
    type Output = Result<Vec<u8>>;
    type IntoFuture =
        std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>>> + Send + 'a>>;

    fn into_future(self) -> Self::IntoFuture {
        Box::pin(async move { self.page.session.capture_screenshot(&self.options).await })
    }
}

impl ScreenshotOptions {
    pub(crate) fn validate(&self) -> Result<()> {
        let invalid = |message: &str| crate::Error::invalid_argument(message);
        if let Some(quality) = self.quality {
            if quality > 100 {
                return Err(invalid("quality must be between 0 and 100"));
            }
            if self.format == ScreenshotFormat::Png {
                return Err(invalid("PNG does not accept quality"));
            }
        }
        if let ScreenshotExtent::Clip(clip) = self.extent {
            if !clip.x.is_finite() || !clip.y.is_finite() || clip.x < 0.0 || clip.y < 0.0 {
                return Err(invalid("clip positions must be finite and nonnegative"));
            }
            if !clip.width.is_finite()
                || !clip.height.is_finite()
                || clip.width <= 0.0
                || clip.height <= 0.0
            {
                return Err(invalid("clip dimensions must be finite and positive"));
            }
        }
        Ok(())
    }
}

impl Page {
    /// Get page title
    pub async fn title(&self) -> Result<String> {
        // Don't await promises (awaitPromise=false) so heavy SPAs don't block
        self.eval("document.title || ''").no_await().await
    }

    /// Get page HTML content
    pub async fn content(&self) -> Result<String> {
        self.eval("document.documentElement.outerHTML")
            .no_await()
            .await
    }

    /// Get page text content (body innerText)
    pub async fn text(&self) -> Result<String> {
        self.eval("document.body?.innerText || ''").no_await().await
    }

    /// Take a screenshot: PNG of the visible viewport unless the returned
    /// [`Screenshot`] builder says otherwise.
    pub fn screenshot(&self) -> Screenshot<'_> {
        Screenshot {
            page: self,
            options: ScreenshotOptions::default(),
        }
    }

    /// Read the page's URL, title and control counts, and save a PNG of the
    /// viewport named `{prefix}_{unix ms}.png` in
    /// [`BrowserConfig::debug_dir`](crate::BrowserConfig) (else the current
    /// directory). Any failure is returned; nothing is filled in.
    pub async fn debug_snapshot(&self, prefix: &str) -> Result<PageState> {
        let mut state: PageState = self
            .eval(
                r"({
                url: location.href,
                title: document.title,
                input_count: document.querySelectorAll('input').length,
                button_count: document.querySelectorAll('button').length,
                link_count: document.querySelectorAll('a').length,
                form_count: document.querySelectorAll('form').length
            })",
            )
            .await?;
        let timestamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let name = format!("{prefix}_{timestamp}.png");
        let path = match &self.config.debug_dir {
            Some(dir) => {
                std::fs::create_dir_all(dir)?;
                dir.join(name)
            }
            None => std::path::PathBuf::from(name),
        };
        std::fs::write(&path, self.screenshot().await?)?;
        state.screenshot = path;
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::{ScreenshotClip, ScreenshotExtent, ScreenshotFormat, ScreenshotOptions};

    #[test]
    fn screenshot_quality_boundaries_and_encoding_combinations() {
        for format in [ScreenshotFormat::Jpeg, ScreenshotFormat::Webp] {
            for quality in [None, Some(0), Some(100)] {
                assert!(ScreenshotOptions {
                    format,
                    quality,
                    ..Default::default()
                }
                .validate()
                .is_ok());
            }
            for quality in [101, u8::MAX] {
                let error = ScreenshotOptions {
                    format,
                    quality: Some(quality),
                    ..Default::default()
                }
                .validate()
                .unwrap_err();
                assert_eq!(error.code(), crate::ErrorCode::InvalidArgument);
            }
        }
        for quality in [0, 80, 100] {
            assert!(ScreenshotOptions {
                quality: Some(quality),
                ..Default::default()
            }
            .validate()
            .is_err());
        }
    }

    #[test]
    fn screenshot_clip_rejects_invalid_geometry() {
        let valid = ScreenshotClip {
            x: 0.0,
            y: 0.5,
            width: 0.5,
            height: 1.0,
        };
        assert!(ScreenshotOptions {
            extent: ScreenshotExtent::Clip(valid),
            ..Default::default()
        }
        .validate()
        .is_ok());
        assert!(ScreenshotOptions {
            extent: ScreenshotExtent::FullPage,
            ..Default::default()
        }
        .validate()
        .is_ok());
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.5] {
            for clip in [
                ScreenshotClip { x: value, ..valid },
                ScreenshotClip { y: value, ..valid },
                ScreenshotClip {
                    width: value,
                    ..valid
                },
                ScreenshotClip {
                    height: value,
                    ..valid
                },
            ] {
                assert!(
                    ScreenshotOptions {
                        extent: ScreenshotExtent::Clip(clip),
                        ..Default::default()
                    }
                    .validate()
                    .is_err(),
                    "accepted {clip:?}"
                );
            }
        }
        for clip in [
            ScreenshotClip {
                width: 0.0,
                ..valid
            },
            ScreenshotClip {
                height: 0.0,
                ..valid
            },
        ] {
            assert!(ScreenshotOptions {
                extent: ScreenshotExtent::Clip(clip),
                ..Default::default()
            }
            .validate()
            .is_err());
        }
    }
}
