use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use laravel::head::{Head, OgImage, OgType};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::config::{DEFAULT_POSTS_PER_PAGE, MAX_POSTS_PER_PAGE, RenderOptions};
use crate::error::ContentError;
use crate::feed::{format_sitemap_lastmod, parse_content_timestamp, parse_cutoff_timestamp};
use crate::frontmatter::{
    Frontmatter, derive_slug_from_source, parse_frontmatter, slugify, split_frontmatter,
    validate_slug,
};
use crate::markdown::{Heading, extract_plain_text, render_markdown};

const MAX_DIR_DEPTH: usize = 64;
const MAX_SEARCH_QUERY_BYTES: usize = 512;
const MAX_SEARCH_TERMS: usize = 16;
const MAX_SEARCH_TERM_BYTES: usize = 64;

/// A fully parsed and compiled Markdown content document (blog post, changelog entry, doc page).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentDocument {
    /// Parsed frontmatter metadata (flattened into JSON for ergonomic Inertia props).
    #[serde(flatten)]
    pub frontmatter: Frontmatter,
    /// Original source identifier (e.g. `"hello-world.mdx"` or `"guides/intro.md"`).
    pub source_path: String,
    /// Raw Markdown body after stripping frontmatter.
    pub markdown: String,
    /// Compiled HTML body with heading `id` anchors and `language-*` code block classes.
    pub html: String,
    /// Extracted heading hierarchy for table-of-contents navigation.
    pub toc: Vec<Heading>,
    /// Auto-generated or `<!-- more -->` plain-text excerpt.
    pub excerpt: String,
    /// Total word count of the plain-text body.
    pub word_count: usize,
    /// Estimated reading time in whole minutes (minimum `1`).
    pub reading_time_minutes: u32,
    /// Plain text representation kept out of JSON props by default, used for fast in-memory search.
    #[serde(skip)]
    pub(crate) plain_text: String,
}

/// Lightweight metadata projection of a [`ContentDocument`] without `markdown`/`html`, ideal for
/// blog index pages, sidebars, and Inertia lists.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentSummary {
    #[serde(flatten)]
    pub frontmatter: Frontmatter,
    pub excerpt: String,
    pub word_count: usize,
    pub reading_time_minutes: u32,
}

impl ContentDocument {
    /// Parses a single Markdown document with optional YAML frontmatter using default [`RenderOptions`].
    pub fn parse(source_name: &str, raw: &str) -> Result<Self, ContentError> {
        Self::parse_with_options(source_name, raw, &RenderOptions::default())
    }

    /// Parses a single Markdown document with custom [`RenderOptions`].
    pub fn parse_with_options(
        source_name: &str,
        raw: &str,
        options: &RenderOptions,
    ) -> Result<Self, ContentError> {
        let split = split_frontmatter(source_name, raw)?;
        let rendered = render_markdown(split.body, options);

        let mut frontmatter = match split.frontmatter_yaml {
            Some(yaml) => {
                parse_frontmatter(source_name, yaml, None, options.require_frontmatter_title)?
            }
            None => {
                let slug = validate_slug(source_name, &derive_slug_from_source(source_name))?;
                Frontmatter {
                    slug,
                    extra: serde_json::Value::Object(serde_json::Map::new()),
                    ..Frontmatter::default()
                }
            }
        };

        if frontmatter.title.is_empty() {
            if let Some(h1) = &rendered.first_h1 {
                frontmatter.title = h1.clone();
            } else if options.require_frontmatter_title {
                return Err(ContentError::MissingField {
                    source_name: source_name.to_owned(),
                    field: "title".to_owned(),
                });
            } else {
                frontmatter.title = humanize_slug(&frontmatter.slug);
            }
        }

        let excerpt = if rendered.excerpt.is_empty() {
            frontmatter.description.clone().unwrap_or_default()
        } else {
            rendered.excerpt
        };

        Ok(Self {
            frontmatter,
            source_path: source_name.to_owned(),
            markdown: split.body.to_owned(),
            html: rendered.html,
            toc: rendered.toc,
            excerpt,
            word_count: rendered.word_count,
            reading_time_minutes: rendered.reading_time_minutes,
            plain_text: rendered.plain_text,
        })
    }

    /// Canonical slug of this document.
    #[must_use]
    pub fn slug(&self) -> &str {
        &self.frontmatter.slug
    }

    /// Document title.
    #[must_use]
    pub fn title(&self) -> &str {
        &self.frontmatter.title
    }

