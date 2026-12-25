//! Signed release inventory and verified transport shared by updates and setup.
pub mod manifest;

use anyhow::ensure;
use fs2::FileExt as _;
use manifest::{Artifact, MAX_FEED_BYTES, Release, parse_release, verify_release, version_parts};
use sha2::{Digest as _, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{Read as _, Write as _},
    path::Path,
    time::Duration,
};
use tokio::io::AsyncWriteExt as _;

pub const RELEASE_API: &str = "https://ai.astrea.systems/api/releases/latest";
pub const LEGACY_RELEASE_API: &str = "https://axiom.stream/api/releases/latest";

fn platform_key(os: &str) -> Option<&'static str> {
    match os {
        "windows" => Some("win"),
        "macos" => Some("mac"),
        "linux" => Some("linux"),
        _ => None,
    }
}

fn require_platform(release: &Release, os: &str) -> anyhow::Result<()> {
    if let Some(platform) = release.platform.as_deref() {
        ensure!(
            Some(platform) == platform_key(os),
            "Update belongs to another platform"
        );
    }
    Ok(())
}

pub fn release_api_candidates() -> anyhow::Result<Vec<String>> {
    let runtime = match std::env::var_os("AXIOM_RELEASE_API") {
        Some(value) => Some(
            value
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("AXIOM_RELEASE_API must be valid UTF-8"))?
                .to_owned(),
        ),
        None => None,
    };
    resolve_release_api_candidates(runtime.as_deref(), option_env!("AXIOM_RELEASE_API"))
}

pub fn resolve_release_api_candidates(
    runtime_override: Option<&str>,
    compile_override: Option<&str>,
) -> anyhow::Result<Vec<String>> {
    for candidate in [runtime_override, compile_override].into_iter().flatten() {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            ensure!(
                trimmed.starts_with("https://"),
                "AXIOM_RELEASE_API must use https://"
            );
            return Ok(vec![trimmed.to_owned()]);
        }
    }
    let mut urls = Vec::new();
    if let Some(platform) = platform_key(std::env::consts::OS) {
        urls.push(format!("{RELEASE_API}/{platform}"));
    }
    // Keep the shared and frozen Bridge feeds during rollout. All responding
    // inventories must agree on ordering and immutable versions.
    urls.extend([RELEASE_API.to_owned(), LEGACY_RELEASE_API.to_owned()]);
    Ok(urls)
}

pub fn release_client() -> anyhow::Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        // Cargo gives every client the features any crate requests. Keep updates
        // on the OS resolver even if a dependency enables Hickory again.
        .no_hickory_dns()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .build()?)
}

async fn read_feed_bytes(mut response: reqwest::Response) -> anyhow::Result<Vec<u8>> {
    ensure!(
        response.status() == reqwest::StatusCode::OK,
        "Release feed is unavailable"
    );
    ensure!(
        response
            .content_length()
            .is_none_or(|n| n <= MAX_FEED_BYTES as u64),
        "Release feed is too large"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len() + chunk.len() <= MAX_FEED_BYTES,
            "Release feed is too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

pub async fn read_release(response: reqwest::Response) -> anyhow::Result<Release> {
    parse_release(&read_feed_bytes(response).await?)
}

pub async fn latest_release(trusted_keys: &str) -> anyhow::Result<Release> {
    let urls = release_api_candidates()?;
    let refs: Vec<&str> = urls.iter().map(String::as_str).collect();
    latest_release_from(&refs, trusted_keys).await
}

pub async fn latest_release_from(urls: &[&str], trusted_keys: &str) -> anyhow::Result<Release> {
    ensure!(!urls.is_empty(), "No release feed URL configured");
    let client = release_client()?;
    query_feeds(&client, urls, trusted_keys).await
}

/// All feeds failed before returning an inventory. Never use this for
/// malformed, unsigned or conflicting inventories.
#[derive(Debug)]
pub struct FeedsUnavailable {
    pub details: String,
    pub dns_failure: bool,
}

impl std::fmt::Display for FeedsUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Update servers unavailable.\n{}", self.details)
    }
}

impl std::error::Error for FeedsUnavailable {}

