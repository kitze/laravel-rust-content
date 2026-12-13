use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use pulldown_cmark::{CodeBlockKind, CowStr, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::config::RenderOptions;
use crate::frontmatter::slugify;

const EXCERPT_MARKERS: [&str; 2] = ["<!-- more -->", "<!-- excerpt -->"];

/// A heading extracted from Markdown for building a table of contents (TOC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Heading {
    /// Heading depth (`1` for `<h1>` through `6` for `<h6>`).
    pub level: u8,
    /// Plain-text heading label.
    pub text: String,
    /// Unique HTML `id` anchor attached to the rendered heading element.
    pub id: String,
}

/// Output produced by compiling a Markdown document body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedMarkdown {
    pub html: String,
    pub toc: Vec<Heading>,
    pub excerpt: String,
    pub plain_text: String,
    pub word_count: usize,
    pub reading_time_minutes: u32,
    pub first_h1: Option<String>,
}

/// Compiles GitHub Flavored Markdown (tables, strikethrough, tasklists, footnotes, syntax-class
/// code blocks) to HTML while extracting heading TOC anchors, plain text, excerpt, word count, and
/// reading time.
#[must_use]
pub fn render_markdown(markdown: &str, options: &RenderOptions) -> RenderedMarkdown {
    let mut cmark_opts = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES;
    if options.smart_punctuation {
        cmark_opts |= Options::ENABLE_SMART_PUNCTUATION;
    }

    // Collect raw events with byte offsets in a single pass so we can extract heading text,
    // reserve footnote definition IDs, and locate explicit excerpt markers accurately.
    let mut raw_events: Vec<Event<'_>> = Vec::new();
    let mut explicit_excerpt_offset: Option<usize> = None;
    for (event, range) in Parser::new_ext(markdown, cmark_opts).into_offset_iter() {
        if explicit_excerpt_offset.is_none()
            && let Event::Html(ref html) | Event::InlineHtml(ref html) = event
            && EXCERPT_MARKERS
                .iter()
                .any(|marker| html.trim().eq_ignore_ascii_case(marker))
        {
            explicit_excerpt_offset = Some(range.start);
        }
        raw_events.push(event);
    }
    let explicit_excerpt_md = explicit_excerpt_offset.map(|pos| &markdown[..pos]);

    let mut toc = Vec::new();
    let mut used_ids: HashSet<String> = raw_events
        .iter()
        .filter_map(|event| match event {
            Event::Start(Tag::FootnoteDefinition(label)) => Some(label.to_string()),
            _ => None,
        })
        .collect();
    let mut next_id_suffix: HashMap<String, usize> = HashMap::new();
    let mut plain_text = String::with_capacity(markdown.len() / 2);
    let mut first_paragraph = String::new();
    let mut capturing_first_paragraph = false;
    let mut first_paragraph_done = false;
    let mut first_h1: Option<String> = None;

    let mut final_events: Vec<Event<'_>> = Vec::with_capacity(raw_events.len());
    let mut idx = 0usize;

    while idx < raw_events.len() {
        match &raw_events[idx] {
            Event::Start(Tag::Heading {
                level,
                id,
                classes,
                attrs,
            }) => {
                // Find the matching End(Heading) to collect plain heading text and anchor id.
                let mut end_idx = idx + 1;
                let mut heading_text = String::new();
                while end_idx < raw_events.len() {
                    match &raw_events[end_idx] {
                        Event::End(TagEnd::Heading(_)) => break,
                        Event::Text(t) | Event::Code(t) => heading_text.push_str(t),
                        Event::SoftBreak | Event::HardBreak => heading_text.push(' '),
                        _ => {}
                    }
                    end_idx += 1;
                }

                let trimmed_text = heading_text.trim().to_owned();
                let depth = heading_level_to_u8(*level);
                if depth == 1 && first_h1.is_none() && !trimmed_text.is_empty() {
                    first_h1 = Some(trimmed_text.clone());
                }

                let base_id = id
                    .as_deref()
                    .map(sanitize_attr_token)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        let generated = slugify(&trimmed_text);
                        if generated.is_empty() {
                            format!("section-{}", toc.len() + 1)
                        } else {
                            generated
                        }
                    });
                let unique_id = deduplicate_id(&base_id, &mut used_ids, &mut next_id_suffix);

                toc.push(Heading {
                    level: depth,
                    text: trimmed_text.clone(),
                    id: unique_id.clone(),
                });

                push_plain_segment(&mut plain_text, &trimmed_text);

                // Emit opening `<hN id="..." ...>` into the unified event stream so a single
                // `push_html` invocation preserves footnote numbering across the entire document.
                let mut open_tag = String::with_capacity(64);
                let _ = write!(open_tag, "<h{depth} id=\"{}\"", escape_html_attr(&unique_id));
                if !classes.is_empty() {
                    let safe_classes: Vec<String> = classes
                        .iter()
                        .map(|c| sanitize_attr_token(c))
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !safe_classes.is_empty() {
                        let _ = write!(
                            open_tag,
                            " class=\"{}\"",
                            escape_html_attr(&safe_classes.join(" "))
                        );
                    }
                }
                if options.allow_raw_html {
                    for (name, val) in attrs {
                        let safe_name = sanitize_attr_token(name);
                        if !safe_name.is_empty() && safe_name != "id" && safe_name != "class" {
                            if let Some(v) = val {
                                let _ =
                                    write!(open_tag, " {safe_name}=\"{}\"", escape_html_attr(v));
                            } else {
                                let _ = write!(open_tag, " {safe_name}");
                            }
                        }
                    }
                }
                open_tag.push('>');
                final_events.push(Event::Html(CowStr::Boxed(open_tag.into_boxed_str())));

                let inner_slice = if end_idx < raw_events.len() {
                    &raw_events[idx + 1..end_idx]
                } else {
                    &raw_events[idx + 1..]
                };
                final_events.extend(sanitize_events(inner_slice, options));
                final_events.push(Event::Html(CowStr::Boxed(
                    format!("</h{depth}>\n").into_boxed_str(),
                )));

                idx = (end_idx + 1).min(raw_events.len());
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                let mut end_idx = idx + 1;
                let mut code_body = String::new();
                while end_idx < raw_events.len() {
                    match &raw_events[end_idx] {
                        Event::End(TagEnd::CodeBlock) => break,
                        Event::Text(t) => code_body.push_str(t),
                        _ => {}
                    }
                    end_idx += 1;
                }

                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        let token = info.split_whitespace().next().unwrap_or("");
                        let sanitized = sanitize_language_token(token);
                        (!sanitized.is_empty()).then_some(sanitized)
                    }
                    CodeBlockKind::Indented => None,
                };

                let code_html = if let Some(lang) = lang {
                    format!(
                        "<pre><code class=\"language-{}\">{}</code></pre>\n",
                        escape_html_attr(&lang),
                        escape_html_text(&code_body)
                    )
                } else {
                    format!(
                        "<pre><code>{}</code></pre>\n",
                        escape_html_text(&code_body)
                    )
                };
                final_events.push(Event::Html(CowStr::Boxed(code_html.into_boxed_str())));

                idx = (end_idx + 1).min(raw_events.len());
            }
            _ => {
                let start = idx;
                while idx < raw_events.len()
                    && !matches!(
                        &raw_events[idx],
                        Event::Start(Tag::Heading { .. } | Tag::CodeBlock(_))
                    )
                {
                    match &raw_events[idx] {
                        Event::Start(Tag::Paragraph) if !first_paragraph_done => {
                            capturing_first_paragraph = true;
                        }
                        Event::End(TagEnd::Paragraph) => {
                            if capturing_first_paragraph {
                                capturing_first_paragraph = false;
                                if !first_paragraph.trim().is_empty() {
                                    first_paragraph_done = true;
                                }
                            }
                            if !plain_text.ends_with('\n') && !plain_text.is_empty() {
                                plain_text.push('\n');
                            }
                        }
                        Event::End(
                            TagEnd::Item
                            | TagEnd::TableCell
                            | TagEnd::TableHead
                            | TagEnd::TableRow
                            | TagEnd::BlockQuote(_)
                            | TagEnd::FootnoteDefinition,
                        ) => {
                            if !plain_text.ends_with([' ', '\n']) && !plain_text.is_empty() {
                                plain_text.push(' ');
                            }
                        }
                        Event::Text(t) | Event::Code(t) => {
                            push_plain_inline(&mut plain_text, t);
                            if capturing_first_paragraph {
                                push_plain_inline(&mut first_paragraph, t);
                            }
                        }
                        Event::SoftBreak | Event::HardBreak => {
                            if !plain_text.ends_with([' ', '\n']) && !plain_text.is_empty() {
                                plain_text.push(' ');
                            }
                            if capturing_first_paragraph
                                && !first_paragraph.ends_with(' ')
                                && !first_paragraph.is_empty()
                            {
                                first_paragraph.push(' ');
                            }
                        }
                        _ => {}
                    }
                    idx += 1;
                }

                final_events.extend(sanitize_events(&raw_events[start..idx], options));
            }
        }
    }

    let mut html_out = String::with_capacity(markdown.len() + markdown.len() / 2);
    pulldown_cmark::html::push_html(&mut html_out, final_events.into_iter());

    let word_count = count_words(&plain_text);
    let wpm = options.words_per_minute.max(1);
    let reading_time_minutes = u32::try_from(word_count.div_ceil(wpm).max(1)).unwrap_or(u32::MAX);

    let excerpt = if let Some(explicit_md) = explicit_excerpt_md {
        let explicit_plain = strip_markdown_to_plain_text(explicit_md, cmark_opts);
        truncate_excerpt(&explicit_plain, options.excerpt_max_chars)
    } else if !first_paragraph.trim().is_empty() {
        truncate_excerpt(&first_paragraph, options.excerpt_max_chars)
    } else {
        truncate_excerpt(&plain_text, options.excerpt_max_chars)
    };

    RenderedMarkdown {
        html: html_out,
        toc,
        excerpt,
        plain_text: plain_text.trim().to_owned(),
        word_count,
        reading_time_minutes,
        first_h1,
    }
}