    /// Returns `true` when the document is published (`!draft`).
    #[must_use]
    pub fn is_published(&self) -> bool {
        !self.frontmatter.draft
    }

    /// Returns `frontmatter.description` if non-empty, otherwise falls back to the computed `excerpt`.
    #[must_use]
    pub fn summary_text(&self) -> &str {
        self.frontmatter
            .description
            .as_deref()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or(&self.excerpt)
    }

    /// Returns the most recent valid timestamp string (`updated` if parseable, otherwise `date` if parseable).
    #[must_use]
    pub fn last_modified(&self) -> Option<&str> {
        self.frontmatter
            .updated
            .as_deref()
            .filter(|s| parse_content_timestamp(s).is_some())
            .or_else(|| {
                self.frontmatter
                    .date
                    .as_deref()
                    .filter(|s| parse_content_timestamp(s).is_some())
            })
    }

    /// Builds a lightweight [`ContentSummary`] without full Markdown or HTML body.
    #[must_use]
    pub fn to_summary(&self) -> ContentSummary {
        ContentSummary {
            frontmatter: self.frontmatter.clone(),
            excerpt: self.excerpt.clone(),
            word_count: self.word_count,
            reading_time_minutes: self.reading_time_minutes,
        }
    }

    /// Builds SEO + OpenGraph [`laravel::head::Head`] metadata for this document.
    ///
    /// Pass `canonical_url` as either a path (`"/blog/hello-world"`) or full URL
    /// (`"https://example.com/blog/hello-world"`).
    pub fn head(&self, canonical_url: &str) -> Head {
        let mut head = Head::new()
            .title(&self.frontmatter.title)
            .description(self.summary_text())
            .canonical_url(canonical_url)
            .og_type(OgType::Article);

        if let Some(cover) = &self.frontmatter.cover {
            head = head.og_image(OgImage::new(cover).alt(&self.frontmatter.title));
        }
        if let Some(date) = &self.frontmatter.date {
            head = head.meta("article:published_time", date);
        }
        if let Some(updated) = &self.frontmatter.updated {
            head = head.meta("article:modified_time", updated);
        }
        if let Some(author) = &self.frontmatter.author {
            head = head.meta("article:author", author);
        }
        if let Some(category) = &self.frontmatter.category {
            head = head.meta("article:section", category);
        }
        head
    }
}

/// Tag aggregate returned by [`ContentCollection::tags`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagCount {
    pub tag: String,
    pub slug: String,
    pub count: usize,
}

/// Category aggregate returned by [`ContentCollection::categories`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CategoryCount {
    pub category: String,
    pub slug: String,
    pub count: usize,
}

/// Previous (older) and next (newer) published documents adjacent to a given slug.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AdjacentDocuments<'a> {
    /// The older published document chronologically preceding this one.
    pub previous: Option<&'a ContentDocument>,
    /// The newer published document chronologically following this one.
    pub next: Option<&'a ContentDocument>,
}

/// Paginated slice of content items.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentPage<T> {
    pub items: Vec<T>,
    pub page: usize,
    pub per_page: usize,
    pub page_count: usize,
    pub total: usize,
    pub has_prev: bool,
    pub has_next: bool,
}

/// Filter + pagination query for browsing a [`ContentCollection`] (mirrors `gifs` `browsePosts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseQuery {
    pub page: Option<usize>,
    pub per_page: Option<usize>,
    pub tag: Option<String>,
    pub category: Option<String>,
    pub search: Option<String>,
    /// Server-side only flag (never deserialized from untrusted HTTP query strings).
    #[serde(skip_deserializing)]
    pub include_drafts: bool,
}

/// Result returned by [`ContentCollection::browse`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowseResult<T> {
    pub items: Vec<T>,
    pub page: usize,
    pub per_page: usize,
    pub page_count: usize,
    pub total: usize,
    pub active_tag: Option<String>,
    pub active_category: Option<String>,
    pub search: Option<String>,
    pub tags: Vec<TagCount>,
    pub categories: Vec<CategoryCount>,
}

/// Sitemap entry compatible with `laravel-rust-sitemaps` (`SitemapUrl` / `SitemapBuilder`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SitemapEntry {
    pub loc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lastmod: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changefreq: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
}

#[derive(Debug, Clone)]
struct SearchIndexEntry {
    title: String,
    description: String,
    category: String,
    tags: Vec<String>,
    body: String,
}

