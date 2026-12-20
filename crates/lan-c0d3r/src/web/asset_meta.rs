//! Facts about embedded files that `build.rs` decides at build time.
//!
//! This file is compiled twice: as a module of the library (so it is tested)
//! and, through `#[path]`, into `build.rs`. Keep it free of crate imports.

/// Files smaller than this are not worth compressing.
pub const MIN_COMPRESS_LEN: usize = 256;

/// The `Content-Type` for a file, from its extension.
pub fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit_once('.').map(|(_, ext)| ext).unwrap_or("");
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "ttf" => "font/ttf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// Whether compressing a file of this type can help. Images other than SVG,
/// and fonts, are compressed already.
pub fn is_compressible(content_type: &str) -> bool {
    content_type.starts_with("text/")
        || content_type.starts_with("image/svg+xml")
        || content_type.starts_with("image/x-icon")
        || content_type.starts_with("application/json")
        || content_type.starts_with("application/manifest+json")
        || content_type.starts_with("application/xml")
        || content_type.starts_with("application/wasm")
}

/// Whether a compressed variant is worth keeping: it must save at least 10%.
pub fn keep_variant(original_len: usize, compressed_len: usize) -> bool {
    compressed_len.saturating_mul(10) <= original_len.saturating_mul(9)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types_by_extension() {
        assert_eq!(content_type("/index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type("/assets/index-ab12.js"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type("/assets/app-ab12.CSS"),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type("/favicon.svg"), "image/svg+xml");
        assert_eq!(content_type("/codicon.ttf"), "font/ttf");
        assert_eq!(content_type("/font.woff2"), "font/woff2");
        assert_eq!(content_type("/LICENSE"), "application/octet-stream");
        assert_eq!(
            content_type("/archive.tar.unknown"),
            "application/octet-stream"
        );
    }

    #[test]
    fn only_text_like_types_are_compressed() {
        assert!(is_compressible("text/html; charset=utf-8"));
        assert!(is_compressible("text/javascript; charset=utf-8"));
        assert!(is_compressible("image/svg+xml"));
        assert!(is_compressible("application/json"));
        assert!(!is_compressible("image/png"));
        assert!(!is_compressible("font/woff2"));
        assert!(!is_compressible("application/octet-stream"));
    }

    #[test]
    fn variants_must_save_ten_percent() {
        assert!(keep_variant(1000, 900));
        assert!(!keep_variant(1000, 901));
        assert!(!keep_variant(1000, 1200));
    }
}