fn sanitize_events<'a>(events: &[Event<'a>], options: &RenderOptions) -> Vec<Event<'a>> {
    let mut out = Vec::with_capacity(events.len());
    for event in events {
        match event {
            Event::Html(html) | Event::InlineHtml(html) if !options.allow_raw_html => {
                // Drop benign HTML comments like `<!-- more -->`, escape all other raw HTML.
                let trimmed = html.trim();
                if !(trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
                    out.push(Event::Text(html.clone()));
                }
            }
            Event::Start(Tag::Link {
                link_type,
                dest_url,
                title,
                id,
            }) if !options.allow_raw_html && !is_safe_url(dest_url) => {
                out.push(Event::Start(Tag::Link {
                    link_type: *link_type,
                    dest_url: CowStr::Borrowed("#"),
                    title: title.clone(),
                    id: id.clone(),
                }));
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) if !options.allow_raw_html && !is_safe_url(dest_url) => {
                out.push(Event::Start(Tag::Image {
                    link_type: *link_type,
                    dest_url: CowStr::Borrowed(""),
                    title: title.clone(),
                    id: id.clone(),
                }));
            }
            other => out.push(other.clone()),
        }
    }
    out
}

fn is_safe_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('#')
        || trimmed.starts_with('/')
        || trimmed.starts_with("./")
        || trimmed.starts_with("../")
    {
        return true;
    }
    let lower: String = trimmed
        .chars()
        .filter(|c| !c.is_control() && !c.is_whitespace())
        .map(|c| c.to_ascii_lowercase())
        .collect();

    if let Some((scheme, _)) = lower.split_once(':') {
        // Relative path containing `:` after a slash (e.g. `docs/v1:2`) is safe; otherwise allowlist schemes.
        if scheme.contains('/') {
            return true;
        }
        matches!(scheme, "http" | "https" | "mailto" | "tel")
    } else {
        true
    }
}