impl SearchIndexEntry {
    fn from_doc(doc: &ContentDocument) -> Self {
        Self {
            title: doc.frontmatter.title.to_lowercase(),
            description: doc
                .frontmatter
                .description
                .as_deref()
                .unwrap_or("")
                .to_lowercase(),
            category: doc
                .frontmatter
                .category
                .as_deref()
                .unwrap_or("")
                .to_lowercase(),
            tags: doc
                .frontmatter
                .tags
                .iter()
                .map(|t| t.to_lowercase())
                .collect(),
            body: doc.plain_text.to_lowercase(),
        }
    }
}

/// Zero-latency in-memory collection of parsed Markdown + YAML frontmatter documents.
///
/// Load at startup from compile-time `include_str!` slices via [`Self::from_embedded`] or from a
/// filesystem directory via [`Self::from_dir`], and register in the Laravel container as a
/// singleton (`Arc<ContentCollection>`).
#[derive(Debug, Clone, Default)]
pub struct ContentCollection {
    /// Sorted newest-first (by parsed `date` descending, then `slug` ascending).
    documents: Vec<ContentDocument>,
    /// Pre-lowercased search index aligned 1:1 with `documents`.
    search_index: Vec<SearchIndexEntry>,
    /// Fast `O(1)` lookup by canonical slug.
    by_slug: HashMap<String, usize>,
    /// Whether `browse()` includes draft documents by default (wired from `CONTENT_INCLUDE_DRAFTS`).
    include_drafts: bool,
}

impl ContentCollection {
    /// Creates an empty collection.
    #[must_use]
    pub fn empty() -> Self {
        Self::default()
    }

    /// Loads a collection from compile-time embedded `(source_name, markdown)` slices (e.g.
    /// `&[("hello-world.md", include_str!("../content/blog/hello-world.md"))]`).
    pub fn from_embedded(entries: &[(&str, &str)]) -> Result<Self, ContentError> {
        Self::from_embedded_with_options(entries, &RenderOptions::default())
    }

    /// Loads a collection from compile-time embedded slices using custom [`RenderOptions`].
    pub fn from_embedded_with_options(
        entries: &[(&str, &str)],
        options: &RenderOptions,
    ) -> Result<Self, ContentError> {
        let mut docs = Vec::with_capacity(entries.len());
        for (name, raw) in entries {
            docs.push(ContentDocument::parse_with_options(name, raw, options)?);
        }
        Self::from_documents(docs)
    }

    /// Recursively loads all `.md`, `.mdx`, and `.markdown` files under `dir`.
    ///
    /// Skips dotfiles/hidden directories and rejects symlinks that resolve outside `dir`.
    pub fn from_dir(dir: impl AsRef<Path>) -> Result<Self, ContentError> {
        Self::from_dir_with_options(dir, &RenderOptions::default())
    }

    /// Recursively loads Markdown files from `dir` with custom [`RenderOptions`].
    pub fn from_dir_with_options(
        dir: impl AsRef<Path>,
        options: &RenderOptions,
    ) -> Result<Self, ContentError> {
        let root = dir.as_ref();
        let canonical_root = fs::canonicalize(root).map_err(|source| ContentError::Io {
            path: root.to_path_buf(),
            source,
        })?;

        let mut files = Vec::new();
        let mut visited_dirs = HashSet::new();
        visited_dirs.insert(canonical_root.clone());
        collect_markdown_files(
            &canonical_root,
            &canonical_root,
            0,
            &mut visited_dirs,
            &mut files,
        )?;
        files.sort();
        files.dedup();

        let mut docs = Vec::with_capacity(files.len());
        for full_path in files {
            let rel = full_path
                .strip_prefix(&canonical_root)
                .unwrap_or(&full_path);
            let source_name = rel.to_string_lossy().replace('\\', "/");
            let raw = fs::read_to_string(&full_path).map_err(|source| ContentError::Io {
                path: full_path.clone(),
                source,
            })?;
            docs.push(ContentDocument::parse_with_options(
                &source_name,
                &raw,
                options,
            )?);
        }

        Self::from_documents(docs)
    }

