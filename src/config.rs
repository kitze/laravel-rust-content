use laravel::config::Section;

pub const DEFAULT_WORDS_PER_MINUTE: usize = 220;
pub const DEFAULT_EXCERPT_MAX_CHARS: usize = 180;
pub const DEFAULT_FEED_CACHE_TTL_SECS: u64 = 900;
pub const DEFAULT_POSTS_PER_PAGE: usize = 12;
pub const MAX_POSTS_PER_PAGE: usize = 100;

/// Configuration for `laravel-rust-content`, discovered automatically by
/// [`crate::ContentServiceProvider`].
#[derive(Debug, Clone, Section)]
#[non_exhaustive]
pub struct ContentConfig {
    /// Optional directory containing Markdown/MDX content files.
    #[env("CONTENT_DIR", default = "")]
    pub dir: String,

    /// Whether draft documents should be included in default queries (e.g. local previews).
    #[env("CONTENT_INCLUDE_DRAFTS", default = false)]
    pub include_drafts: bool,

    /// Average reading speed used for reading-time calculation (default `220` WPM).
    #[env("CONTENT_WORDS_PER_MINUTE", default = 220)]
    pub words_per_minute: usize,

    /// Maximum character length for auto-generated excerpts (default `180`).
    #[env("CONTENT_EXCERPT_MAX_CHARS", default = 180)]
    pub excerpt_max_chars: usize,

    /// Allow raw HTML blocks/tags inside Markdown (`false` by default for XSS safety).
    #[env("CONTENT_ALLOW_RAW_HTML", default = false)]
    pub allow_raw_html: bool,

    /// Enable typographic smart punctuation (curly quotes, em-dashes).
    #[env("CONTENT_SMART_PUNCTUATION", default = false)]
    pub smart_punctuation: bool,

    /// Public `Cache-Control` max-age in seconds for RSS/Atom feed responses (default `900`).
    #[env("CONTENT_FEED_CACHE_TTL_SECS", default = 900)]
    pub feed_cache_ttl_secs: u64,
}

impl ContentConfig {
    /// Converts this configuration into [`RenderOptions`].
    #[must_use]
    pub fn render_options(&self) -> RenderOptions {
        RenderOptions {
            allow_raw_html: self.allow_raw_html,
            smart_punctuation: self.smart_punctuation,
            words_per_minute: self.words_per_minute.max(1),
            excerpt_max_chars: self.excerpt_max_chars.max(32),
            require_frontmatter_title: true,
        }
    }

    #[must_use]
    pub fn normalized_dir(&self) -> Option<&str> {
        let trimmed = self.dir.trim();
        (!trimmed.is_empty()).then_some(trimmed)
    }
}

/// Options controlling Markdown parsing, HTML sanitization, excerpt extraction, and reading time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderOptions {
    /// Whether raw inline/block HTML in Markdown is emitted verbatim (`false` escapes it safely).
    pub allow_raw_html: bool,
    /// Whether `pulldown-cmark` smart punctuation is enabled (`false` by default).
    pub smart_punctuation: bool,
    /// Words per minute used to compute `reading_time_minutes` (default `220`).
    pub words_per_minute: usize,
    /// Maximum characters in auto-generated plain-text excerpts (default `180`).
    pub excerpt_max_chars: usize,
    /// When `true` (default), frontmatter must define a non-empty `title` unless an H1 heading
    /// exists in a frontmatter-less document.
    pub require_frontmatter_title: bool,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            allow_raw_html: false,
            smart_punctuation: false,
            words_per_minute: DEFAULT_WORDS_PER_MINUTE,
            excerpt_max_chars: DEFAULT_EXCERPT_MAX_CHARS,
            require_frontmatter_title: true,
        }
    }
}

impl RenderOptions {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn allow_raw_html(mut self, allow: bool) -> Self {
        self.allow_raw_html = allow;
        self
    }

    #[must_use]
    pub fn smart_punctuation(mut self, enabled: bool) -> Self {
        self.smart_punctuation = enabled;
        self
    }

    #[must_use]
    pub fn words_per_minute(mut self, wpm: usize) -> Self {
        self.words_per_minute = wpm.max(1);
        self
    }

    #[must_use]
    pub fn excerpt_max_chars(mut self, max_chars: usize) -> Self {
        self.excerpt_max_chars = max_chars.max(32);
        self
    }

    #[must_use]
    pub fn require_frontmatter_title(mut self, require: bool) -> Self {
        self.require_frontmatter_title = require;
        self
    }
}
