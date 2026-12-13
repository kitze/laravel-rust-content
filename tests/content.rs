use std::fs;
use std::sync::Arc;

use laravel::container::Inject;
use laravel::http::{Request, Response};
use laravel::testing::prelude::*;
use laravel_rust_content::{
    BrowseQuery, ContentCollection, ContentDocument, ContentError, ContentServiceProvider,
    FeedConfig, MAX_POSTS_PER_PAGE, RenderOptions, atom_response, parse_frontmatter,
    render_markdown, rss_response, validate_slug,
};
use roxmltree::Document as XmlDoc;

const POST_ONE: &str = r#"---
title: Launching Laravel for Rust 0.2
date: 2026-04-10
updated: 2026-04-12
author: Kitze
description: Zero-latency embedded Markdown and batteries-included SaaS crates.
tags: ["Rust", "Laravel", "Release"]
category: engineering
cover: /images/launch.png
featured: true
version: "0.2.0"
---

We are shipping **Laravel for Rust** with embedded content collections and zero runtime latency.

<!-- more -->

## Why Embedded Markdown?

| Metric | Runtime Disk | Embedded Slice |
| --- | --- | --- |
| Latency | ~1ms | <1µs |
| Deploys | External assets | Single binary |

- [x] GFM tables and tasklists
- [x] Footnotes[^note]
- [ ] ~~Legacy MDX bundler~~

## Code Sample

```rust
pub fn greet(name: &str) -> String {
    format!("Hello, {name}!")
}
```

## Code Sample

Duplicate headings automatically get deduplicated anchors.

[^note]: Compiled once at boot via `pulldown-cmark`.
"#;

const POST_TWO: &str = r#"---
title: Shipping Faster With Zero To Shipped
date: 2026-03-20
author:
  name: Alex Rivera
  handle: "@alex"
description: How we migrated our SaaS boilerplate to Rust and Inertia.
published: true
tags: ["Laravel", "SaaS"]
category: guides
image: https://cdn.example.com/zts.webp
---

Shipping a SaaS shouldn't mean gluing twenty microservices together.

## Architecture

Everything compiles into one fast binary with SSR-friendly Inertia pages.
"#;

const POST_DRAFT: &str = r#"---
title: Secret Roadmap Draft
slug: secret-roadmap
date: 2026-05-01
description: Unpublished draft post.
draft: true
tags: ["Roadmap", "Rust"]
category: engineering
---

Top secret notes that should never leak into published feeds or sitemaps.
"#;

const POST_PUBLISHED_FALSE: &str = r#"---
title: Legacy Unpublished Post
date: 2026-02-01
description: Uses ZTS published=false convention.
published: false
tags: ["Legacy"]
---

Also treated as a draft.
"#;

fn sample_collection() -> ContentCollection {
    ContentCollection::from_embedded(&[
        ("launching-laravel-rust.mdx", POST_ONE),
        ("shipping-faster.md", POST_TWO),
        ("roadmap.md", POST_DRAFT),
        ("legacy-hidden.mdx", POST_PUBLISHED_FALSE),
    ])
    .expect("valid sample collection")
}