    /// Builds an indexed, deterministically sorted collection from pre-parsed documents.
    pub fn from_documents(mut documents: Vec<ContentDocument>) -> Result<Self, ContentError> {
        // Repopulate `plain_text` for deserialized `ContentDocument` values so body search works.
        for doc in &mut documents {
            if doc.plain_text.is_empty() && !doc.markdown.is_empty() {
                doc.plain_text = extract_plain_text(&doc.markdown);
            }
        }

        // Sort newest parsed date first; unparseable dates follow in reverse lexicographical order;
        // undated docs come last; ties break by slug ascending.
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        enum DateSortKey {
            Parsed(Reverse<jiff::Timestamp>),
            Unparseable(Reverse<String>),
            Missing,
        }

        documents.sort_by_cached_key(|doc| {
            let key = match doc.frontmatter.date.as_deref() {
                Some(raw) => match parse_content_timestamp(raw) {
                    Some(ts) => DateSortKey::Parsed(Reverse(ts)),
                    None => DateSortKey::Unparseable(Reverse(raw.to_owned())),
                },
                None => DateSortKey::Missing,
            };
            (key, doc.slug().to_owned())
        });

        let mut by_slug = HashMap::with_capacity(documents.len());
        let mut search_index = Vec::with_capacity(documents.len());
        for (idx, doc) in documents.iter().enumerate() {
            if by_slug.insert(doc.slug().to_owned(), idx).is_some() {
                return Err(ContentError::DuplicateSlug {
                    slug: doc.slug().to_owned(),
                });
            }
            search_index.push(SearchIndexEntry::from_doc(doc));
        }

        Ok(Self {
            documents,
            search_index,
            by_slug,
            include_drafts: false,
        })
    }

    /// Configures whether [`Self::browse`] includes drafts by default (used by `CONTENT_INCLUDE_DRAFTS`).
    #[must_use]
    pub fn with_include_drafts(mut self, include: bool) -> Self {
        self.include_drafts = include;
        self
    }

    /// Returns whether this collection includes drafts by default in [`Self::browse`].
    #[must_use]
    pub fn include_drafts(&self) -> bool {
        self.include_drafts
    }

    /// Total number of documents in the collection (including drafts).
    #[must_use]
    pub fn len(&self) -> usize {
        self.documents.len()
    }

    /// Returns `true` when the collection contains no documents.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// All documents (including drafts), sorted newest-first.
    #[must_use]
    pub fn all(&self) -> &[ContentDocument] {
        &self.documents
    }

    /// Published documents (`!draft`), sorted newest-first.
    #[must_use]
    pub fn published(&self) -> Vec<&ContentDocument> {
        self.documents
            .iter()
            .filter(|doc| doc.is_published())
            .collect()
    }

    /// Published documents whose `date` (if present) is parseable and on or before `as_of_iso`
    /// (e.g. `"2026-12-04"` or `"2026-12-04T12:00:00Z"`). Returns an empty list if `as_of_iso` is
    /// not a valid date/timestamp; use [`Self::try_published_as_of`] to distinguish invalid cutoffs.
    #[must_use]
    pub fn published_as_of(&self, as_of_iso: &str) -> Vec<&ContentDocument> {
        self.try_published_as_of(as_of_iso).unwrap_or_default()
    }

    /// Fallible variant of [`Self::published_as_of`] that returns [`ContentError::InvalidConfig`]
    /// when `as_of_iso` cannot be parsed as a valid ISO date or RFC 3339 timestamp.
    pub fn try_published_as_of(&self, as_of_iso: &str) -> Result<Vec<&ContentDocument>, ContentError> {
        let cutoff = parse_cutoff_timestamp(as_of_iso).ok_or_else(|| {
            ContentError::InvalidConfig(format!("invalid publication cutoff '{as_of_iso}'"))
        })?;
        Ok(self
            .documents
            .iter()
            .filter(|doc| {
                doc.is_published()
                    && doc.frontmatter.date.as_deref().is_none_or(|d| {
                        parse_content_timestamp(d).is_some_and(|doc_ts| doc_ts <= cutoff)
                    })
            })
            .collect())
    }

    /// Draft documents (`draft == true`), sorted newest-first.
    #[must_use]
    pub fn drafts(&self) -> Vec<&ContentDocument> {
        self.documents
            .iter()
            .filter(|doc| doc.frontmatter.draft)
            .collect()
    }

    /// Looks up any document (including drafts) by canonical slug.
    #[must_use]
    pub fn get(&self, slug: &str) -> Option<&ContentDocument> {
        let key = slug.trim().trim_matches('/');
        self.by_slug.get(key).map(|&idx| &self.documents[idx])
    }

    /// Looks up a published document by canonical slug (returns `None` for drafts).
    #[must_use]
    pub fn get_published(&self, slug: &str) -> Option<&ContentDocument> {
        self.get(slug).filter(|doc| doc.is_published())
    }

