//! Public anonymous GitHub Releases feed parser & freshness policy for `oarasaiah/gnOSis` (§10, ADR-0006 2026-12-24 Addendum).
//! Independent on-device Ed25519 signature verification is ALWAYS enforced after download.

use serde::{Deserialize, Serialize};

use crate::{SignedManifest, TrustedKeyring, UpdateChannel};

pub const DEFAULT_GITHUB_RELEASES_URL: &str =
    "https://api.github.com/repos/oarasaiah/gnOSis/releases";
pub const DEFAULT_FRESHNESS_SECS: u64 = 6 * 3600; // 6-hour coalesced check window (§10)

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GithubReleaseEntry {
    pub tag_name: String,
    pub prerelease: bool,
    pub draft: bool,
    pub assets: Vec<GithubReleaseAsset>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectedReleaseCandidate {
    pub tag_name: String,
    pub manifest_url: String,
    pub payload_url: String,
    pub payload_size: u64,
}

/// Checks whether a background update check is due given the 6-hour freshness window.
pub fn is_check_due(last_check_unix: Option<u64>, now_unix: u64, freshness_secs: u64) -> bool {
    match last_check_unix {
        None => true,
        Some(prev) => now_unix.saturating_sub(prev) >= freshness_secs,
    }
}

/// Selects the newest eligible non-draft GitHub release matching `channel` and `arch` (e.g. `aarch64`),
/// explicitly enumerating prereleases for `UpdateChannel::Alpha` / `Experimental` (§10).
pub fn select_release_candidate(
    releases_json: &str,
    channel: UpdateChannel,
    arch: &str,
    quarantined_tags: &[String],
) -> Result<Option<SelectedReleaseCandidate>, String> {
    let entries: Vec<GithubReleaseEntry> =
        serde_json::from_str(releases_json).map_err(|e| format!("parse GitHub releases JSON: {e}"))?;
    let want_manifest = format!("gnosis-{arch}.manifest.json");
    let want_payload = format!("ultrax-launcher-{arch}");

    for rel in entries {
        if rel.draft {
            continue;
        }
        if quarantined_tags.iter().any(|q| q == &rel.tag_name) {
            continue;
        }
        let channel_ok = match channel {
            UpdateChannel::Stable => !rel.prerelease,
            UpdateChannel::Alpha | UpdateChannel::Experimental => true,
        };
        if !channel_ok {
            continue;
        }
        let manifest_asset = rel.assets.iter().find(|a| a.name == want_manifest);
        let payload_asset = rel.assets.iter().find(|a| a.name == want_payload);
        if let (Some(m), Some(p)) = (manifest_asset, payload_asset) {
            return Ok(Some(SelectedReleaseCandidate {
                tag_name: rel.tag_name,
                manifest_url: m.browser_download_url.clone(),
                payload_url: p.browser_download_url.clone(),
                payload_size: p.size,
            }));
        }
    }
    Ok(None)
}

/// Verifies an offline signed bundle (manifest JSON + payload bytes) without any network access (§10).
pub fn verify_offline_bundle(
    manifest_json: &[u8],
    payload: &[u8],
    keyring: &TrustedKeyring,
) -> Result<SignedManifest, String> {
    let signed: SignedManifest =
        serde_json::from_slice(manifest_json).map_err(|e| format!("parse offline manifest: {e}"))?;
    keyring.verify(&signed)?;
    let actual_sha = crate::sha256_hex(payload);
    if actual_sha != signed.manifest.artifact_sha256 {
        return Err(format!(
            "offline bundle SHA-256 mismatch: expected {}, got {actual_sha}",
            signed.manifest.artifact_sha256
        ));
    }
    Ok(signed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_feed_selects_alpha_prerelease_and_skips_quarantined_or_draft() {
        let json = r#"[
          {"tag_name":"v0.2.0-draft","prerelease":true,"draft":true,"assets":[
            {"name":"gnosis-aarch64.manifest.json","browser_download_url":"https://example.test/d.json","size":512},
            {"name":"ultrax-launcher-aarch64","browser_download_url":"https://example.test/d.bin","size":1000}
          ]},
          {"tag_name":"v0.2.0-alpha.2","prerelease":true,"draft":false,"assets":[
            {"name":"gnosis-aarch64.manifest.json","browser_download_url":"https://example.test/a2.json","size":512},
            {"name":"ultrax-launcher-aarch64","browser_download_url":"https://example.test/a2.bin","size":2000}
          ]},
          {"tag_name":"v0.2.0-alpha.1","prerelease":true,"draft":false,"assets":[
            {"name":"gnosis-aarch64.manifest.json","browser_download_url":"https://example.test/a1.json","size":512},
            {"name":"ultrax-launcher-aarch64","browser_download_url":"https://example.test/a1.bin","size":1900}
          ]}
        ]"#;

        // Alpha picks a2
        let c = select_release_candidate(json, UpdateChannel::Alpha, "aarch64", &[])
            .unwrap()
            .unwrap();
        assert_eq!(c.tag_name, "v0.2.0-alpha.2");

        // Quarantine a2 -> skips to a1
        let c2 = select_release_candidate(
            json,
            UpdateChannel::Alpha,
            "aarch64",
            &["v0.2.0-alpha.2".to_string()],
        )
        .unwrap()
        .unwrap();
        assert_eq!(c2.tag_name, "v0.2.0-alpha.1");

        // Stable skips prereleases
        let c_stable = select_release_candidate(json, UpdateChannel::Stable, "aarch64", &[]).unwrap();
        assert!(c_stable.is_none());

        // 6-hour freshness window
        assert!(is_check_due(None, 1000, DEFAULT_FRESHNESS_SECS));
        assert!(!is_check_due(Some(1000), 1000 + 3600, DEFAULT_FRESHNESS_SECS));
        assert!(is_check_due(Some(1000), 1000 + DEFAULT_FRESHNESS_SECS, DEFAULT_FRESHNESS_SECS));
    }
}
