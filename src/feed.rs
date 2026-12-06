use std::fmt::Write as _;

use jiff::civil::Date;
use jiff::fmt::rfc2822;
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use laravel::http::{Method, Request, Response, StatusCode, header};
use sha2::{Digest, Sha256};

use crate::collection::{
    ContentCollection, ContentDocument, join_url, normalize_base_path, validate_feed_url,
    validate_site_url,
};
use crate::error::ContentError;

/// Configuration for generating RSS 2.0 and Atom 1.0 XML feeds from a [`ContentCollection`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedConfig {
    /// Channel / feed title (e.g. `"Zero To Shipped Blog"`).
    pub title: String,
    /// Public site origin (e.g. `"https://zerotoshipped.com"`).
    pub site_url: String,
    /// Public path prefix for entries (e.g. `"/blog"` or `"/changelog"`).
    pub base_path: String,
    /// Canonical URL of the feed itself (e.g. `"https://zerotoshipped.com/rss.xml"`).
    pub feed_url: String,
    /// Short feed subtitle / description.
    pub description: String,
    /// BCP 47 language code for RSS `<language>` (default `"en"`).
    pub language: String,
    /// Fallback author name for Atom entries lacking an explicit author.
    pub default_author: Option<String>,
    /// Optional copyright notice for RSS `<copyright>` / Atom `<rights>`.
    pub copyright: Option<String>,
    /// Maximum number of most recent published entries to emit (`None` emits all; default `Some(50)`).
    pub max_items: Option<usize>,
    /// Include full compiled HTML (`<content:encoded>` in RSS, `<content type="html">` in Atom).
    pub include_full_html: bool,
}

impl FeedConfig {
    /// Creates a new feed configuration with sensible defaults (`language = "en"`, `max_items = 50`,
    /// `include_full_html = true`).
    #[must_use]
    pub fn new(
        title: impl Into<String>,
        site_url: impl Into<String>,
        base_path: impl Into<String>,
        feed_url: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            title: title.into(),
            site_url: site_url.into(),
            base_path: base_path.into(),
            feed_url: feed_url.into(),
            description: description.into(),
            language: "en".to_owned(),
            default_author: None,
            copyright: None,
            max_items: Some(50),
            include_full_html: true,
        }
    }

    #[must_use]
    pub fn language(mut self, language: impl Into<String>) -> Self {
        self.language = language.into();
        self
    }

    #[must_use]
    pub fn default_author(mut self, author: impl Into<String>) -> Self {
        self.default_author = Some(author.into());
        self
    }

    #[must_use]
    pub fn copyright(mut self, copyright: impl Into<String>) -> Self {
        self.copyright = Some(copyright.into());
        self
    }

    #[must_use]
    pub fn max_items(mut self, max_items: Option<usize>) -> Self {
        self.max_items = max_items;
        self
    }

    #[must_use]
    pub fn include_full_html(mut self, include: bool) -> Self {
        self.include_full_html = include;
        self
    }
}

impl ContentCollection {
    /// Generates a valid **RSS 2.0** XML feed (with `atom:link` self-reference and optional
    /// `content:encoded` HTML bodies) for published documents.
    pub fn to_rss(&self, config: &FeedConfig) -> Result<String, ContentError> {
        render_rss(&self.published(), config)
    }

    /// Generates a valid **Atom 1.0** XML feed for published documents.
    pub fn to_atom(&self, config: &FeedConfig) -> Result<String, ContentError> {
        render_atom(&self.published(), config)
    }
}