    /// Published documents matching `tag` (exact case-insensitive name, or unique tag slug).
    #[must_use]
    pub fn by_tag(&self, tag: &str) -> Vec<&ContentDocument> {
        let needle = tag.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        let published = self.published();
        let tags = self.tags_for(&published);
        let Some(resolved) = resolve_tag_name(&tags, needle) else {
            return Vec::new();
        };
        published
            .into_iter()
            .filter(|doc| {
                doc.frontmatter
                    .tags
                    .iter()
                    .any(|t| t.eq_ignore_ascii_case(resolved))
            })
            .collect()
    }

    /// Published documents matching `category` (exact case-insensitive name, or unique category slug).
    #[must_use]
    pub fn by_category(&self, category: &str) -> Vec<&ContentDocument> {
        let needle = category.trim();
        if needle.is_empty() {
            return Vec::new();
        }
        let published = self.published();
        let categories = self.categories_for(&published);
        let Some(resolved) = resolve_category_name(&categories, needle) else {
            return Vec::new();
        };
        published
            .into_iter()
            .filter(|doc| {
                doc.frontmatter
                    .category
                    .as_deref()
                    .is_some_and(|c| c.eq_ignore_ascii_case(resolved))
            })
            .collect()
    }

    /// Returns all tags across published documents with post counts, sorted alphabetically.
    #[must_use]
    pub fn tags(&self) -> Vec<TagCount> {
        self.tags_for(&self.published())
    }

    /// Returns all categories across published documents with post counts, sorted alphabetically.
    #[must_use]
    pub fn categories(&self) -> Vec<CategoryCount> {
        self.categories_for(&self.published())
    }

    /// Case-insensitive multi-term search across published documents (weighted by title, tags,
    /// category, description, and body text).
    #[must_use]
    pub fn search(&self, query: &str) -> Vec<&ContentDocument> {
        let terms = normalize_search_terms(query);
        if terms.is_empty() {
            return self.published();
        }

        let mut scored: Vec<(usize, usize, &ContentDocument)> = self
            .documents
            .iter()
            .enumerate()
            .filter(|(_, doc)| doc.is_published())
            .filter_map(|(idx, doc)| {
                let score = score_indexed_document(&self.search_index[idx], &terms);
                (score > 0).then_some((score, idx, doc))
            })
            .collect();

        // Higher relevance score first; tie-break preserves newest-first collection order.
        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored.into_iter().map(|(_, _, doc)| doc).collect()
    }

    /// Paginates published documents (1-indexed page clamped to `1..=page_count`).
    #[must_use]
    pub fn paginate(&self, page: usize, per_page: usize) -> ContentPage<&ContentDocument> {
        paginate_slice(&self.published(), page, per_page)
    }

    /// Combined filter, search, tag/category facets, and pagination helper (ideal for `/blog`).
    #[must_use]
    pub fn browse(&self, query: &BrowseQuery) -> BrowseResult<&ContentDocument> {
        let include_drafts = query.include_drafts || self.include_drafts;
        let base_indexed: Vec<(usize, &ContentDocument)> = if include_drafts {
            self.documents.iter().enumerate().collect()
        } else {
            self.documents
                .iter()
                .enumerate()
                .filter(|(_, doc)| doc.is_published())
                .collect()
        };
        let base_docs: Vec<&ContentDocument> =
            base_indexed.iter().map(|&(_, doc)| doc).collect();

        let tags = self.tags_for(&base_docs);
        let categories = self.categories_for(&base_docs);

        let tag_needle = query.tag.as_deref().map(str::trim).filter(|s| !s.is_empty());
        let category_needle = query
            .category
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let active_tag = tag_needle.and_then(|needle| resolve_tag_name(&tags, needle).map(str::to_owned));
        let active_category = category_needle
            .and_then(|needle| resolve_category_name(&categories, needle).map(str::to_owned));

        let unresolved_filter = (tag_needle.is_some() && active_tag.is_none())
            || (category_needle.is_some() && active_category.is_none());

        let search_trimmed = query
            .search
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let search_terms = search_trimmed
            .as_deref()
            .map(normalize_search_terms)
            .unwrap_or_default();

        let mut filtered: Vec<(usize, usize, &ContentDocument)> = if unresolved_filter {
            Vec::new()
        } else {
            base_indexed
                .into_iter()
                .filter(|(_, doc)| {
                    let tag_ok = active_tag.as_deref().is_none_or(|t| {
                        doc.frontmatter
                            .tags
                            .iter()
                            .any(|dt| dt.eq_ignore_ascii_case(t))
                    });
                    let cat_ok = active_category.as_deref().is_none_or(|c| {
                        doc.frontmatter
                            .category
                            .as_deref()
                            .is_some_and(|dc| dc.eq_ignore_ascii_case(c))
                    });
                    tag_ok && cat_ok
                })
                .filter_map(|(doc_idx, doc)| {
                    if search_terms.is_empty() {
                        Some((0, doc_idx, doc))
                    } else {
                        let score = score_indexed_document(&self.search_index[doc_idx], &search_terms);
                        (score > 0).then_some((score, doc_idx, doc))
                    }
                })
                .collect()
        };

        if !search_terms.is_empty() {
            filtered.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        }

        let docs: Vec<&ContentDocument> = filtered.into_iter().map(|(_, _, doc)| doc).collect();
        let per_page = query
            .per_page
            .unwrap_or(DEFAULT_POSTS_PER_PAGE)
            .clamp(1, MAX_POSTS_PER_PAGE);
        let page_result = paginate_slice(&docs, query.page.unwrap_or(1), per_page);

        BrowseResult {
            items: page_result.items,
            page: page_result.page,
            per_page: page_result.per_page,
            page_count: page_result.page_count,
            total: page_result.total,
            active_tag,
            active_category,
            search: search_trimmed,
            tags,
            categories,
        }
    }

