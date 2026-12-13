#![forbid(unsafe_code)]
//! Zero-latency embedded Markdown + YAML frontmatter content engine for Laravel for Rust.
//!
//! Designed for blogs, changelogs, and documentation sites:
//! - Parses YAML frontmatter (`title`, `slug`, `description`, `date`, `updated`, `author`,
//!   `tags`, `draft`, `cover`, `category`, plus arbitrary `extra: serde_json::Value`).
//! - Compiles GitHub Flavored Markdown (tables, strikethrough, tasklists, footnotes, syntax-class
//!   code blocks) to safe HTML via `pulldown-cmark`, extracting a deduplicated heading table of
//!   contents (`Heading`), excerpt, word count, and reading time.
//! - Loads collections from compile-time embedded slices (`include_str!`) or filesystem
//!   directories, with published/draft filtering, tag/category facets, ranked multi-term search,
//!   pagination, related posts, and adjacent prev/next navigation.
//! - Generates valid **RSS 2.0** and **Atom 1.0** XML feeds (with `ETag`/`304` HTTP response
//!   helpers), [`laravel::head::Head`] article metadata, and sitemap entries ready for
//!   `laravel-rust-sitemaps`.

pub mod collection;
pub mod config;
pub mod error;
pub mod feed;
pub mod frontmatter;
pub mod markdown;

use laravel::config::{Config, Env};
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;

pub use crate::collection::{
    AdjacentDocuments, BrowseQuery, BrowseResult, CategoryCount, ContentCollection,
    ContentDocument, ContentPage, ContentSummary, SitemapEntry, TagCount,
};
pub use crate::config::{
    ContentConfig, DEFAULT_EXCERPT_MAX_CHARS, DEFAULT_FEED_CACHE_TTL_SECS, DEFAULT_POSTS_PER_PAGE,
    DEFAULT_WORDS_PER_MINUTE, MAX_POSTS_PER_PAGE, RenderOptions,
};
pub use crate::error::ContentError;
pub use crate::feed::{
    FeedConfig, atom_response, compute_etag, escape_xml, render_atom, render_rss, rss_response,
};
pub use crate::frontmatter::{
    Frontmatter, SplitDocument, derive_slug_from_source, parse_frontmatter, slugify,
    split_frontmatter, validate_slug,
};
pub use crate::markdown::{Heading, RenderedMarkdown, render_markdown};

/// Registers [`ContentConfig`] discovery and, when `CONTENT_DIR` is configured, loads a singleton
/// [`ContentCollection`] into the Laravel container.
pub struct ContentServiceProvider;

impl ServiceProvider for ContentServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        config.discover(env!("CARGO_CRATE_NAME"), env);
    }

    fn register(&self, app: &mut Registrar) {
        app.singleton(async |app| {
            let cfg = app.config().section::<ContentConfig>().clone();
            if let Some(dir) = cfg.normalized_dir() {
                let dir = dir.to_owned();
                let dir_for_log = dir.clone();
                let options = cfg.render_options();
                let include_drafts = cfg.include_drafts;
                let collection = tokio::task::spawn_blocking(move || {
                    ContentCollection::from_dir_with_options(&dir, &options)
                })
                .await
                .map_err(|err| {
                    tracing::error!(
                        dir = %dir_for_log,
                        error = %err,
                        "Failed to join CONTENT_DIR loader task"
                    );
                    laravel::Error::from(std::io::Error::other(err))
                })?
                .map(|c| c.with_include_drafts(include_drafts))
                .map_err(|err| {
                    tracing::error!(dir = %dir_for_log, error = %err, "Failed to load CONTENT_DIR");
                    laravel::Error::from(err)
                })?;
                Ok(collection)
            } else {
                Ok(ContentCollection::empty().with_include_drafts(cfg.include_drafts))
            }
        });
    }
}