/// Renders an **RSS 2.0** XML document from `documents`.
pub fn render_rss(
    documents: &[&ContentDocument],
    config: &FeedConfig,
) -> Result<String, ContentError> {
    let site_url = validate_site_url(&config.site_url)?;
    let feed_url = validate_feed_url(&config.feed_url)?;
    let base_path = normalize_base_path(&config.base_path);
    let channel_link = if base_path.is_empty() {
        site_url.clone()
    } else {
        format!("{site_url}{base_path}")
    };

    let limit = config.max_items.unwrap_or(documents.len());
    let items: Vec<&ContentDocument> = documents.iter().copied().take(limit).collect();

    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<rss version=\"2.0\" xmlns:atom=\"http://www.w3.org/2005/Atom\" xmlns:content=\"http://purl.org/rss/1.0/modules/content/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n");
    xml.push_str("  <channel>\n");
    let _ = writeln!(xml, "    <title>{}</title>", escape_xml(&config.title));
    let _ = writeln!(xml, "    <link>{}</link>", escape_xml(&channel_link));
    let _ = writeln!(
        xml,
        "    <description>{}</description>",
        escape_xml(&config.description)
    );
    if !config.language.trim().is_empty() {
        let _ = writeln!(
            xml,
            "    <language>{}</language>",
            escape_xml(config.language.trim())
        );
    }
    let _ = writeln!(
        xml,
        "    <atom:link href=\"{}\" rel=\"self\" type=\"application/rss+xml\"/>",
        escape_xml(&feed_url)
    );
    if let Some(copyright) = config.copyright.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = writeln!(xml, "    <copyright>{}</copyright>", escape_xml(copyright));
    }
    if let Some(latest_ts) = latest_timestamp(&items) {
        let _ = writeln!(
            xml,
            "    <lastBuildDate>{}</lastBuildDate>",
            escape_xml(&format_rfc2822(latest_ts))
        );
    }

    for doc in items {
        let link = join_url(&site_url, &base_path, doc.slug());
        xml.push_str("    <item>\n");
        let _ = writeln!(
            xml,
            "      <title>{}</title>",
            escape_xml(&doc.frontmatter.title)
        );
        let _ = writeln!(xml, "      <link>{}</link>", escape_xml(&link));
        let _ = writeln!(
            xml,
            "      <guid isPermaLink=\"true\">{}</guid>",
            escape_xml(&link)
        );
        if let Some(date_str) = doc.frontmatter.date.as_deref()
            && let Some(ts) = parse_content_timestamp(date_str)
        {
            let _ = writeln!(
                xml,
                "      <pubDate>{}</pubDate>",
                escape_xml(&format_rfc2822(ts))
            );
        }
        if let Some(author) = doc
            .frontmatter
            .author
            .as_deref()
            .or(config.default_author.as_deref())
            .map(str::trim)
            .filter(|a| !a.is_empty())
        {
            if is_rss_email_author(author) {
                let _ = writeln!(xml, "      <author>{}</author>", escape_xml(author));
            } else {
                let _ = writeln!(
                    xml,
                    "      <dc:creator>{}</dc:creator>",
                    escape_xml(author)
                );
            }
        }
        if let Some(category) = doc.frontmatter.category.as_deref() {
            let _ = writeln!(xml, "      <category>{}</category>", escape_xml(category));
        }
        for tag in &doc.frontmatter.tags {
            let _ = writeln!(xml, "      <category>{}</category>", escape_xml(tag));
        }
        let _ = writeln!(
            xml,
            "      <description>{}</description>",
            escape_xml(doc.summary_text())
        );
        if config.include_full_html && !doc.html.is_empty() {
            let _ = writeln!(
                xml,
                "      <content:encoded><![CDATA[{}]]></content:encoded>",
                escape_cdata(&doc.html)
            );
        }
        xml.push_str("    </item>\n");
    }

    xml.push_str("  </channel>\n");
    xml.push_str("</rss>\n");
    Ok(xml)
}