    /// Returns the previous (older) and next (newer) published documents surrounding `slug`.
    #[must_use]
    pub fn adjacent(&self, slug: &str) -> AdjacentDocuments<'_> {
        let published = self.published();
        let key = slug.trim().trim_matches('/');
        let Some(pos) = published.iter().position(|doc| doc.slug() == key) else {
            return AdjacentDocuments {
                previous: None,
                next: None,
            };
        };

        // `published` is ordered newest-first: index 0 is newest, index len-1 is oldest.
        let next = pos.checked_sub(1).and_then(|i| published.get(i).copied());
        let previous = published.get(pos + 1).copied();
        AdjacentDocuments { previous, next }
    }

    /// Returns up to `limit` published documents related to `slug` by overlapping tags & category.
    #[must_use]
    pub fn related(&self, slug: &str, limit: usize) -> Vec<&ContentDocument> {
        if limit == 0 {
            return Vec::new();
        }
        let Some(target) = self.get(slug) else {
            return Vec::new();
        };
        let target_tags: HashSet<String> = target
            .frontmatter
            .tags
            .iter()
            .map(|t| t.to_ascii_lowercase())
            .collect();
        let target_cat = target
            .frontmatter
            .category
            .as_deref()
            .map(str::to_ascii_lowercase);

        let mut scored: Vec<(usize, usize, &ContentDocument)> = self
            .documents
            .iter()
            .enumerate()
            .filter(|(_, doc)| doc.is_published() && doc.slug() != target.slug())
            .map(|(idx, doc)| {
                let mut overlap = doc
                    .frontmatter
                    .tags
                    .iter()
                    .filter(|t| target_tags.contains(&t.to_ascii_lowercase()))
                    .count()
                    * 2;
                if let (Some(tc), Some(dc)) = (&target_cat, &doc.frontmatter.category)
                    && dc.to_ascii_lowercase() == *tc
                {
                    overlap += 1;
                }
                (overlap, idx, doc)
            })
            .filter(|(overlap, _, _)| *overlap > 0)
            .collect();

        scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        scored
            .into_iter()
            .take(limit)
            .map(|(_, _, doc)| doc)
            .collect()
    }

    /// Generates canonical [`SitemapEntry`] records for all published documents, ready to feed
    /// straight into `laravel-rust-sitemaps`.
    pub fn sitemap_entries(
        &self,
        site_url: &str,
        base_path: &str,
    ) -> Result<Vec<SitemapEntry>, ContentError> {
        let base = validate_site_url(site_url)?;
        let prefix = normalize_base_path(base_path);

        let mut entries = Vec::new();
        for doc in self.published() {
            let loc = build_content_url(&base, &prefix, Some(doc.slug()))?;
            let image = doc.frontmatter.cover.as_deref().map(|cover| {
                if cover.starts_with("http://") || cover.starts_with("https://") {
                    cover.to_owned()
                } else {
                    format!(
                        "{}/{}",
                        base.trim_end_matches('/'),
                        cover.trim_start_matches('/')
                    )
                }
            });
            entries.push(SitemapEntry {
                loc,
                lastmod: doc.last_modified().and_then(format_sitemap_lastmod),
                changefreq: Some("weekly".to_owned()),
                priority: Some(0.7),
                image,
            });
        }
        Ok(entries)
    }

    fn tags_for(&self, docs: &[&ContentDocument]) -> Vec<TagCount> {
        let mut counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for doc in docs {
            for tag in &doc.frontmatter.tags {
                let key = tag.to_ascii_lowercase();
                counts
                    .entry(key)
                    .and_modify(|(_, count)| *count += 1)
                    .or_insert_with(|| (tag.clone(), 1));
            }
        }
        counts
            .into_values()
            .map(|(tag, count)| TagCount {
                slug: slugify(&tag),
                tag,
                count,
            })
            .collect()
    }

    fn categories_for(&self, docs: &[&ContentDocument]) -> Vec<CategoryCount> {
        let mut counts: BTreeMap<String, (String, usize)> = BTreeMap::new();
        for doc in docs {
            if let Some(category) = &doc.frontmatter.category {
                let key = category.to_ascii_lowercase();
                counts
                    .entry(key)
                    .and_modify(|(_, count)| *count += 1)
                    .or_insert_with(|| (category.clone(), 1));
            }
        }
        counts
            .into_values()
            .map(|(category, count)| CategoryCount {
                slug: slugify(&category),
                category,
                count,
            })
            .collect()
    }
}