async fn query_feeds(
    client: &reqwest::Client,
    urls: &[&str],
    trusted_keys: &str,
) -> anyhow::Result<Release> {
    let mut best: Option<Release> = None;
    let mut failures = Vec::new();
    let mut dns_failure = false;
    for url in urls {
        let response = match client
            .get(*url)
            .timeout(Duration::from_secs(20))
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(response) => response,
            Err(error) => {
                // A configured feed URL may contain private paths or query parameters.
                let host = error
                    .url()
                    .and_then(reqwest::Url::host_str)
                    .unwrap_or("Release feed")
                    .to_owned();
                let cause = anyhow::Error::from(error.without_url());
                // Hyper wraps resolver failures in this context, independent
                // of the OS language. Only use it to tailor the retry advice.
                dns_failure |= cause
                    .chain()
                    .any(|source| source.to_string() == "dns error");
                failures.push(format!("{host}: {cause:#}"));
                continue;
            }
        };
        if response.status() != reqwest::StatusCode::OK {
            let host = response.url().host_str().unwrap_or("Release feed");
            failures.push(format!("{host}: HTTP {}", response.status()));
            continue;
        }
        // Once a host answers 200, a truncated or oversized body is invalid
        // evidence, just like a parse or signature failure.
        let release = read_release(response).await?;
        verify_release(&release, trusted_keys)?;
        require_platform(&release, std::env::consts::OS)?;
        // Either channel may lead during cutover. A reachable but conflicting
        // signed head must fail closed, regardless of which host answered first.
        if let Some(current) = &best {
            if release.sequence <= current.sequence {
                require_successor(&release, current)?;
                continue;
            }
            require_successor(current, &release)?;
        }
        best = Some(release);
    }
    best.ok_or_else(|| {
        FeedsUnavailable {
            details: failures.join("\n"),
            dns_failure,
        }
        .into()
    })
}

/// Check ordering and immutability between two already verified inventories.
pub fn require_successor(previous: &Release, release: &Release) -> anyhow::Result<()> {
    ensure!(
        release.sequence >= previous.sequence
            && version_parts(&release.version)? >= version_parts(&previous.version)?,
        "Refusing an older update feed"
    );
    if release.sequence == previous.sequence || release.version == previous.version {
        ensure!(
            serde_json::to_value(release)? == serde_json::to_value(previous)?,
            "An immutable release changed"
        );
    }
    Ok(())
}

/// Persist only verified feeds and reject signed rollbacks or changed releases.
pub fn accept_sequence(
    directory: &Path,
    release: &Release,
    trusted_keys: &str,
) -> anyhow::Result<()> {
    verify_release(release, trusted_keys)?;
    require_platform(release, std::env::consts::OS)?;
    std::fs::create_dir_all(directory)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(directory.join("feed.lock"))?;
    lock.lock_exclusive()?;
    let path = directory.join("accepted.json");
    if path.exists() {
        let previous = parse_release(&std::fs::read(&path)?)?;
        verify_release(&previous, trusted_keys)?;
        require_successor(&previous, release)?;
    }
    let mut pending = tempfile::NamedTempFile::new_in(directory)?;
    pending.write_all(&serde_json::to_vec(release)?)?;
    pending.as_file().sync_all()?;
    pending.persist(&path)?;
    Ok(())
}

pub fn verify_file(path: &Path, file: &Artifact) -> anyhow::Result<()> {
    let mut input = File::open(path)?;
    ensure!(
        input.metadata()?.is_file() && input.metadata()?.len() == file.bytes,
        "Update size mismatch"
    );
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let count = input.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
    }
    ensure!(
        hex::encode(hash.finalize()) == file.sha256,
        "Update checksum mismatch"
    );
    Ok(())
}

