//! Download the helper matching this gateway's release. The gateway authenticates
//! the existing Sigstore manifest before transmitting any executable to Windows.

use std::time::Duration;

use crate::{access::AccessError, release};

const MAX_EXE: usize = 8 << 20;
const MAX_MANIFEST: usize = 64 << 10;
const MAX_BUNDLE: usize = 256 << 10;

pub fn asset(arch: &str) -> Option<&'static str> {
    match arch.to_ascii_lowercase().as_str() {
        "amd64" | "x86_64" => Some("lan-c0d3r-session-windows-amd64.exe"),
        "arm64" | "aarch64" => Some("lan-c0d3r-session-windows-arm64.exe"),
        _ => None,
    }
}

fn failed(message: impl Into<String>) -> AccessError {
    AccessError::Remote(message.into())
}

fn allowed_redirect(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && matches!(
            url.host_str(),
            Some(
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            )
        )
}

async fn get(client: &reqwest::Client, name: &str, max: usize) -> Result<Vec<u8>, AccessError> {
    // All three names and the canonical release version are selected by code,
    // never taken from the browser or a remote machine.
    let mut response = client
        .get(format!(
            "https://github.com/jgermade/lan-c0d3r/releases/download/v{}/{name}",
            crate::VERSION
        ))
        .send()
        .await
        .map_err(|_| failed("Could not download the Windows helper release from GitHub."))?;
    if !response.status().is_success() {
        return Err(failed(format!(
            "v{} does not provide a downloadable {name} (HTTP {}). Use a release that includes the Windows helper.",
            crate::VERSION,
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|len| len > max as u64)
    {
        return Err(failed("Windows helper release asset is too large."));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| failed("Incomplete release download."))?
    {
        if chunk.len() > max - bytes.len() {
            return Err(failed("Windows helper release asset is too large."));
        }
        bytes.extend(chunk);
    }
    Ok(bytes)
}

pub async fn verified_payload(arch: &str) -> Result<Vec<u8>, AccessError> {
    let name = asset(arch).ok_or_else(|| {
        AccessError::Unsupported("The Windows helper is available for x64 and ARM64 only.".into())
    })?;
    crate::tunnel::https::install_crypto_provider();
    let client = reqwest::Client::builder()
        .https_only(true)
        .no_proxy()
        .timeout(Duration::from_secs(60))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 4 || !allowed_redirect(attempt.url()) {
                attempt.error("untrusted release redirect")
            } else {
                attempt.follow()
            }
        }))
        .user_agent(concat!("lan-c0d3r/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| failed("Could not create the release download client."))?;
    let manifest = String::from_utf8(get(&client, "SHA256SUMS", MAX_MANIFEST).await?)
        .map_err(|_| failed("Invalid release manifest."))?;
    let bundle = String::from_utf8(get(&client, "SHA256SUMS.sigstore.json", MAX_BUNDLE).await?)
        .map_err(|_| failed("Invalid release attestation."))?;
    // Sigstore verification is CPU-bound on the Pi and errors need not cross a
    // thread boundary: no remote operation is attempted if verification fails.
    let expected = tokio::task::spawn_blocking(move || {
        release::check_manifest(&manifest, &bundle, crate::VERSION)
            .and_then(|_| release::asset_digest(&manifest, name))
            .map_err(|_| failed("Windows helper release signature or manifest verification failed. Nothing was installed."))
    }).await.map_err(|_| failed("Could not verify the Windows helper release."))??;
    let bytes = get(&client, name, MAX_EXE).await?;
    if bytes.is_empty() || !release::digest_matches(&bytes, &expected) {
        return Err(failed(
            "Windows helper checksum mismatch. Nothing was installed.",
        ));
    }
    // A fixed 64-byte ASCII digest followed by raw, bounded binary data.
    // The Windows-side installer checks these bytes again before publishing.
    let mut payload = expected.into_bytes();
    payload.extend(bytes);
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_architectures_and_https_release_redirects() {
        assert_eq!(asset("AMD64"), Some("lan-c0d3r-session-windows-amd64.exe"));
        assert_eq!(asset("ARM64"), Some("lan-c0d3r-session-windows-arm64.exe"));
        assert_eq!(asset("x86"), None);
        assert_eq!(asset("../other"), None);
        for good in [
            "https://github.com/x",
            "https://release-assets.githubusercontent.com/x",
        ] {
            assert!(allowed_redirect(&reqwest::Url::parse(good).unwrap()));
        }
        for bad in [
            "http://github.com/x",
            "https://evil.example/x",
            "https://github.com.evil.example/x",
            "https://github.com:123/x",
        ] {
            assert!(!allowed_redirect(&reqwest::Url::parse(bad).unwrap()));
        }
    }
}