fn collect_markdown_files(
    canonical_root: &Path,
    dir: &Path,
    depth: usize,
    visited_dirs: &mut HashSet<PathBuf>,
    out: &mut Vec<PathBuf>,
) -> Result<(), ContentError> {
    if depth >= MAX_DIR_DEPTH {
        tracing::warn!(dir = %dir.display(), "Skipping content directory exceeding max depth");
        return Ok(());
    }

    let entries = fs::read_dir(dir).map_err(|source| ContentError::Io {
        path: dir.to_path_buf(),
        source,
    })?;

    for entry_res in entries {
        let entry = entry_res.map_err(|source| ContentError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let file_name = entry.file_name();
        let name_str = file_name.to_string_lossy();
        if name_str.starts_with('.') {
            continue;
        }

        let path = entry.path();
        let canonical = match fs::canonicalize(&path) {
            Ok(p) => p,
            Err(source)
                if source.kind() == std::io::ErrorKind::NotFound
                    && fs::symlink_metadata(&path)
                        .is_ok_and(|meta| meta.file_type().is_symlink()) =>
            {
                tracing::warn!(path = %path.display(), "Skipping dangling symlink in content dir");
                continue;
            }
            Err(source) => {
                return Err(ContentError::Io {
                    path: path.clone(),
                    source,
                });
            }
        };
        if !canonical.starts_with(canonical_root) {
            return Err(ContentError::PathEscape { path });
        }

        if canonical.is_dir() {
            if visited_dirs.insert(canonical.clone()) {
                collect_markdown_files(canonical_root, &canonical, depth + 1, visited_dirs, out)?;
            }
        } else if canonical.is_file() && is_markdown_extension(&canonical) {
            out.push(canonical);
        }
    }
    Ok(())
}

fn is_markdown_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "md" | "mdx" | "markdown"))
}

fn paginate_slice<'a>(
    items: &[&'a ContentDocument],
    page: usize,
    per_page: usize,
) -> ContentPage<&'a ContentDocument> {
    let per_page = per_page.clamp(1, MAX_POSTS_PER_PAGE);
    let total = items.len();
    let page_count = total.div_ceil(per_page).max(1);
    let page = page.clamp(1, page_count);
    let start = (page - 1) * per_page;
    let end = (start + per_page).min(total);
    let slice = if start < total {
        items[start..end].to_vec()
    } else {
        Vec::new()
    };

    ContentPage {
        items: slice,
        page,
        per_page,
        page_count,
        total,
        has_prev: page > 1,
        has_next: page < page_count,
    }
}