/// Renders an **Atom 1.0** XML document from `documents`.
pub fn render_atom(
    documents: &[&ContentDocument],
    config: &FeedConfig,
) -> Result<String, ContentError> {
    let site_url = validate_site_url(&config.site_url)?;
    let feed_url = validate_feed_url(&config.feed_url)?;
    let base_path = normalize_base_path(&config.base_path);
    let channel_link = if base_path.is_empty() {
        site_url.clone()
    } else {
        format!("{site_url}{base_path}")
    };

    let limit = config.max_items.unwrap_or(documents.len());
    let items: Vec<&ContentDocument> = documents.iter().copied().take(limit).collect();

    let feed_updated = latest_timestamp(&items)
        .map(format_rfc3339)
        .unwrap_or_else(|| "1970-01-01T00:00:00Z".to_owned());

    let mut xml = String::with_capacity(4096);
    xml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    xml.push_str("<feed xmlns=\"http://www.w3.org/2005/Atom\">\n");
    let _ = writeln!(xml, "  <id>{}</id>", escape_xml(&feed_url));
    let _ = writeln!(xml, "  <title>{}</title>", escape_xml(&config.title));
    if !config.description.trim().is_empty() {
        let _ = writeln!(
            xml,
            "  <subtitle>{}</subtitle>",
            escape_xml(&config.description)
        );
    }
    let _ = writeln!(xml, "  <updated>{}</updated>", escape_xml(&feed_updated));
    let _ = writeln!(
        xml,
        "  <link href=\"{}\" rel=\"self\" type=\"application/atom+xml\"/>",
        escape_xml(&feed_url)
    );
    let _ = writeln!(
        xml,
        "  <link href=\"{}\" rel=\"alternate\" type=\"text/html\"/>",
        escape_xml(&channel_link)
    );
    let feed_author = config
        .default_author
        .as_deref()
        .map(str::trim)
        .filter(|a| !a.is_empty())
        .or_else(|| {
            let needs_feed_author = items.is_empty()
                || items.iter().any(|doc| {
                    doc.frontmatter
                        .author
                        .as_deref()
                        .is_none_or(|a| a.trim().is_empty())
                });
            if needs_feed_author {
                let fallback = config.title.trim();
                Some(if fallback.is_empty() {
                    "Unknown"
                } else {
                    fallback
                })
            } else {
                None
            }
        });
    if let Some(author) = feed_author {
        xml.push_str("  <author>\n");
        let _ = writeln!(xml, "    <name>{}</name>", escape_xml(author));
        xml.push_str("  </author>\n");
    }
    if let Some(rights) = config.copyright.as_deref().filter(|s| !s.trim().is_empty()) {
        let _ = writeln!(xml, "  <rights>{}</rights>", escape_xml(rights));
    }

    for doc in items {
        let link = join_url(&site_url, &base_path, doc.slug());
        let entry_updated = doc
            .last_modified()
            .and_then(parse_content_timestamp)
            .map(format_rfc3339)
            .unwrap_or_else(|| feed_updated.clone());

        xml.push_str("  <entry>\n");
        let _ = writeln!(xml, "    <id>{}</id>", escape_xml(&link));
        let _ = writeln!(
            xml,
            "    <title>{}</title>",
            escape_xml(&doc.frontmatter.title)
        );
        let _ = writeln!(
            xml,
            "    <link href=\"{}\" rel=\"alternate\" type=\"text/html\"/>",
            escape_xml(&link)
        );
        let _ = writeln!(xml, "    <updated>{}</updated>", escape_xml(&entry_updated));
        if let Some(published) = doc
            .frontmatter
            .date
            .as_deref()
            .and_then(parse_content_timestamp)
            .map(format_rfc3339)
        {
            let _ = writeln!(xml, "    <published>{}</published>", escape_xml(&published));
        }
        if let Some(author) = doc
            .frontmatter
            .author
            .as_deref()
            .or(config.default_author.as_deref())
            .filter(|a| !a.trim().is_empty())
        {
            xml.push_str("    <author>\n");
            let _ = writeln!(xml, "      <name>{}</name>", escape_xml(author));
            xml.push_str("    </author>\n");
        }
        if let Some(category) = doc.frontmatter.category.as_deref() {
            let _ = writeln!(xml, "    <category term=\"{}\"/>", escape_xml(category));
        }
        for tag in &doc.frontmatter.tags {
            let _ = writeln!(xml, "    <category term=\"{}\"/>", escape_xml(tag));
        }
        let _ = writeln!(
            xml,
            "    <summary>{}</summary>",
            escape_xml(doc.summary_text())
        );
        if config.include_full_html && !doc.html.is_empty() {
            let _ = writeln!(
                xml,
                "    <content type=\"html\">{}</content>",
                escape_xml(&doc.html)
            );
        }
        xml.push_str("  </entry>\n");
    }

    xml.push_str("</feed>\n");
    Ok(xml)
}

/// Computes a deterministic strong quoted SHA-256 ETag (`"<32-hex>"`).
#[must_use]
pub fn compute_etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let encoded = hex::encode(&digest[..16]);
    format!("\"{encoded}\"")
}

/// Serves an RSS 2.0 XML response with `Content-Type: application/rss+xml; charset=utf-8`,
/// strong `ETag`, `If-None-Match` (`304 Not Modified`), `Cache-Control`, and `nosniff`.
pub fn rss_response(xml: String, request: &Request, max_age_secs: u64) -> Response {
    feed_xml_response(
        xml,
        "application/rss+xml; charset=utf-8",
        request,
        max_age_secs,
    )
}

/// Serves an Atom 1.0 XML response with `Content-Type: application/atom+xml; charset=utf-8`,
/// strong `ETag`, `If-None-Match` (`304 Not Modified`), `Cache-Control`, and `nosniff`.
pub fn atom_response(xml: String, request: &Request, max_age_secs: u64) -> Response {
    feed_xml_response(
        xml,
        "application/atom+xml; charset=utf-8",
        request,
        max_age_secs,
    )
}

