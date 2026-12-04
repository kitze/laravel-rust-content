use std::path::PathBuf;

use thiserror::Error;

/// Errors returned while loading, parsing, querying, or generating feeds from content documents.
#[derive(Debug, Error)]
pub enum ContentError {
    /// Frontmatter starts with `---` but has no matching closing delimiter.
    #[error("unclosed YAML frontmatter delimiter in '{source_name}'")]
    UnclosedFrontmatter { source_name: String },

    /// YAML frontmatter could not be parsed or was not a mapping.
    #[error("invalid YAML frontmatter in '{source_name}': {message}")]
    InvalidFrontmatter {
        source_name: String,
        message: String,
    },

    /// Required field is missing or empty.
    #[error("missing or empty required field '{field}' in '{source_name}'")]
    MissingField { source_name: String, field: String },

    /// Slug is invalid (empty, contains traversal segments, or control chars).
    #[error("invalid slug '{slug}' in '{source_name}': {reason}")]
    InvalidSlug {
        source_name: String,
        slug: String,
        reason: String,
    },

    /// Two documents resolved to the same slug inside a collection.
    #[error("duplicate content slug '{slug}'")]
    DuplicateSlug { slug: String },

    /// Filesystem I/O failure when loading content from disk.
    #[error("failed to read content path '{}': {source}", path.display())]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    /// Symlink or file path escaped the configured content root directory.
    #[error("refused to load path escaping content root: '{}'", path.display())]
    PathEscape { path: PathBuf },

    /// Invalid URL or feed configuration.
    #[error("invalid feed or site configuration: {0}")]
    InvalidConfig(String),
}