fn truncate_str_bytes(input: &str, max_bytes: usize) -> &str {
    if input.len() <= max_bytes {
        return input;
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    &input[..end]
}

fn normalize_search_terms(query: &str) -> Vec<String> {
    let bounded = truncate_str_bytes(query.trim(), MAX_SEARCH_QUERY_BYTES);
    let mut terms = Vec::new();
    let mut seen = HashSet::new();
    for raw in bounded.split_whitespace() {
        let truncated = truncate_str_bytes(raw, MAX_SEARCH_TERM_BYTES);
        let lower = truncated.to_lowercase();
        if !lower.is_empty() && seen.insert(lower.clone()) {
            terms.push(lower);
            if terms.len() >= MAX_SEARCH_TERMS {
                break;
            }
        }
    }
    terms
}

fn score_indexed_document(entry: &SearchIndexEntry, terms: &[String]) -> usize {
    let mut total_score = 0usize;
    for term in terms {
        let mut term_score = 0usize;
        if entry.title.contains(term) {
            term_score += 10;
        }
        if entry.tags.iter().any(|t| t.contains(term)) {
            term_score += 6;
        }
        if entry.category.contains(term) {
            term_score += 4;
        }
        if entry.description.contains(term) {
            term_score += 3;
        }
        if entry.body.contains(term) {
            term_score += 1;
        }
        if term_score == 0 {
            // Require every query term to match somewhere in the document.
            return 0;
        }
        total_score += term_score;
    }
    total_score
}

fn humanize_slug(slug: &str) -> String {
    let leaf = slug.rsplit('/').next().unwrap_or(slug);
    leaf.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn validate_site_url(raw: &str) -> Result<String, ContentError> {
    let parsed = parse_http_url("site_url", raw)?;
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err(ContentError::InvalidConfig(
            "site_url must not contain query parameters or fragments".to_owned(),
        ));
    }
    Ok(parsed.as_str().trim_end_matches('/').to_owned())
}

pub(crate) fn validate_feed_url(raw: &str) -> Result<String, ContentError> {
    let parsed = parse_http_url("feed_url", raw)?;
    if parsed.fragment().is_some() {
        return Err(ContentError::InvalidConfig(
            "feed_url must not contain fragments".to_owned(),
        ));
    }
    Ok(parsed.as_str().to_owned())
}

fn parse_http_url(label: &str, raw: &str) -> Result<Url, ContentError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ContentError::InvalidConfig(format!(
            "{label} must not be empty"
        )));
    }
    if trimmed.chars().any(char::is_control) {
        return Err(ContentError::InvalidConfig(format!(
            "{label} must not contain control characters"
        )));
    }
    let parsed = Url::parse(trimmed).map_err(|err| {
        ContentError::InvalidConfig(format!("invalid {label} '{trimmed}': {err}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ContentError::InvalidConfig(format!(
            "{label} must use http:// or https:// with a valid host"
        )));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ContentError::InvalidConfig(format!(
            "{label} must not embed credentials"
        )));
    }
    Ok(parsed)
}

pub(crate) fn normalize_base_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("/{trimmed}")
    }
}

pub(crate) fn build_content_url(
    site_url: &str,
    base_path: &str,
    slug: Option<&str>,
) -> Result<String, ContentError> {
    let mut url = Url::parse(site_url).map_err(|err| {
        ContentError::InvalidConfig(format!("invalid site_url '{site_url}': {err}"))
    })?;
    let extra_segments: Vec<&str> = base_path
        .split('/')
        .chain(slug.into_iter().flat_map(|s| s.split('/')))
        .filter(|s| !s.is_empty())
        .collect();
    if extra_segments.is_empty() {
        return Ok(site_url.trim_end_matches('/').to_owned());
    }
    {
        let mut segments = url.path_segments_mut().map_err(|()| {
            ContentError::InvalidConfig("site_url cannot contain path segments".to_owned())
        })?;
        segments.pop_if_empty();
        for seg in extra_segments {
            segments.push(seg);
        }
    }
    Ok(url.into())
}

fn resolve_tag_name<'a>(tags: &'a [TagCount], needle: &str) -> Option<&'a str> {
    if let Some(exact) = tags.iter().find(|t| t.tag.eq_ignore_ascii_case(needle)) {
        return Some(exact.tag.as_str());
    }
    let needle_slug = slugify(needle);
    if needle_slug.is_empty() {
        return None;
    }
    let mut matches = tags
        .iter()
        .filter(|t| !t.slug.is_empty() && t.slug == needle_slug);
    let first = matches.next()?;
    matches.next().is_none().then_some(first.tag.as_str())
}

fn resolve_category_name<'a>(categories: &'a [CategoryCount], needle: &str) -> Option<&'a str> {
    if let Some(exact) = categories
        .iter()
        .find(|c| c.category.eq_ignore_ascii_case(needle))
    {
        return Some(exact.category.as_str());
    }
    let needle_slug = slugify(needle);
    if needle_slug.is_empty() {
        return None;
    }
    let mut matches = categories
        .iter()
        .filter(|c| !c.slug.is_empty() && c.slug == needle_slug);
    let first = matches.next()?;
    matches.next().is_none().then_some(first.category.as_str())
}
