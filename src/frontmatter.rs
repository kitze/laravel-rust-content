use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Number, Value};
use yaml_rust2::Yaml;
use yaml_rust2::parser::{Event, Parser};
use yaml_rust2::scanner::TScalarStyle;

use crate::error::ContentError;

const MAX_FRONTMATTER_BYTES: usize = 128 * 1024;
const MAX_YAML_DEPTH: usize = 32;
const MAX_YAML_NODES: usize = 10_000;

/// Parsed YAML frontmatter metadata for a content document (blog post, changelog entry, doc page).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Frontmatter {
    /// Human-readable document title.
    pub title: String,
    /// Canonical URL slug (explicitly set in frontmatter or derived from the source filename).
    pub slug: String,
    /// Optional short summary / meta description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Publication date string (e.g. `"2025-04-08"` or RFC 3339 `"2025-04-08T12:00:00Z"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// Optional last-updated date string (ISO-8601 / RFC 3339).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    /// Optional author display name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// Categorization tags (deduplicated, trimmed).
    #[serde(default)]
    pub tags: Vec<String>,
    /// Whether the document is an unpublished draft (`true` if `draft: true` or `published: false`).
    #[serde(default)]
    pub draft: bool,
    /// Optional hero / OpenGraph cover image URL or path (also accepts `image` alias in YAML).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<String>,
    /// Optional single category (e.g. `"engineering"`, `"changelog"`, `"guides"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Any additional YAML frontmatter keys not covered by standard fields.
    #[serde(default = "empty_json_object")]
    pub extra: Value,
}

fn empty_json_object() -> Value {
    Value::Object(Map::new())
}

/// Result of splitting a raw Markdown file into optional YAML frontmatter text and Markdown body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SplitDocument<'a> {
    pub frontmatter_yaml: Option<&'a str>,
    pub body: &'a str,
}

/// Splits optional leading YAML frontmatter delimited by `---` lines from the Markdown body.
///
/// Handles UTF-8 BOM and both LF (`\n`) and CRLF (`\r\n`) line endings.
pub fn split_frontmatter<'a>(
    source_name: &str,
    raw: &'a str,
) -> Result<SplitDocument<'a>, ContentError> {
    let input = raw.strip_prefix('\u{FEFF}').unwrap_or(raw);

    let after_open = if let Some(rest) = input.strip_prefix("---\n") {
        rest
    } else if let Some(rest) = input.strip_prefix("---\r\n") {
        rest
    } else if input.trim_end_matches(['\r', '\n']) == "---" {
        return Err(ContentError::UnclosedFrontmatter {
            source_name: source_name.to_owned(),
        });
    } else {
        return Ok(SplitDocument {
            frontmatter_yaml: None,
            body: input,
        });
    };

    // Scan line-by-line for a closing `---` or `...` delimiter line.
    let mut offset = 0usize;
    for segment in after_open.split_inclusive('\n') {
        let line = segment.trim_end_matches(['\r', '\n']);
        if line == "---" || line == "..." {
            let yaml = &after_open[..offset];
            let body = &after_open[offset + segment.len()..];
            return Ok(SplitDocument {
                frontmatter_yaml: Some(yaml),
                body,
            });
        }
        offset += segment.len();
    }

    // Handle closing delimiter on the final line without trailing newline.
    let tail = after_open[offset..].trim_end_matches(['\r', '\n']);
    if tail == "---" || tail == "..." {
        return Ok(SplitDocument {
            frontmatter_yaml: Some(&after_open[..offset]),
            body: "",
        });
    }

    Err(ContentError::UnclosedFrontmatter {
        source_name: source_name.to_owned(),
    })
}