#[test]
fn parses_frontmatter_gfm_toc_excerpt_extra_and_reading_time() {
    let collection = sample_collection();
    assert_eq!(collection.len(), 4);
    assert_eq!(collection.published().len(), 2);
    assert_eq!(collection.drafts().len(), 2);

    let post = collection
        .get_published("launching-laravel-rust")
        .expect("published post");
    assert_eq!(post.title(), "Launching Laravel for Rust 0.2");
    assert_eq!(post.frontmatter.author.as_deref(), Some("Kitze"));
    assert_eq!(post.frontmatter.category.as_deref(), Some("engineering"));
    assert_eq!(
        post.frontmatter.cover.as_deref(),
        Some("/images/launch.png")
    );
    assert_eq!(post.frontmatter.extra["featured"], serde_json::json!(true));
    assert_eq!(
        post.frontmatter.extra["version"],
        serde_json::json!("0.2.0")
    );

    // Explicit `<!-- more -->` excerpt & GFM rendering
    assert!(post.excerpt.contains("Zero-latency") || post.excerpt.contains("embedded content"));
    assert!(post.html.contains("<table>"));
    assert!(post.html.contains("<del>Legacy MDX bundler</del>"));
    assert!(post.html.contains(r#"type="checkbox""#));
    assert!(post.html.contains(r#"<pre><code class="language-rust">"#));
    assert!(post.html.contains(r#"<h2 id="why-embedded-markdown">"#));
    assert!(post.html.contains(r#"<h2 id="code-sample">"#));
    assert!(post.html.contains(r#"<h2 id="code-sample-2">"#));
    assert_eq!(post.toc.len(), 3);
    assert_eq!(post.toc[1].id, "code-sample");
    assert_eq!(post.toc[2].id, "code-sample-2");
    assert!(post.word_count >= 25);
    assert_eq!(post.reading_time_minutes, 1);

    // ZTS object author + image alias
    let post2 = collection.get_published("shipping-faster").unwrap();
    assert_eq!(post2.frontmatter.author.as_deref(), Some("Alex Rivera"));
    assert_eq!(
        post2.frontmatter.extra["author"]["handle"],
        serde_json::json!("@alex")
    );
    assert_eq!(
        post2.frontmatter.cover.as_deref(),
        Some("https://cdn.example.com/zts.webp")
    );

    // Drafts are hidden from `get_published` but visible in `get`
    assert!(collection.get_published("secret-roadmap").is_none());
    assert!(collection.get("secret-roadmap").is_some());
    assert!(collection.get_published("legacy-hidden").is_none());
}

#[test]
fn supports_filtering_search_pagination_adjacent_and_related() {
    let collection = sample_collection();

    // Newest-first sorting
    let published = collection.published();
    assert_eq!(published[0].slug(), "launching-laravel-rust");
    assert_eq!(published[1].slug(), "shipping-faster");

    // Adjacent navigation
    let adj_newest = collection.adjacent("launching-laravel-rust");
    assert!(adj_newest.next.is_none());
    assert_eq!(
        adj_newest.previous.map(ContentDocument::slug),
        Some("shipping-faster")
    );

    let adj_oldest = collection.adjacent("shipping-faster");
    assert_eq!(
        adj_oldest.next.map(ContentDocument::slug),
        Some("launching-laravel-rust")
    );
    assert!(adj_oldest.previous.is_none());

    // Tag & category filtering (case-insensitive)
    assert_eq!(collection.by_tag("laravel").len(), 2);
    assert_eq!(collection.by_tag("rust").len(), 1);
    assert_eq!(collection.by_category("GUIDES").len(), 1);

    // Related posts by overlapping tags
    let related = collection.related("launching-laravel-rust", 5);
    assert_eq!(related.len(), 1);
    assert_eq!(related[0].slug(), "shipping-faster");

    // Multi-term search (ignores drafts)
    let results = collection.search("inertia boilerplate");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].slug(), "shipping-faster");
    assert!(collection.search("roadmap").is_empty());

    // Pagination + BrowseQuery
    let page1 = collection.paginate(1, 1);
    assert_eq!(page1.total, 2);
    assert_eq!(page1.page_count, 2);
    assert_eq!(page1.items.len(), 1);
    assert!(!page1.has_prev);
    assert!(page1.has_next);

    let browsed = collection.browse(&BrowseQuery {
        tag: Some("laravel".into()),
        page: Some(99), // clamps to last valid page
        per_page: Some(1),
        ..BrowseQuery::default()
    });
    assert_eq!(browsed.page, 2);
    assert_eq!(browsed.page_count, 2);
    assert_eq!(browsed.active_tag.as_deref(), Some("Laravel"));
    assert_eq!(browsed.items[0].slug(), "shipping-faster");
}

#[test]
fn generates_valid_rss_atom_and_sitemap_entries() {
    let collection = sample_collection();
    let cfg = FeedConfig::new(
        "Zero To Shipped Blog",
        "https://zerotoshipped.com",
        "/blog",
        "https://zerotoshipped.com/rss.xml",
        "Product & engineering updates.",
    )
    .default_author("Kitze")
    .copyright("Copyright 2026 Kitze");

    let rss = collection.to_rss(&cfg).expect("valid rss");
    let rss_doc = XmlDoc::parse(&rss).expect("well-formed RSS XML");
    assert_eq!(rss_doc.root_element().tag_name().name(), "rss");
    assert!(rss.contains("Launching Laravel for Rust 0.2"));
    assert!(rss.contains("https://zerotoshipped.com/blog/launching-laravel-rust"));
    assert!(rss.contains("<![CDATA["));
    assert!(!rss.contains("Secret Roadmap Draft"));

    let atom_cfg = FeedConfig::new(
        "Zero To Shipped Blog",
        "https://zerotoshipped.com",
        "/blog",
        "https://zerotoshipped.com/atom.xml",
        "Product & engineering updates.",
    )
    .default_author("Kitze");
    let atom = collection.to_atom(&atom_cfg).expect("valid atom");
    let atom_doc = XmlDoc::parse(&atom).expect("well-formed Atom XML");
    assert_eq!(atom_doc.root_element().tag_name().name(), "feed");
    assert!(atom.contains("2026-04-12T00:00:00Z"));
    assert!(atom.contains("https://zerotoshipped.com/blog/shipping-faster"));
    assert!(!atom.contains("Secret Roadmap Draft"));

    let sitemap = collection
        .sitemap_entries("https://zerotoshipped.com", "/blog")
        .expect("sitemap entries");
    assert_eq!(sitemap.len(), 2);
    assert_eq!(
        sitemap[0].loc,
        "https://zerotoshipped.com/blog/launching-laravel-rust"
    );
    assert_eq!(sitemap[0].lastmod.as_deref(), Some("2026-04-12"));
    assert_eq!(
        sitemap[0].image.as_deref(),
        Some("https://zerotoshipped.com/images/launch.png")
    );
}

#[test]
fn loads_directory_recursively_and_rejects_duplicate_slugs() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::create_dir_all(dir.path().join("guides")).unwrap();
    fs::write(dir.path().join("intro.md"), POST_ONE).unwrap();
    fs::write(dir.path().join("guides/deep.mdx"), POST_TWO).unwrap();
    fs::write(dir.path().join(".hidden.md"), POST_DRAFT).unwrap();

    let loaded = ContentCollection::from_dir(dir.path()).expect("dir load");
    assert_eq!(loaded.len(), 2);
    assert!(loaded.get_published("intro").is_some());
    assert!(loaded.get_published("guides/deep").is_some());

    // Duplicate slug detection
    let dup = ContentCollection::from_embedded(&[
        ("a.md", "---\ntitle: A\nslug: same\n---\nOne"),
        ("b.md", "---\ntitle: B\nslug: same\n---\nTwo"),
    ]);
    assert!(matches!(dup, Err(ContentError::DuplicateSlug { .. })));

    // Escapes raw HTML & neutralizes javascript: links by default
    let unsafe_doc = ContentDocument::parse_with_options(
        "xss.md",
        "---\ntitle: Safe\n---\nHello <script>alert(1)</script>\n\n[bad](javascript:alert(1))",
        &RenderOptions::default(),
    )
    .unwrap();
    assert!(!unsafe_doc.html.contains("<script>"));
    assert!(unsafe_doc.html.contains("&lt;script&gt;"));
    assert!(!unsafe_doc.html.contains("javascript:"));
    assert!(unsafe_doc.html.contains(r##"<a href="#">bad</a>"##));
}

fn create_feed_app() -> Application {
    let collection = Arc::new(sample_collection());
    let rss_col = Arc::clone(&collection);
    let atom_col = Arc::clone(&collection);

    Application::configure()
        .for_testing(env!("CARGO_MANIFEST_DIR"))
        .with_providers(|providers| {
            providers.add(ContentServiceProvider);
        })
        .with_routing(move |routing, _| {
            let rss_col = Arc::clone(&rss_col);
            let atom_col = Arc::clone(&atom_col);
            routing.routes(move |route| {
                let rss_col = Arc::clone(&rss_col);
                route.get("/rss.xml", move |request: Request| {
                    let col = Arc::clone(&rss_col);
                    async move {
                        let cfg = FeedConfig::new(
                            "Test Blog",
                            "https://example.com",
                            "/blog",
                            "https://example.com/rss.xml",
                            "Updates",
                        );
                        let xml = col.to_rss(&cfg).expect("rss");
                        rss_response(xml, &request, 600)
                    }
                });

                let atom_col = Arc::clone(&atom_col);
                route.get("/atom.xml", move |request: Request| {
                    let col = Arc::clone(&atom_col);
                    async move {
                        let cfg = FeedConfig::new(
                            "Test Blog",
                            "https://example.com",
                            "/blog",
                            "https://example.com/atom.xml",
                            "Updates",
                        );
                        let xml = col.to_atom(&cfg).expect("atom");
                        atom_response(xml, &request, 600)
                    }
                });

                route.get("/count", |injected: Inject<ContentCollection>| async move {
                    Response::new(injected.len().to_string())
                });
            });
        })
        .create()
}

#[laravel::test(app = create_feed_app)]
async fn serves_rss_and_atom_with_etag_304_and_service_provider(
    app: Application,
) -> laravel::Result<()> {
    let rss = app.get("/rss.xml").await;
    rss.assert_ok();
    assert_eq!(
        rss.header("content-type"),
        Some("application/rss+xml; charset=utf-8")
    );
    let etag = rss.header("etag").expect("etag header").to_owned();

    // Conditional GET returns 304 Not Modified
    app.get("/rss.xml")
        .header("if-none-match", &etag)
        .await
        .assert_status(304);

    let atom = app.get("/atom.xml").await;
    atom.assert_ok();
    assert_eq!(
        atom.header("content-type"),
        Some("application/atom+xml; charset=utf-8")
    );

    // ServiceProvider injects default empty collection when CONTENT_DIR is unset
    let count = app.get("/count").await;
    count.assert_ok();
    assert_eq!(count.text(), "0");

    Ok(())
}

#[test]
fn browse_query_blocks_client_include_drafts_clamps_per_page_and_honors_collection_flag() {
    // Fable #1: Untrusted HTTP/JSON deserialization must never enable include_drafts.
    let deserialized: BrowseQuery =
        serde_json::from_str(r#"{"includeDrafts":true,"perPage":999999}"#).unwrap();
    assert!(!deserialized.include_drafts);

    let collection = sample_collection();
    let res = collection.browse(&deserialized);
    assert_eq!(res.per_page, MAX_POSTS_PER_PAGE);
    assert_eq!(res.total, 2);
    assert!(res.items.iter().all(|d| d.is_published()));

    // Server-side `with_include_drafts(true)` (wired from CONTENT_INCLUDE_DRAFTS) includes drafts.
    let preview = sample_collection().with_include_drafts(true);
    assert!(preview.include_drafts());
    assert_eq!(preview.browse(&BrowseQuery::default()).total, 4);
}

#[test]
fn yaml_frontmatter_rejects_aliases_deep_block_nesting_and_percent_encoded_slugs() {
    // Billion-laughs YAML alias bomb must be rejected immediately.
    let mut bomb = String::from("title: Bomb\na0: &a0 [x]\n");
    for i in 1..=30 {
        bomb.push_str(&format!("a{i}: &a{i} [*a{}, *a{}]\n", i - 1, i - 1));
    }
    assert!(matches!(
        parse_frontmatter("bomb.md", &bomb, None, true),
        Err(ContentError::InvalidFrontmatter { .. })
    ));

    // Deep block-style sequence nesting must return Err instead of overflowing the stack.
    let deep = format!("title: Deep\npayload:\n  {}x\n", "- ".repeat(2_000));
    assert!(matches!(
        parse_frontmatter("deep.md", &deep, None, true),
        Err(ContentError::InvalidFrontmatter { .. })
    ));

    // Percent-encoded traversal slugs must be rejected.
    assert!(validate_slug("a.md", "%2e%2e/admin").is_err());
    assert!(validate_slug("a.md", "foo%2fbar").is_err());
}

#[test]
fn markdown_preserves_footnote_numbering_across_headings_and_dedups_colliding_heading_ids() {
    // Footnote numbering must not reset across headings or code blocks.
    let md = "See [^b] and [^a].\n\n## Notes\n\n```rust\nlet x = 1;\n```\n\n[^a]: Alpha\n[^b]: Beta\n";
    let rendered = render_markdown(md, &RenderOptions::default());
    assert!(
        rendered.html.contains(r##"<a href="#b">1</a>"##),
        "expected [^b] reference to be numbered 1:\n{}",
        rendered.html
    );
    assert!(
        rendered.html.contains(r##"<a href="#a">2</a>"##),
        "expected [^a] reference to be numbered 2:\n{}",
        rendered.html
    );
    assert!(
        rendered.html.contains(r#"id="b""#) && rendered.html.contains(r#"id="a""#),
        "expected footnote definitions:\n{}",
        rendered.html
    );

    // Colliding heading IDs (`# A`, `# A`, `# A-2`) must stay strictly unique.
    let dup_headings = render_markdown("# A\n\n# A\n\n# A-2\n", &RenderOptions::default());
    let ids: Vec<&str> = dup_headings.toc.iter().map(|h| h.id.as_str()).collect();
    assert_eq!(ids, vec!["a", "a-2", "a-2-2"]);
}

#[test]
fn sorts_and_filters_rfc3339_offsets_rebuilds_deserialized_search_and_validates_feeds_and_urls() {
    let collection = ContentCollection::from_embedded(&[
        (
            "older-plus-offset.md",
            "---\ntitle: Older Offset\ndate: 2025-01-01T00:30:00+02:00\n---\nBody A",
        ),
        (
            "newer-utc.md",
            "---\ntitle: Newer UTC\ndate: 2024-12-31T23:00:00Z\n---\nBody B",
        ),
        (
            "future-minus-offset.md",
            "---\ntitle: Future Offset\ndate: 2024-12-31T23:30:00-02:00\n---\nBody C",
        ),
        (
            "human-date.md",
            "---\ntitle: Human Date\ndate: April 8, 2025\n---\nBody D",
        ),
    ])
    .unwrap();

    // 2024-12-31T23:30:00-02:00 (2025-01-01T01:30Z) > 2024-12-31T23:00:00Z > 2025-01-01T00:30:00+02:00 (2024-12-31T22:30Z).
    let published = collection.published();
    let slugs: Vec<&str> = published.iter().map(|d| d.slug()).collect();
    let pos_future = slugs
        .iter()
        .position(|&s| s == "future-minus-offset")
        .unwrap();
    let pos_newer = slugs.iter().position(|&s| s == "newer-utc").unwrap();
    let pos_older = slugs
        .iter()
        .position(|&s| s == "older-plus-offset")
        .unwrap();
    assert!(pos_future < pos_newer && pos_newer < pos_older);

    // Cutoff at 2025-01-01T00:00:00Z excludes future-minus-offset (2025-01-01T01:30:00Z).
    let as_of = collection.published_as_of("2025-01-01T00:00:00Z");
    assert!(as_of.iter().any(|d| d.slug() == "newer-utc"));
    assert!(as_of.iter().any(|d| d.slug() == "older-plus-offset"));
    assert!(!as_of.iter().any(|d| d.slug() == "future-minus-offset"));

    // Date-only cutoff covers the full UTC calendar day.
    let same_day = collection.published_as_of("2024-12-31");
    assert!(same_day.iter().any(|d| d.slug() == "newer-utc"));

    // Unparseable date omitted from sitemap lastmod; query/fragment in site_url rejected.
    let entries = collection
        .sitemap_entries("https://example.com", "/blog")
        .unwrap();
    let human = entries
        .iter()
        .find(|e| e.loc.ends_with("/human-date"))
        .unwrap();
    assert_eq!(human.lastmod, None);
    assert!(
        collection
            .sitemap_entries("https://example.com/?tenant=1", "/blog")
            .is_err()
    );

    // Deserialized ContentDocument still works with body search!
    let original = ContentDocument::parse("hello.md", "# Hello\n\nquasarneedle").unwrap();
    let json = serde_json::to_string(&original).unwrap();
    let restored: ContentDocument = serde_json::from_str(&json).unwrap();
    let restored_col = ContentCollection::from_documents(vec![restored]).unwrap();
    assert_eq!(restored_col.search("quasarneedle").len(), 1);

    // RSS uses dc:creator for display names and <author> for emails; Atom emits fallback feed author.
    let feed_col = ContentCollection::from_embedded(&[
        (
            "display.md",
            "---\ntitle: Display Author\nauthor: Alice Example\n---\nHello",
        ),
        (
            "email.md",
            "---\ntitle: Email Author\nauthor: bob@example.com (Bob)\n---\nHello",
        ),
        ("anon.md", "---\ntitle: No Author\n---\nHello"),
    ])
    .unwrap();
    let cfg = FeedConfig::new(
        "Acme Blog",
        "https://example.com",
        "/blog",
        "https://example.com/rss.xml?v=1",
        "News",
    );
    let rss = feed_col.to_rss(&cfg).unwrap();
    XmlDoc::parse(&rss).expect("valid RSS XML");
    assert!(rss.contains("<dc:creator>Alice Example</dc:creator>"));
    assert!(rss.contains("<author>bob@example.com (Bob)</author>"));

    let atom = feed_col.to_atom(&cfg).unwrap();
    XmlDoc::parse(&atom).expect("valid Atom XML");
    assert!(atom.contains("<author>\n    <name>Acme Blog</name>\n  </author>"));
}

#[cfg(unix)]
#[test]
fn handles_symlink_cycles_in_root_symlinks_and_dangling_symlinks_safely() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("hello.md"), "---\ntitle: Hello\n---\nHi").unwrap();
    // In-root symlink cycle (`loop -> .`)
    symlink(dir.path(), dir.path().join("loop")).unwrap();
    // In-root duplicate symlink to the same markdown file
    symlink(dir.path().join("hello.md"), dir.path().join("alias.md")).unwrap();
    // Dangling symlink
    symlink(
        dir.path().join("does-not-exist.md"),
        dir.path().join("broken.md"),
    )
    .unwrap();

    let loaded = ContentCollection::from_dir(dir.path()).expect("safe dir load");
    assert_eq!(loaded.len(), 1);
    assert!(loaded.get_published("hello").is_some());
}

#[test]
fn date_sort_is_total_order_and_published_as_of_rejects_invalid_dates() {
    let entries = [
        (
            "a.md",
            "---\ntitle: A\ndate: 2024-12-31T23:00:00Z\n---\nA",
        ),
        (
            "b.md",
            "---\ntitle: B\ndate: 2025-01-01T00:30:00+02:00\n---\nB",
        ),
        (
            "c.md",
            "---\ntitle: C\ndate: 2025-01-01 (estimated)\n---\nC",
        ),
    ];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    for perm in perms {
        let ordered = [entries[perm[0]], entries[perm[1]], entries[perm[2]]];
        let col = ContentCollection::from_embedded(&ordered).unwrap();
        let slugs: Vec<&str> = col.published().iter().map(|d| d.slug()).collect();
        assert_eq!(slugs, vec!["a", "b", "c"]);
    }

    let col = ContentCollection::from_embedded(&[
        ("future.md", "---\ntitle: Future\ndate: 2026-01-01\n---\nF"),
        ("impossible.md", "---\ntitle: Bad\ndate: 2025-02-30\n---\nI"),
        ("valid.md", "---\ntitle: Valid\ndate: 2025-04-08\n---\nV"),
        ("undated.md", "---\ntitle: Undated\n---\nU"),
    ])
    .unwrap();

    // Invalid cutoff returns Err in try_published_as_of and empty in published_as_of.
    assert!(matches!(
        col.try_published_as_of("April 8, 2025"),
        Err(ContentError::InvalidConfig(_))
    ));
    assert!(col.published_as_of("April 8, 2025").is_empty());

    // Valid cutoff includes valid + undated, excludes future and impossible calendar dates.
    let res = col.try_published_as_of("2025-04-08").unwrap();
    let slugs: Vec<&str> = res.iter().map(|d| d.slug()).collect();
    assert_eq!(slugs, vec!["valid", "undated"]);
}

#[test]
fn serde_round_trip_preserves_search_and_block_separators() {
    let md = "---\ntitle: Guide\n---\n# Introduction\n\nWelcome to the docs.\n\n<!-- more -->\n\n- Alpha\n- Beta\n\n| ColA | ColB |\n| --- | --- |\n| CellOne | CellTwo |\n\n```rust\nlet secret_code_only_token = 42;\n```\n";
    let doc = ContentDocument::parse("guide.md", md).unwrap();
    assert_eq!(doc.excerpt, "Introduction Welcome to the docs.");

    let orig_col = ContentCollection::from_documents(vec![doc.clone()]).unwrap();
    let json = serde_json::to_string(&doc).unwrap();
    let restored: ContentDocument = serde_json::from_str(&json).unwrap();
    let restored_col = ContentCollection::from_documents(vec![restored]).unwrap();

    assert!(orig_col.search("secret_code_only_token").is_empty());
    assert!(restored_col.search("secret_code_only_token").is_empty());
    assert_eq!(orig_col.search("Alpha").len(), 1);
    assert_eq!(restored_col.search("Alpha").len(), 1);
    assert!(restored_col.search("AlphaBeta").is_empty());
    assert!(restored_col.search("CellOneCellTwo").is_empty());
    assert_eq!(restored_col.search("CellOne").len(), 1);
}

#[test]
fn resolves_colliding_facets_and_unknown_browse_filters_consistently() {
    let col = ContentCollection::from_embedded(&[
        ("p-c.md", "---\ntitle: C\ntags: [C]\ncategory: C\n---\nBody"),
        ("p-cpp.md", "---\ntitle: C++\ntags: [\"C++\"]\ncategory: \"C++\"\n---\nBody"),
        ("p-cs.md", "---\ntitle: C#\ntags: [\"C#\"]\ncategory: \"C#\"\n---\nBody"),
        (
            "p-foo-space.md",
            "---\ntitle: Foo Space\ntags: [\"Foo Bar\"]\n---\nBody",
        ),
        (
            "p-foo-dash.md",
            "---\ntitle: Foo Dash\ntags: [\"Foo-Bar\"]\n---\nBody",
        ),
    ])
    .unwrap();

    assert_eq!(col.by_tag("C++").len(), 1);
    assert_eq!(col.by_tag("C++")[0].slug(), "p-cpp");
    let browsed_cpp = col.browse(&BrowseQuery {
        tag: Some("C++".into()),
        ..BrowseQuery::default()
    });
    assert_eq!(browsed_cpp.total, 1);
    assert_eq!(browsed_cpp.active_tag.as_deref(), Some("C++"));
    assert_eq!(browsed_cpp.items[0].slug(), "p-cpp");

    assert_eq!(col.by_category("C#").len(), 1);
    assert_eq!(col.by_category("C#")[0].slug(), "p-cs");

    assert_eq!(col.by_tag("Foo-Bar").len(), 1);
    assert_eq!(col.by_tag("Foo-Bar")[0].slug(), "p-foo-dash");

    // Unknown browse filters return zero items rather than unfiltered results.
    let unknown_tag = col.browse(&BrowseQuery {
        tag: Some("nonexistent-tag".into()),
        ..BrowseQuery::default()
    });
    assert_eq!(unknown_tag.total, 0);
    assert!(unknown_tag.items.is_empty());
    assert!(unknown_tag.active_tag.is_none());
    assert!(!unknown_tag.tags.is_empty());

    let unknown_combo = col.browse(&BrowseQuery {
        tag: Some("nonexistent-tag".into()),
        category: Some("C++".into()),
        ..BrowseQuery::default()
    });
    assert_eq!(unknown_combo.total, 0);

    // Whitespace-only filter is treated as omitted.
    let blank_filter = col.browse(&BrowseQuery {
        tag: Some("   ".into()),
        ..BrowseQuery::default()
    });
    assert_eq!(blank_filter.total, 5);
}

#[test]
fn handles_footnote_heading_id_collisions_excerpt_markers_dedup_and_truncation() {
    // Heading ID must not collide with footnote definition ID.
    let md = "# Notes\n\nReference[^notes].\n\n[^notes]: Additional information.\n";
    let rendered = render_markdown(md, &RenderOptions::default());
    assert!(rendered.html.contains(r#"<h1 id="notes-2">Notes</h1>"#));
    assert!(rendered.html.contains(r#"id="notes""#));
    assert!(rendered.html.contains(r##"href="#notes""##));

    // Excerpt markers inside fenced/inline code are ignored; earlier marker wins regardless of type.
    let code_marker = "Intro `<!-- more -->` text.\n\n```html\n<!-- more -->\n```\n\nReal intro.\n\n<!-- excerpt -->\n\nMiddle.\n\n<!-- more -->\n\nTail.\n";
    let rendered_marker = render_markdown(code_marker, &RenderOptions::default());
    assert!(rendered_marker.excerpt.contains("Real intro."));
    assert!(!rendered_marker.excerpt.contains("Middle."));

    // Repeated heading deduplication scales linearly (1000 identical headings).
    let many_headings = "# Repeat\n\n".repeat(1_000);
    let rendered_many = render_markdown(&many_headings, &RenderOptions::default());
    assert_eq!(rendered_many.toc.len(), 1_000);
    assert_eq!(rendered_many.toc[0].id, "repeat");
    assert_eq!(rendered_many.toc[999].id, "repeat-1000");

    // Truncation respects excerpt_max_chars including ellipsis, for ASCII and multibyte Unicode.
    let long_word = "a".repeat(100);
    let opts = RenderOptions::default().excerpt_max_chars(32);
    let trunc_ascii = render_markdown(&long_word, &opts);
    assert!(trunc_ascii.excerpt.chars().count() <= 32);
    assert!(trunc_ascii.excerpt.ends_with('…'));

    let long_unicode = format!("{} {}", "é".repeat(20), "ü".repeat(40));
    let trunc_uni = render_markdown(&long_unicode, &opts);
    assert!(trunc_uni.excerpt.chars().count() <= 32);
}

#[test]
fn preserves_valid_date_on_bad_updated_stabilizes_atom_undated_and_encodes_urls() {
    let col_v1 = ContentCollection::from_embedded(&[
        (
            "bad-updated.md",
            "---\ntitle: Bad Updated\ndate: 2025-04-08\nupdated: yesterday\n---\nHello",
        ),
        ("undated.md", "---\ntitle: Undated\n---\nAlways here"),
    ])
    .unwrap();
    assert_eq!(
        col_v1.get("bad-updated").unwrap().last_modified(),
        Some("2025-04-08")
    );

    let cfg = FeedConfig::new(
        "Docs",
        "https://example.com/root",
        "/developer guides",
        "https://example.com/atom.xml",
        "Desc",
    );
    let atom_v1 = col_v1.to_atom(&cfg).unwrap();
    let rss_v1 = col_v1.to_rss(&cfg).unwrap();
    let sitemap_v1 = col_v1
        .sitemap_entries("https://example.com/root", "/developer guides")
        .unwrap();

    assert!(atom_v1.contains("https://example.com/root/developer%20guides/bad-updated"));
    assert!(rss_v1.contains("https://example.com/root/developer%20guides/bad-updated"));
    assert!(rss_v1.contains("<link>https://example.com/root/developer%20guides</link>"));
    assert_eq!(
        sitemap_v1[0].loc,
        "https://example.com/root/developer%20guides/bad-updated"
    );
    assert_eq!(sitemap_v1[0].lastmod.as_deref(), Some("2025-04-08"));

    // Adding a newer dated document must NOT change the undated Atom entry's <updated> timestamp.
    let col_v2 = ContentCollection::from_embedded(&[
        (
            "bad-updated.md",
            "---\ntitle: Bad Updated\ndate: 2025-04-08\nupdated: yesterday\n---\nHello",
        ),
        ("undated.md", "---\ntitle: Undated\n---\nAlways here"),
        ("newest.md", "---\ntitle: Newest\ndate: 2026-06-01\n---\nNew"),
    ])
    .unwrap();
    let atom_v2 = col_v2.to_atom(&cfg).unwrap();
    let extract_undated_ts = |xml: &str| -> String {
        let doc = XmlDoc::parse(xml).unwrap();
        doc.descendants()
            .find(|n| {
                n.has_tag_name("entry")
                    && n.children()
                        .any(|c| c.has_tag_name("title") && c.text() == Some("Undated"))
            })
            .unwrap()
            .children()
            .find(|c| c.has_tag_name("updated"))
            .unwrap()
            .text()
            .unwrap()
            .to_owned()
    };
    assert_eq!(extract_undated_ts(&atom_v1), "1970-01-01T00:00:00Z");
    assert_eq!(extract_undated_ts(&atom_v2), "1970-01-01T00:00:00Z");
}

#[test]
fn strips_case_insensitive_extensions_and_enforces_required_frontmatter_title() {
    assert_eq!(
        laravel_rust_content::derive_slug_from_source("docs/Guide.MD"),
        "docs/guide"
    );
    assert_eq!(
        laravel_rust_content::derive_slug_from_source("Guide.MDX"),
        "guide"
    );
    assert_eq!(
        laravel_rust_content::derive_slug_from_source("Guide.Markdown"),
        "guide"
    );

    // Frontmatter present without `title` must fail when require_frontmatter_title = true even if H1 exists.
    let fm_no_title = "---\nauthor: Alice\n---\n\n# Article heading\n";
    assert!(matches!(
        ContentDocument::parse("a.md", fm_no_title),
        Err(ContentError::MissingField { ref field, .. }) if field == "title"
    ));

    // Explicitly disabling require_frontmatter_title allows H1 fallback.
    let relaxed = ContentDocument::parse_with_options(
        "a.md",
        fm_no_title,
        &RenderOptions::default().require_frontmatter_title(false),
    )
    .unwrap();
    assert_eq!(relaxed.title(), "Article heading");

    // Frontmatter-less document still uses H1 fallback under default options.
    let no_fm = ContentDocument::parse("plain.md", "# Plain Heading\n\nBody").unwrap();
    assert_eq!(no_fm.title(), "Plain Heading");
}