pub(crate) fn extract_plain_text(markdown: &str) -> String {
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_HEADING_ATTRIBUTES;
    strip_markdown_to_plain_text(markdown, opts)
        .trim()
        .to_owned()
}

fn strip_markdown_to_plain_text(markdown: &str, opts: Options) -> String {
    let mut out = String::new();
    let mut in_code_block = false;
    for event in Parser::new_ext(markdown, opts) {
        match event {
            Event::Start(Tag::CodeBlock(_)) => {
                in_code_block = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
            }
            _ if in_code_block => {}
            Event::Text(t) | Event::Code(t) => push_plain_inline(&mut out, &t),
            Event::SoftBreak
            | Event::HardBreak
            | Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::TableCell
                | TagEnd::TableRow
                | TagEnd::TableHead
                | TagEnd::BlockQuote(_)
                | TagEnd::FootnoteDefinition,
            ) if !out.ends_with([' ', '\n']) && !out.is_empty() => {
                out.push(' ');
            }
            _ => {}
        }
    }
    out
}

fn truncate_excerpt(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let collapsed: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = collapsed.chars().count();
    if count <= max_chars {
        return collapsed;
    }

    let budget = max_chars - 1;
    let mut cut = collapsed
        .char_indices()
        .nth(budget)
        .map_or(collapsed.len(), |(idx, _)| idx);

    // Back off to the nearest word boundary if it keeps at least half the character budget.
    if let Some(space_pos) = collapsed[..cut].rfind(' ')
        && collapsed[..space_pos].chars().count() >= budget / 2
    {
        cut = space_pos;
    }

    let trimmed = collapsed[..cut]
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-' | '.'));
    format!("{trimmed}…")
}