/// Parses a YAML frontmatter block into a structured [`Frontmatter`].
///
/// Recognizes standard fields (`title`, `slug`, `description`, `date`, `updated`, `author`,
/// `tags`, `draft`, `cover`, `category`), supports common ZTS/blog aliases (`published` →
/// `!draft`, `image` → `cover`, `updatedAt` / `updated_at` → `updated`), and stores all
/// remaining keys in `extra` as a `serde_json::Value::Object`.
pub fn parse_frontmatter(
    source_name: &str,
    yaml_str: &str,
    default_slug: Option<&str>,
    require_title: bool,
) -> Result<Frontmatter, ContentError> {
    if yaml_str.len() > MAX_FRONTMATTER_BYTES {
        return Err(ContentError::InvalidFrontmatter {
            source_name: source_name.to_owned(),
            message: format!(
                "frontmatter size {} bytes exceeds maximum of {MAX_FRONTMATTER_BYTES} bytes",
                yaml_str.len()
            ),
        });
    }

    let doc = parse_yaml_bounded(source_name, yaml_str)?;
    let map = match doc {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map,
        Some(other) => {
            return Err(ContentError::InvalidFrontmatter {
                source_name: source_name.to_owned(),
                message: format!(
                    "expected YAML mapping at top level, found {}",
                    json_type_name(&other)
                ),
            });
        }
    };

    frontmatter_from_map(source_name, map, default_slug, require_title)
}

fn frontmatter_from_map(
    source_name: &str,
    mut map: Map<String, Value>,
    default_slug: Option<&str>,
    require_title: bool,
) -> Result<Frontmatter, ContentError> {
    let title = take_optional_string(&mut map, "title").unwrap_or_default();
    if require_title && title.is_empty() {
        return Err(ContentError::MissingField {
            source_name: source_name.to_owned(),
            field: "title".to_owned(),
        });
    }

    let raw_slug = take_optional_string(&mut map, "slug")
        .or_else(|| default_slug.map(ToOwned::to_owned))
        .unwrap_or_else(|| derive_slug_from_source(source_name));
    let slug = validate_slug(source_name, &raw_slug)?;

    let description = take_optional_string(&mut map, "description");
    let date = take_optional_string(&mut map, "date");
    let updated = take_optional_string(&mut map, "updated")
        .or_else(|| take_optional_string(&mut map, "updatedAt"))
        .or_else(|| take_optional_string(&mut map, "updated_at"));

    // Support string author or `{ name: "..." }` object (preserving full object in `extra`).
    let author = match map.remove("author") {
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(Value::Object(obj)) => {
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            map.insert("author".to_owned(), Value::Object(obj));
            name
        }
        Some(Value::Null) | None => None,
        Some(other) => {
            let text = scalar_to_string(&other);
            map.insert("author".to_owned(), other);
            text
        }
    };

    let tags = take_tags(&mut map);

    // `draft` wins when explicitly present; otherwise `published: false` marks the doc as draft.
    let explicit_draft = map.remove("draft").and_then(value_as_bool);
    let explicit_published = map.remove("published").and_then(value_as_bool);
    let draft = match (explicit_draft, explicit_published) {
        (Some(d), _) => d,
        (None, Some(published)) => !published,
        (None, None) => false,
    };

    // Accept `cover` or `image` alias (preserving `image` in extra only if `cover` was also set).
    let cover = match take_optional_string(&mut map, "cover") {
        Some(c) => Some(c),
        None => take_optional_string(&mut map, "image"),
    };

    let category = take_optional_string(&mut map, "category");

    Ok(Frontmatter {
        title,
        slug,
        description,
        date,
        updated,
        author,
        tags,
        draft,
        cover,
        category,
        extra: Value::Object(map),
    })
}

fn take_optional_string(map: &mut Map<String, Value>, key: &str) -> Option<String> {
    let val = map.remove(key)?;
    scalar_to_string(&val)
}

