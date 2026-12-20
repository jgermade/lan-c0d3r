//! Offline verification by the installed gateway, before unpacking an update.
use sha2::{Digest, Sha256};
use sigstore_verify::{
    VerificationPolicy,
    trust_root::{SIGSTORE_PRODUCTION_TRUSTED_ROOT, TrustedRoot},
    types::{Bundle, Sha256Hash, SignatureContent},
    verify,
};
use std::error::Error;

const WORKFLOW: &str =
    "https://github.com/jgermade/lan-c0d3r/.github/workflows/release.yml@refs/heads/main";
const ISSUER: &str = "https://token.actions.githubusercontent.com";
type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn authenticate(digest: Sha256Hash, bundle: &Bundle) -> Result<()> {
    // Public GitHub repositories use the public Sigstore instance. Never
    // take trust anchors from the downloaded release.
    let root = TrustedRoot::from_json(SIGSTORE_PRODUCTION_TRUSTED_ROOT)?;
    let policy = VerificationPolicy::new(WORKFLOW, ISSUER);
    let result = verify(digest, bundle, &policy, &root)?;
    let claims = &result.certificate().ok_or("missing certificate")?.ci_claims;
    if claims.source_repository_identifier.as_deref() != Some("1499819999")
        || claims.source_repository_owner_identifier.as_deref() != Some("2305833")
        || claims.source_repository_ref.as_deref() != Some("refs/heads/main")
        || claims.runner_environment.as_deref() != Some("github-hosted")
        || claims.build_trigger.as_deref() != Some("workflow_dispatch")
    {
        return Err("unexpected release workflow origin".into());
    }
    let SignatureContent::DsseEnvelope(envelope) = &bundle.content else {
        return Err("expected a GitHub build attestation".into());
    };
    let statement: serde_json::Value = serde_json::from_slice(envelope.payload.as_bytes())?;
    if envelope.payload_type != "application/vnd.in-toto+json"
        || statement["_type"] != "https://in-toto.io/Statement/v1"
        || statement["predicateType"] != "https://slsa.dev/provenance/v1"
    {
        return Err("unexpected attestation type".into());
    }
    Ok(())
}

fn check_version(sums: &str, version: &str) -> Result<()> {
    // The workflow runs on main, so its certificate alone cannot bind a tag.
    let expected = Sha256Hash::new(Sha256::digest(format!("{version}\n")).into()).to_hex();
    let mut versions = sums.lines().filter_map(|s| s.strip_suffix("  VERSION"));
    if versions.next() != Some(expected.as_str()) || versions.next().is_some() {
        return Err("manifest does not match the requested version".into());
    }
    Ok(())
}

pub fn check(version: &str) -> Result<()> {
    let sums = std::fs::read_to_string("SHA256SUMS")?;
    let bundle = Bundle::from_json(&std::fs::read_to_string("SHA256SUMS.sigstore.json")?)?;
    authenticate(
        Sha256Hash::new(Sha256::digest(sums.as_bytes()).into()),
        &bundle,
    )?;
    check_version(&sums, version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_release_and_wrong_digest() {
        // Public GitHub attestation and digest of v0.0.8's amd64 archive.
        let bundle =
            Bundle::from_json(include_str!("../tests/fixtures/v0.0.8.sigstore.json")).unwrap();
        let digest = Sha256Hash::from_hex(
            "59f341cd4563ef079ba81d4142fb3731661593aa8be4d82c18ad85f7ed19f10e",
        )
        .unwrap();
        authenticate(digest, &bundle).unwrap();
        assert!(authenticate(Sha256Hash::from_hex(&"00".repeat(32)).unwrap(), &bundle).is_err());
    }

    #[test]
    fn require_one_matching_version() {
        let sums = format!(
            "{}  VERSION\n",
            Sha256Hash::new(Sha256::digest(b"1.2.3\n").into()).to_hex()
        );
        check_version(&sums, "1.2.3").unwrap();
        assert!(check_version(&sums, "1.2.4").is_err());
        assert!(check_version(&sums.repeat(2), "1.2.3").is_err());
        assert!(check_version("", "1.2.3").is_err());
    }
}