fn count_words(text: &str) -> usize {
    text.split_whitespace()
        .filter(|token| token.chars().any(char::is_alphanumeric))
        .count()
}

fn push_plain_segment(dest: &mut String, segment: &str) {
    let trimmed = segment.trim();
    if trimmed.is_empty() {
        return;
    }
    if !dest.is_empty() && !dest.ends_with(['\n', ' ']) {
        dest.push('\n');
    }
    dest.push_str(trimmed);
    dest.push('\n');
}

fn push_plain_inline(dest: &mut String, text: &str) {
    if text.is_empty() {
        return;
    }
    if !dest.is_empty()
        && !dest.ends_with([' ', '\n'])
        && !text.starts_with([' ', '\n', '.', ',', ';', ':', '!', '?', ')', ']'])
    {
        let prev = dest.chars().last().unwrap_or(' ');
        if !matches!(prev, '(' | '[' | '"' | '\'') {
            // Preserve natural spacing without splitting inline formatting spans inside a word.
        }
    }
    dest.push_str(text);
}

fn heading_level_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn deduplicate_id(
    base: &str,
    used: &mut HashSet<String>,
    next: &mut HashMap<String, usize>,
) -> String {
    if used.insert(base.to_owned()) {
        return base.to_owned();
    }
    let suffix = next.entry(base.to_owned()).or_insert(2);
    loop {
        let candidate = format!("{base}-{suffix}");
        *suffix += 1;
        if used.insert(candidate.clone()) {
            return candidate;
        }
    }
}

fn sanitize_language_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '+' | '#'))
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase()
}

fn sanitize_attr_token(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .take(64)
        .collect()
}

pub(crate) fn escape_html_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn escape_html_attr(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_gfm_features_toc_anchors_and_code_classes() {
        let md = r#"# Welcome

First paragraph with ~~strikethrough~~ and a [link](https://laravel.com).

## Features

- [x] Tables
- [ ] Footnotes[^1]

| Feature | Status |
| --- | --- |
| GFM | Ready |

## Features

```rust
fn main() {
    println!("hello <world>");
}
```

[^1]: Footnote body text.
"#;
        let rendered = render_markdown(md, &RenderOptions::default());
        assert!(rendered.html.contains(r#"<h1 id="welcome">Welcome</h1>"#));
        assert!(rendered.html.contains(r#"<h2 id="features">Features</h2>"#));
        assert!(
            rendered
                .html
                .contains(r#"<h2 id="features-2">Features</h2>"#)
        );
        assert!(rendered.html.contains("<del>strikethrough</del>"));
        assert!(rendered.html.contains("<table>"));
        assert!(rendered.html.contains(r#"type="checkbox""#));
        assert!(
            rendered
                .html
                .contains(r#"<pre><code class="language-rust">"#)
        );
        assert!(
            rendered.html.contains("println!(&quot;hello")
                || rendered.html.contains("&lt;world&gt;")
        );
        assert_eq!(rendered.toc.len(), 3);
        assert_eq!(rendered.toc[0].id, "welcome");
        assert_eq!(rendered.toc[1].id, "features");
        assert_eq!(rendered.toc[2].id, "features-2");
        assert!(rendered.word_count >= 15);
        assert_eq!(rendered.reading_time_minutes, 1);
    }

    #[test]
    fn escapes_raw_html_and_javascript_links_by_default() {
        let md = "Hello <script>alert(1)</script> [click](javascript:alert(1))";
        let safe = render_markdown(md, &RenderOptions::default());
        assert!(!safe.html.contains("<script>"));
        assert!(safe.html.contains("&lt;script&gt;"));
        assert!(!safe.html.contains("javascript:"));

        let raw = render_markdown(md, &RenderOptions::default().allow_raw_html(true));
        assert!(raw.html.contains("<script>alert(1)</script>"));
    }

    #[test]
    fn supports_explicit_excerpt_marker() {
        let md = "Intro line.\n\n<!-- more -->\n\nRest of post.";
        let rendered = render_markdown(md, &RenderOptions::default());
        assert_eq!(rendered.excerpt, "Intro line.");
        assert!(!rendered.html.contains("<!-- more -->"));
    }
}
