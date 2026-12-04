use std::fs;
use std::sync::Arc;

use laravel::container::Inject;
use laravel::http::{Request, Response};
use laravel::testing::prelude::*;
use laravel_rust_content::{
    BrowseQuery, ContentCollection, ContentDocument, ContentError, ContentServiceProvider,
    FeedConfig, RenderOptions, atom_response, rss_response,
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
