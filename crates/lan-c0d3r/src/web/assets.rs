//! The UI build, embedded by `build.rs`.

/// One embedded file, with its precompressed variants.
#[derive(Debug)]
pub struct Asset {
    /// URL path, such as `/assets/index-ab12.js`.
    pub path: &'static str,
    pub content_type: &'static str,
    /// Strong validator: hex of the first 128 bits of the file's SHA-256,
    /// without quotes and without an encoding suffix.
    pub etag: &'static str,
    pub identity: &'static [u8],
    pub br: Option<&'static [u8]>,
    pub gzip: Option<&'static [u8]>,
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

/// A table of assets sorted by path, for lookups by binary search.
#[derive(Clone, Copy, Debug)]
pub struct Assets {
    list: &'static [Asset],
}

impl Assets {
    /// The UI build embedded in this binary.
    pub fn embedded() -> Self {
        Self::new(ASSETS)
    }

    /// Wraps a table. Panics unless its paths are sorted and unique, which
    /// `build.rs` guarantees for the embedded one.
    pub fn new(list: &'static [Asset]) -> Self {
        assert!(
            list.windows(2).all(|pair| pair[0].path < pair[1].path),
            "asset paths must be sorted and unique"
        );
        Self { list }
    }

    pub fn get(&self, path: &str) -> Option<&'static Asset> {
        self.list
            .binary_search_by(|asset| asset.path.cmp(path))
            .ok()
            .map(|index| &self.list[index])
    }

    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn asset(path: &'static str) -> Asset {
        Asset {
            path,
            content_type: "text/plain; charset=utf-8",
            etag: "00",
            identity: b"",
            br: None,
            gzip: None,
        }
    }

    static SORTED: &[Asset] = &[asset("/a"), asset("/b/c"), asset("/index.html")];
    static UNSORTED: &[Asset] = &[asset("/b"), asset("/a")];
    static DUPLICATED: &[Asset] = &[asset("/a"), asset("/a")];

    #[test]
    fn finds_assets_by_exact_path() {
        let assets = Assets::new(SORTED);
        assert_eq!(assets.get("/b/c").unwrap().path, "/b/c");
        assert!(assets.get("/b").is_none());
        assert!(assets.get("/index.htm").is_none());
    }

    #[test]
    #[should_panic(expected = "sorted and unique")]
    fn rejects_unsorted_tables() {
        Assets::new(UNSORTED);
    }

    #[test]
    #[should_panic(expected = "sorted and unique")]
    fn rejects_duplicated_paths() {
        Assets::new(DUPLICATED);
    }

    #[test]
    fn the_embedded_build_has_an_index() {
        let assets = Assets::embedded();
        let index = assets
            .get("/index.html")
            .expect("index.html is always embedded");
        assert_eq!(index.content_type, "text/html; charset=utf-8");
        assert_eq!(index.etag.len(), 32);
    }
}