fn feed_xml_response(
    xml: String,
    content_type: &str,
    request: &Request,
    max_age_secs: u64,
) -> Response {
    let etag = compute_etag(xml.as_bytes());
    let cache_control = if max_age_secs == 0 {
        "public, max-age=0, must-revalidate".to_owned()
    } else {
        format!("public, max-age={max_age_secs}")
    };

    if matches!(*request.method(), Method::GET | Method::HEAD)
        && request
            .headers()
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .any(|v| etag_matches(v, &etag))
    {
        return Response::new(())
            .with_status(StatusCode::NOT_MODIFIED)
            .with_header("etag", etag)
            .with_header("cache-control", cache_control)
            .with_header("x-content-type-options", "nosniff");
    }

    Response::new(xml)
        .with_status(StatusCode::OK)
        .with_header("content-type", content_type)
        .with_header("etag", etag)
        .with_header("cache-control", cache_control)
        .with_header("x-content-type-options", "nosniff")
}

fn etag_matches(header_value: &str, target: &str) -> bool {
    let trimmed = header_value.trim();
    if trimmed == "*" {
        return true;
    }
    trimmed.split(',').any(|part| {
        let candidate = part.trim();
        let stripped = candidate.strip_prefix("W/").unwrap_or(candidate);
        stripped == target
    })
}

fn latest_timestamp(docs: &[&ContentDocument]) -> Option<Timestamp> {
    docs.iter()
        .filter_map(|doc| doc.last_modified().and_then(parse_content_timestamp))
        .max()
}

/// Parses an RFC 3339 timestamp (`2025-04-08T12:30:00Z`) or ISO date (`2025-04-08`) into UTC.
pub(crate) fn parse_content_timestamp(raw: &str) -> Option<Timestamp> {
    let trimmed = raw.trim();
    if let Ok(ts) = trimmed.parse::<Timestamp>() {
        return Some(ts);
    }
    if let Ok(zoned) = trimmed.parse::<Zoned>() {
        return Some(zoned.timestamp());
    }
    if trimmed.len() == 10
        && let Ok(date) = trimmed.parse::<Date>()
        && let Ok(zoned) = date.at(0, 0, 0, 0).to_zoned(TimeZone::UTC)
    {
        return Some(zoned.timestamp());
    }
    None
}

/// Parses a cutoff string for `published_as_of`. Date-only values (`YYYY-MM-DD`) cover the
/// entire UTC calendar day (`23:59:59.999999999Z`); full timestamps compare exact instants.
pub(crate) fn parse_cutoff_timestamp(raw: &str) -> Option<Timestamp> {
    let trimmed = raw.trim();
    if let Ok(ts) = trimmed.parse::<Timestamp>() {
        return Some(ts);
    }
    if let Ok(zoned) = trimmed.parse::<Zoned>() {
        return Some(zoned.timestamp());
    }
    if trimmed.len() == 10
        && let Ok(date) = trimmed.parse::<Date>()
        && let Ok(zoned) = date.at(23, 59, 59, 999_999_999).to_zoned(TimeZone::UTC)
    {
        return Some(zoned.timestamp());
    }
    None
}

/// Formats a frontmatter date/timestamp as a valid W3C Datetime (`YYYY-MM-DD` or RFC 3339) for
/// XML sitemaps, returning `None` if unparseable.
pub(crate) fn format_sitemap_lastmod(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.len() == 10 && trimmed.parse::<Date>().is_ok() {
        return Some(trimmed.to_owned());
    }
    parse_content_timestamp(trimmed).map(format_rfc3339)
}

fn is_rss_email_author(raw: &str) -> bool {
    let first_token = raw.split_whitespace().next().unwrap_or("");
    let Some((local, domain)) = first_token.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

fn format_rfc2822(ts: Timestamp) -> String {
    let zoned = ts.to_zoned(TimeZone::UTC);
    rfc2822::to_string(&zoned).unwrap_or_else(|_| ts.to_string())
}

fn format_rfc3339(ts: Timestamp) -> String {
    ts.to_string()
}

/// Escapes special XML characters (`&`, `<`, `>`, `"`, `'`) and strips invalid XML 1.0 control chars.
#[must_use]
pub fn escape_xml(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
    out
}

fn escape_cdata(input: &str) -> String {
    let cleaned: String = input.chars().filter(|&c| is_valid_xml_char(c)).collect();
    cleaned.replace("]]>", "]]]]><![CDATA[>")
}

fn is_valid_xml_char(c: char) -> bool {
    matches!(
        c as u32,
        0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10FFFF
    )
}