pub async fn download_verified(
    file: &Artifact,
    destination: &Path,
    mut progress: impl FnMut(u64, u64),
) -> anyhow::Result<()> {
    let mut response = release_client()?
        .get(&file.url)
        .timeout(Duration::from_secs(1800))
        .send()
        .await?;
    ensure!(
        response.status() == reqwest::StatusCode::OK
            && response.content_length().is_none_or(|n| n == file.bytes),
        "Update download is unavailable or changed"
    );
    let directory = destination
        .parent()
        .ok_or_else(|| anyhow::anyhow!("Missing download directory"))?
        .to_owned();
    let temp =
        tokio::task::spawn_blocking(move || tempfile::NamedTempFile::new_in(directory)).await??;
    let (file_handle, path) = temp.into_parts();
    let mut output = tokio::fs::File::from_std(file_handle);
    let mut received = 0u64;
    let mut last_percent = 101;
    while let Some(chunk) = response.chunk().await? {
        received += chunk.len() as u64;
        ensure!(received <= file.bytes, "Update exceeds expected size");
        output.write_all(&chunk).await?;
        let percent = received * 100 / file.bytes;
        if percent != last_percent {
            progress(received, file.bytes);
            last_percent = percent;
        }
    }
    output.flush().await?;
    output.sync_all().await?;
    drop(output);
    let artifact = file.clone();
    let verified = tokio::task::spawn_blocking(move || {
        verify_file(&path, &artifact)?;
        Ok::<_, anyhow::Error>(path)
    })
    .await??;
    // Publish only from the polling future. A cancelled verification worker
    // drops the temporary path without ever creating the destination.
    verified.persist_noclobber(destination)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer as _, SigningKey};
    use manifest::{ReleaseSignature, canonical_json};

    #[test]
    fn refused_dns_reports_both_hosts_without_private_url_parts() {
        struct Refused;
        impl reqwest::dns::Resolve for Refused {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async { Err(std::io::Error::other("Query Refused").into()) })
            }
        }
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                let client = reqwest::Client::builder()
                    .no_proxy()
                    .dns_resolver(std::sync::Arc::new(Refused))
                    .build()
                    .unwrap();
                let urls = [
                    "https://primary.invalid/private",
                    "https://legacy.invalid/?private",
                ];
                let failure = query_feeds(&client, &urls, "")
                    .await
                    .unwrap_err()
                    .downcast::<FeedsUnavailable>()
                    .unwrap();
                assert!(failure.dns_failure);
                let lines: Vec<_> = failure.details.lines().collect();
                assert_eq!(lines.len(), 2);
                assert!(lines[0].starts_with("primary.invalid: "));
                assert!(lines[1].starts_with("legacy.invalid: "));
                assert!(lines.iter().all(|line| line.contains("Query Refused")));
                assert!(!failure.details.contains("private"));
            });
    }

    fn make_manifest_bytes(prefix_desktop: &str, prefix_cli: &str, cdn_host: &str) -> Vec<u8> {
        let sha = "a".repeat(64);
        serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 3,
            "version": "0.2.0",
            "revision": "1234567890abcdef1234567890abcdef12345678",
            "sequence": 42,
            "signing": "unsigned",
            "downloads": [{
                "name": format!("{prefix_desktop}-0.2.0-mac-universal.pkg"),
                "product": "desktop",
                "platform": "mac",
                "arch": "universal",
                "format": "pkg",
                "bytes": 1234,
                "sha256": sha,
                "url": format!("https://{cdn_host}/downloads/0.2.0/{prefix_desktop}-0.2.0-mac-universal.pkg"),
                "githubUrl": format!("https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/{prefix_desktop}-0.2.0-mac-universal.pkg")
            }],
            "cliDownloads": [{
                "name": format!("{prefix_cli}-0.2.0-mac-universal.pkg"),
                "product": "cli",
                "platform": "mac",
                "arch": "universal",
                "format": "pkg",
                "bytes": 456,
                "sha256": sha,
                "url": format!("https://{cdn_host}/downloads/0.2.0/{prefix_cli}-0.2.0-mac-universal.pkg"),
                "githubUrl": format!("https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/{prefix_cli}-0.2.0-mac-universal.pkg")
            }]
        }))
        .expect("serialize manifest")
    }

    #[test]
    fn parses_legacy_and_astrea_manifests_and_cdn_hosts() {
        let astrea = parse_release(&make_manifest_bytes(
            "Astrea",
            "AstreaCLI",
            "cdn.ai.astrea.systems",
        ))
        .expect("Astrea manifest with cdn.ai.astrea.systems must parse");
        assert_eq!(astrea.downloads[0].name, "Astrea-0.2.0-mac-universal.pkg");
        assert_eq!(
            astrea.cli_downloads[0].name,
            "AstreaCLI-0.2.0-mac-universal.pkg"
        );

        let legacy = parse_release(&make_manifest_bytes(
            "Axiom",
            "AxiomCLI",
            "cdn.axiom.stream",
        ))
        .expect("Axiom manifest with cdn.axiom.stream must parse");
        assert_eq!(legacy.downloads[0].name, "Axiom-0.2.0-mac-universal.pkg");

        let bridge = parse_release(&make_manifest_bytes(
            "Axiom",
            "AxiomCLI",
            "cdn.ai.astrea.systems",
        ))
        .expect("Axiom artifacts on new CDN must parse");
        assert_eq!(
            bridge.downloads[0].url,
            "https://cdn.ai.astrea.systems/downloads/0.2.0/Axiom-0.2.0-mac-universal.pkg"
        );
    }

    #[test]
    fn rejects_invalid_prefixes_or_untrusted_cdn_hosts() {
        assert!(
            parse_release(&make_manifest_bytes(
                "Other",
                "AxiomCLI",
                "cdn.ai.astrea.systems"
            ))
            .is_err()
        );
        assert!(
            parse_release(&make_manifest_bytes(
                "Axiom",
                "Axiom",
                "cdn.ai.astrea.systems"
            ))
            .is_err()
        );
        assert!(
            parse_release(&make_manifest_bytes(
                "Astrea",
                "Astrea",
                "cdn.ai.astrea.systems"
            ))
            .is_err()
        );
        assert!(
            parse_release(&make_manifest_bytes("Astrea", "AstreaCLI", "evil.example")).is_err()
        );
    }

    #[test]
    fn verifies_signed_astrea_manifest() {
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let public_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let key_id =
            hex::encode(Sha256::digest(signing_key.verifying_key().to_bytes()))[..16].to_owned();
        let mut release = parse_release(&make_manifest_bytes(
            "Astrea",
            "AstreaCLI",
            "cdn.ai.astrea.systems",
        ))
        .unwrap();
        release.signing = "signed".to_owned();
        let payload = canonical_json(&serde_json::to_value(&release).unwrap()).unwrap();
        let sig = signing_key.sign(&payload);
        release.signature = Some(ReleaseSignature {
            key_id,
            value: STANDARD.encode(sig.to_bytes()),
        });
        let encoded = serde_json::to_vec(&release).unwrap();
        let parsed = parse_release(&encoded).unwrap();
        verify_release(&parsed, &public_hex).unwrap();
    }

    #[test]
    fn wrong_platform_is_rejected_before_accepting_history() {
        let mut release = parse_release(&make_manifest_bytes(
            "Astrea",
            "AstreaCLI",
            "cdn.ai.astrea.systems",
        ))
        .unwrap();
        for (os, key) in [("windows", "win"), ("macos", "mac"), ("linux", "linux")] {
            release.platform = Some(key.into());
            require_platform(&release, os).unwrap();
            for other in ["windows", "macos", "linux"] {
                assert_eq!(require_platform(&release, other).is_ok(), other == os);
            }
        }
    }

    #[test]
    fn release_api_candidates_default_and_override() {
        let defaults = resolve_release_api_candidates(None, None).unwrap();
        assert!(defaults.ends_with(&[RELEASE_API.to_owned(), LEGACY_RELEASE_API.to_owned()]));
        if let Some(platform) = platform_key(std::env::consts::OS) {
            assert_eq!(defaults[0], format!("{RELEASE_API}/{platform}"));
        }

        let custom = resolve_release_api_candidates(
            Some("https://staging.ai.astrea.systems/api/releases/latest"),
            None,
        )
        .unwrap();
        assert_eq!(
            custom,
            vec!["https://staging.ai.astrea.systems/api/releases/latest"]
        );

        let compile = resolve_release_api_candidates(
            None,
            Some("https://compile.ai.astrea.systems/api/releases/latest"),
        )
        .unwrap();
        assert_eq!(
            compile,
            vec!["https://compile.ai.astrea.systems/api/releases/latest"]
        );

        assert!(
            resolve_release_api_candidates(Some("http://insecure.example/feed"), None).is_err()
        );
    }

    #[test]
    fn accepts_real_pacman_package_names_only_for_linux_desktop_pacman() {
        let sha = "a".repeat(64);
        let make_pacman = |name: &str,
                           platform: &str,
                           format: &str,
                           product: &str,
                           cdn_host: &str| {
            let desktop_item = serde_json::json!({
                "name": if product == "desktop" { name.to_owned() } else { "Astrea-0.2.0-mac-universal.pkg".to_owned() },
                "product": "desktop",
                "platform": if product == "desktop" { platform } else { "mac" },
                "arch": if product == "desktop" && platform == "linux" { "x64" } else { "universal" },
                "format": if product == "desktop" { format } else { "pkg" },
                "bytes": 1234,
                "sha256": sha,
                "url": format!("https://{cdn_host}/downloads/0.2.0/{}", if product == "desktop" { name } else { "Astrea-0.2.0-mac-universal.pkg" }),
                "githubUrl": format!("https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/{}", if product == "desktop" { name } else { "Astrea-0.2.0-mac-universal.pkg" })
            });
            let cli_item = serde_json::json!({
                "name": if product == "cli" { name.to_owned() } else { "AstreaCLI-0.2.0-mac-universal.pkg".to_owned() },
                "product": "cli",
                "platform": if product == "cli" { platform } else { "mac" },
                "arch": if product == "cli" && platform == "linux" { "x64" } else { "universal" },
                "format": if product == "cli" { format } else { "pkg" },
                "bytes": 456,
                "sha256": sha,
                "url": format!("https://{cdn_host}/downloads/0.2.0/{}", if product == "cli" { name } else { "AstreaCLI-0.2.0-mac-universal.pkg" }),
                "githubUrl": format!("https://github.com/astrea-foundation/axiom-releases/releases/download/v0.2.0/{}", if product == "cli" { name } else { "AstreaCLI-0.2.0-mac-universal.pkg" })
            });
            serde_json::to_vec(&serde_json::json!({
                "schemaVersion": 3,
                "version": "0.2.0",
                "revision": "1234567890abcdef1234567890abcdef12345678",
                "sequence": 42,
                "signing": "unsigned",
                "downloads": [desktop_item],
                "cliDownloads": [cli_item]
            }))
            .expect("serialize pacman manifest")
        };

        for (name, cdn_host) in [
            (
                "astrea-desktop-0.2.0-x64.pkg.tar.zst",
                "cdn.ai.astrea.systems",
            ),
            ("axiom-desktop-0.2.0-x64.pkg.tar.xz", "cdn.axiom.stream"),
            (
                "axiom-desktop-0.2.0-x64.pkg.tar.xz",
                "cdn.ai.astrea.systems",
            ),
            (
                "astrea-desktop-0.2.0-x64.pkg.tar.xz",
                "cdn.ai.astrea.systems",
            ),
        ] {
            let parsed = parse_release(&make_pacman(name, "linux", "pacman", "desktop", cdn_host))
                .expect("valid pacman artifact name should parse");
            assert_eq!(parsed.downloads[0].name, name);
        }

        for (name, platform, format, product) in [
            ("Axiom-0.2.0-x64.pacman", "linux", "pacman", "desktop"),
            (
                "axiom-desktop-0.2.0-linux-x64.deb",
                "linux",
                "deb",
                "desktop",
            ),
            (
                "astrea-desktop-0.2.0-linux-x64.AppImage",
                "linux",
                "AppImage",
                "desktop",
            ),
            (
                "axiom-desktop-0.2.0-mac-universal.pkg",
                "mac",
                "pkg",
                "desktop",
            ),
            (
                "astrea-desktop-0.2.0-win-universal.exe",
                "win",
                "exe",
                "desktop",
            ),
            ("axiom-desktop-0.2.0-mac-universal.pkg", "mac", "pkg", "cli"),
        ] {
            assert!(
                parse_release(&make_pacman(
                    name,
                    platform,
                    format,
                    product,
                    "cdn.ai.astrea.systems"
                ))
                .is_err(),
                "{name} must be rejected outside desktop linux pacman"
            );
        }
    }
}