fn scalar_to_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn value_as_bool(val: Value) -> Option<bool> {
    match val {
        Value::Bool(b) => Some(b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "1" => Some(true),
            "false" | "no" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

fn take_tags(map: &mut Map<String, Value>) -> Vec<String> {
    let mut tags = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    match map.remove("tags") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(tag) = scalar_to_string(&item)
                    && seen.insert(tag.to_ascii_lowercase())
                {
                    tags.push(tag);
                }
            }
        }
        Some(Value::String(csv)) => {
            for part in csv.split(',') {
                let tag = part.trim();
                if !tag.is_empty() && seen.insert(tag.to_ascii_lowercase()) {
                    tags.push(tag.to_owned());
                }
            }
        }
        _ => {}
    }
    tags
}

enum YamlFrame {
    Seq(Vec<Value>),
    Map {
        map: Map<String, Value>,
        pending_key: Option<String>,
    },
}

/// Iteratively parses the first YAML document into a `serde_json::Value` while enforcing strict
/// depth, node-count, and no-alias limits (preventing billion-laughs OOM and stack overflows).
fn parse_yaml_bounded(source_name: &str, yaml_str: &str) -> Result<Option<Value>, ContentError> {
    let mut parser = Parser::new_from_str(yaml_str);
    let mut stack: Vec<YamlFrame> = Vec::new();
    let mut root: Option<Value> = None;
    let mut nodes: usize = 0;

    let invalid = |msg: String| ContentError::InvalidFrontmatter {
        source_name: source_name.to_owned(),
        message: msg,
    };

    loop {
        let (event, _) = parser
            .next_token()
            .map_err(|err| invalid(err.to_string()))?;

        match event {
            Event::Nothing | Event::StreamStart | Event::DocumentStart => {}
            Event::StreamEnd | Event::DocumentEnd => break,
            Event::Alias(_) => {
                return Err(invalid(
                    "YAML aliases are not permitted in frontmatter".to_owned(),
                ));
            }
            Event::SequenceStart(_, _) => {
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return Err(invalid(format!(
                        "YAML frontmatter exceeds maximum of {MAX_YAML_NODES} nodes"
                    )));
                }
                if stack.len() >= MAX_YAML_DEPTH {
                    return Err(invalid(format!(
                        "YAML frontmatter exceeds maximum nesting depth of {MAX_YAML_DEPTH}"
                    )));
                }
                stack.push(YamlFrame::Seq(Vec::new()));
            }
            Event::SequenceEnd => {
                let Some(YamlFrame::Seq(items)) = stack.pop() else {
                    return Err(invalid("unbalanced YAML sequence".to_owned()));
                };
                insert_bounded_value(source_name, &mut stack, &mut root, Value::Array(items))?;
            }
            Event::MappingStart(_, _) => {
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return Err(invalid(format!(
                        "YAML frontmatter exceeds maximum of {MAX_YAML_NODES} nodes"
                    )));
                }
                if stack.len() >= MAX_YAML_DEPTH {
                    return Err(invalid(format!(
                        "YAML frontmatter exceeds maximum nesting depth of {MAX_YAML_DEPTH}"
                    )));
                }
                stack.push(YamlFrame::Map {
                    map: Map::new(),
                    pending_key: None,
                });
            }
            Event::MappingEnd => {
                let Some(YamlFrame::Map { map, pending_key }) = stack.pop() else {
                    return Err(invalid("unbalanced YAML mapping".to_owned()));
                };
                if pending_key.is_some() {
                    return Err(invalid("incomplete YAML mapping entry".to_owned()));
                }
                insert_bounded_value(source_name, &mut stack, &mut root, Value::Object(map))?;
            }
            Event::Scalar(val, style, _, tag) => {
                nodes += 1;
                if nodes > MAX_YAML_NODES {
                    return Err(invalid(format!(
                        "YAML frontmatter exceeds maximum of {MAX_YAML_NODES} nodes"
                    )));
                }
                let json_val = yaml_scalar_to_json(val, style, tag);
                insert_bounded_value(source_name, &mut stack, &mut root, json_val)?;
            }
        }
    }

    Ok(root)
}

fn insert_bounded_value(
    source_name: &str,
    stack: &mut [YamlFrame],
    root: &mut Option<Value>,
    value: Value,
) -> Result<(), ContentError> {
    match stack.last_mut() {
        None => {
            *root = Some(value);
            Ok(())
        }
        Some(YamlFrame::Seq(items)) => {
            items.push(value);
            Ok(())
        }
        Some(YamlFrame::Map { map, pending_key }) => {
            if let Some(key) = pending_key.take() {
                if map.insert(key.clone(), value).is_some() {
                    return Err(ContentError::InvalidFrontmatter {
                        source_name: source_name.to_owned(),
                        message: format!("duplicate key '{key}' in YAML mapping"),
                    });
                }
            } else {
                *pending_key = Some(json_value_to_key(value));
            }
            Ok(())
        }
    }
}

fn json_value_to_key(value: Value) -> String {
    match value {
        Value::String(s) => s,
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        Value::Null => "null".to_owned(),
        other => other.to_string(),
    }
}

fn yaml_scalar_to_json(
    val: String,
    style: TScalarStyle,
    tag: Option<yaml_rust2::parser::Tag>,
) -> Value {
    if style != TScalarStyle::Plain {
        return Value::String(val);
    }
    if let Some(tag) = tag {
        if tag.handle == "tag:yaml.org,2002:" {
            return match tag.suffix.as_str() {
                "bool" => match val.as_str() {
                    "true" | "True" | "TRUE" => Value::Bool(true),
                    "false" | "False" | "FALSE" => Value::Bool(false),
                    _ => Value::Null,
                },
                "int" => val
                    .parse::<i64>()
                    .map(|i| Value::Number(Number::from(i)))
                    .unwrap_or(Value::Null),
                "float" => val
                    .parse::<f64>()
                    .ok()
                    .and_then(Number::from_f64)
                    .map(Value::Number)
                    .unwrap_or(Value::Null),
                "null" => Value::Null,
                _ => Value::String(val),
            };
        }
        return Value::String(val);
    }

    match Yaml::from_str(&val) {
        Yaml::Null | Yaml::BadValue => Value::Null,
        Yaml::Boolean(b) => Value::Bool(b),
        Yaml::Integer(i) => Value::Number(Number::from(i)),
        Yaml::Real(raw) => raw
            .parse::<f64>()
            .ok()
            .and_then(Number::from_f64)
            .map(Value::Number)
            .unwrap_or(Value::String(raw)),
        Yaml::String(s) => Value::String(s),
        _ => Value::String(val),
    }
}

fn json_type_name(val: &Value) -> &'static str {
    match val {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Derives a clean URL slug from a relative file path (e.g. `"posts/hello-world.mdx"` → `"posts/hello-world"`,
/// `"hello-world.md"` → `"hello-world"`).
#[must_use]
pub fn derive_slug_from_source(source_name: &str) -> String {
    let normalized = source_name.trim().replace('\\', "/");
    let stripped = normalized
        .trim_start_matches("./")
        .trim_start_matches('/')
        .trim_end_matches('/');

    let without_ext = match stripped.rsplit_once('.') {
        Some((stem, ext))
            if ["md", "mdx", "markdown"]
                .iter()
                .any(|supported| ext.eq_ignore_ascii_case(supported)) =>
        {
            stem
        }
        _ => stripped,
    };

    let segments: Vec<String> = without_ext
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != "." && *seg != "..")
        .map(slugify)
        .filter(|seg| !seg.is_empty())
        .collect();

    segments.join("/")
}

/// Validates a slug, rejecting empty slugs, traversal (`..`), control characters, and query/fragment syntax.
pub fn validate_slug(source_name: &str, raw: &str) -> Result<String, ContentError> {
    let trimmed = raw.trim().trim_matches('/');
    if trimmed.is_empty() {
        return Err(ContentError::InvalidSlug {
            source_name: source_name.to_owned(),
            slug: raw.to_owned(),
            reason: "slug must not be empty".to_owned(),
        });
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#' | '\\' | '%'))
    {
        return Err(ContentError::InvalidSlug {
            source_name: source_name.to_owned(),
            slug: raw.to_owned(),
            reason: "slug must not contain whitespace, control chars, '?', '#', '\\', or '%'"
                .to_owned(),
        });
    }
    for segment in trimmed.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(ContentError::InvalidSlug {
                source_name: source_name.to_owned(),
                slug: raw.to_owned(),
                reason: "slug must not contain empty or relative path segments".to_owned(),
            });
        }
    }
    Ok(trimmed.to_owned())
}

/// Converts arbitrary text into a lowercase URL/anchor-safe kebab-case slug.
///
/// Preserves Unicode letters/digits while collapsing punctuation and whitespace into single `-`
/// separators (GitHub-style heading anchor slugification).
#[must_use]
pub fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_dash = false;

    for ch in input.chars() {
        if ch.is_alphanumeric() {
            for lower in ch.to_lowercase() {
                out.push(lower);
            }
            last_dash = false;
        } else if (ch == '-' || ch == '_' || ch.is_whitespace() || ch == '/')
            && !last_dash
            && !out.is_empty()
        {
            out.push('-');
            last_dash = true;
        }
    }

    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_frontmatter_lf_crlf_and_bom() {
        let raw = "\u{FEFF}---\r\ntitle: Hello\r\n---\r\nBody text";
        let split = split_frontmatter("hello.md", raw).unwrap();
        assert_eq!(split.frontmatter_yaml, Some("title: Hello\r\n"));
        assert_eq!(split.body, "Body text");

        let no_fm = split_frontmatter("plain.md", "# Plain\n\nHi").unwrap();
        assert_eq!(no_fm.frontmatter_yaml, None);
        assert_eq!(no_fm.body, "# Plain\n\nHi");

        let unclosed = split_frontmatter("bad.md", "---\ntitle: Oops\n");
        assert!(matches!(
            unclosed,
            Err(ContentError::UnclosedFrontmatter { .. })
        ));
    }

    #[test]
    fn parses_standard_fields_aliases_and_extra() {
        let yaml = r#"
title: Hello World
date: 2025-04-08
description: First post
published: false
tags: ["Rust", "Laravel", "rust"]
image: https://example.com/hero.png
category: engineering
featured: true
readingOrder: 3
"#;
        let fm = parse_frontmatter("hello-world.mdx", yaml, None, true).unwrap();
        assert_eq!(fm.title, "Hello World");
        assert_eq!(fm.slug, "hello-world");
        assert_eq!(fm.date.as_deref(), Some("2025-04-08"));
        assert_eq!(fm.description.as_deref(), Some("First post"));
        assert!(fm.draft);
        assert_eq!(fm.tags, vec!["Rust", "Laravel"]);
        assert_eq!(fm.cover.as_deref(), Some("https://example.com/hero.png"));
        assert_eq!(fm.category.as_deref(), Some("engineering"));
        assert_eq!(fm.extra["featured"], Value::Bool(true));
        assert_eq!(fm.extra["readingOrder"], Value::from(3));
    }

    #[test]
    fn slugifies_headings_and_rejects_traversal_slugs() {
        assert_eq!(
            slugify("Real-World Applications (2026)!"),
            "real-world-applications-2026"
        );
        assert_eq!(slugify("  C++ & Rust  "), "c-rust");
        assert_eq!(
            derive_slug_from_source("docs/Getting Started.mdx"),
            "docs/getting-started"
        );
        assert!(validate_slug("a.md", "../etc/passwd").is_err());
        assert!(validate_slug("a.md", "foo?bar").is_err());
    }
}
