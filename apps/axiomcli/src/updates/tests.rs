use super::*;
use std::fs;

#[test]
fn combined_installers_match_both_native_architectures() {
    let fixture: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../packages/desktop-releases/universal-fixture.json"
    ))
    .unwrap();
    let release = parse_release(&serde_json::to_vec(&fixture["release"]).unwrap()).unwrap();
    verify_release(&release, fixture["publicKey"].as_str().unwrap()).unwrap();
    assert_eq!(release.downloads.len() + release.cli_downloads.len(), 8);
    for file in release.downloads.iter().chain(&release.cli_downloads) {
        if file.platform == "linux" {
            assert!(matches_target(file, "linux", "x64"));
            assert!(!matches_target(file, "linux", "arm64"));
        } else {
            assert!(matches_target(file, &file.platform, "x64"));
            assert!(matches_target(file, &file.platform, "arm64"));
            assert!(!matches_target(file, &file.platform, "unsupported"));
            assert!(!matches_target(file, "linux", "x64"));
        }
    }
    let mut changed = release;
    changed.downloads[0].arch = "x64".into();
    assert!(parse_release(&serde_json::to_vec(&changed).unwrap()).is_err());
}

#[test]
fn shared_release_contract() {
    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../packages/desktop-releases/contract-fixtures.json"
    ))
    .unwrap();
    for case in contract["cases"].as_array().unwrap() {
        let mut value = contract["release"].clone();
        for change in case["changes"].as_array().unwrap() {
            let path = change["path"].as_str().unwrap();
            if change["remove"] == true {
                let (parent, key) = path.rsplit_once('/').unwrap();
                value
                    .pointer_mut(parent)
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove(key);
            } else if let Some(count) = change["repeat"].as_u64() {
                let target = value.pointer_mut(path).unwrap();
                *target = serde_json::Value::Array(vec![
                    target[0].clone();
                    usize::try_from(count).unwrap()
                ]);
            } else {
                *value.pointer_mut(path).unwrap() = change["value"].clone();
            }
        }
        let result = parse_release(&serde_json::to_vec(&value).unwrap());
        assert_eq!(
            result.is_ok(),
            case["valid"].as_bool().unwrap(),
            "{}: {result:?}",
            case["name"]
        );
    }
}

fn signed_fixture() -> (Release, String) {
    let value: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../packages/desktop-releases/signed-fixture.json"
    ))
    .unwrap();
    (
        parse_release(&serde_json::to_vec(&value["release"]).unwrap()).unwrap(),
        value["publicKey"].as_str().unwrap().to_owned(),
    )
}

#[cfg(windows)]
#[test]
fn windows_update_jobs_accept_private_cache_and_reject_sibling_directories() {
    let owner = tempfile::tempdir().unwrap();
    let resources = owner.path().join("resources");
    let cli = resources.join("bin/axiomcli.exe");
    fs::create_dir_all(cli.parent().unwrap()).unwrap();
    fs::write(&cli, b"installed CLI fixture").unwrap();
    fs::write(
        resources.join("axiom-install.json"),
        br#"{"schemaVersion":1,"product":"desktop","format":"exe","versioned":false}"#,
    )
    .unwrap();
    let installation = installation::discover_at(&cli, None).unwrap();
    let root = cache(&installation).unwrap();
    let pending = tempfile::tempdir_in(&root).unwrap();
    let (template, _) = signed_fixture();
    let current = version_parts(env!("CARGO_PKG_VERSION")).unwrap();
    let next_version = format!("{}.{}.{}", current[0], current[1], current[2] + 1);
    let (release, key) = make_release(&template, template.sequence + 1, &next_version);
    let artifact = select(&release, &installation).unwrap().name.clone();
    let job = Job {
        installation,
        release,
        artifact,
        restart: Restart::Desktop,
    };
    let write_job = |directory: &Path| {
        let path = directory.join("job.json");
        fs::write(&path, serde_json::to_vec(&job).unwrap()).unwrap();
        fs::write(directory.join(&job.artifact), b"an installer fixture").unwrap();
        path
    };
    let path = write_job(pending.path());
    // Windows canonicalization adds a verbatim namespace to the ordinary cache.
    read_job_with_keys(&path, &key).unwrap();
    read_job_with_keys(&path.canonicalize().unwrap(), &key).unwrap();

    let sibling = root.with_file_name(format!(
        "{}-outside",
        root.file_name().unwrap().to_str().unwrap()
    ));
    fs::create_dir(&sibling).unwrap();
    let escaped = write_job(&sibling);
    assert!(
        read_job_with_keys(&escaped, &key)
            .err()
            .expect("sibling directory must be rejected")
            .to_string()
            .contains("outside its private cache")
    );
    let junction = pending.path().join("escape");
    let output = std::process::Command::new("cmd.exe")
        .args(["/c", "mklink", "/J"])
        .arg(&junction)
        .arg(&sibling)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(
        read_job_with_keys(&junction.join("job.json"), &key)
            .err()
            .expect("junction escaping the cache must be rejected")
            .to_string()
            .contains("outside its private cache")
    );
    fs::remove_dir(junction).unwrap();
    fs::remove_dir_all(sibling).unwrap();
    drop(pending);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn node_signature_verifies_in_rust_and_tampering_fails_closed() {
    let (release, key) = signed_fixture();
    verify_release(&release, &key).unwrap();
    verify_release(&release, &format!("{},{}", "c".repeat(64), key)).unwrap();
    assert!(verify_release(&release, "").is_err());
    assert!(verify_release(&release, &"c".repeat(64)).is_err());
    let mut changed = release.clone();
    changed.downloads[0].sha256 = "f".repeat(64);
    assert!(verify_release(&changed, &key).is_err());
    let mut changed = release.clone();
    changed.sequence += 1;
    assert!(verify_release(&changed, &key).is_err());
    let mut changed = release.clone();
    changed.cli_downloads.pop();
    assert!(verify_release(&changed, &key).is_err());
    let mut changed = release;
    changed.signing = "unsigned".into();
    changed.signature = None;
    assert!(verify_release(&changed, &key).is_err());
}
#[test]
fn numeric_versions_and_exact_installation_target() {
    assert!(version_parts("0.10.0").unwrap() > version_parts("0.9.9").unwrap());
    for value in [
        "01.2.3",
        "1.2",
        "1.2.3-beta",
        "1.2.3+build",
        "1000000000.0.0",
    ] {
        assert!(version_parts(value).is_err());
    }
    let (release, _) = signed_fixture();
    let format = if cfg!(windows) {
        "exe"
    } else if cfg!(target_os = "macos") {
        "pkg"
    } else {
        "sh"
    };
    let mut installation = Installation {
        product: "cli".into(),
        format: format.into(),
        root: "unused".into(),
        cli: "unused".into(),
        desktop: None,
        app_image: None,
    };
    let file = select(&release, &installation).unwrap();
    assert_eq!(file.product, "cli");
    assert_eq!(file.platform, host_platform());
    assert_eq!(file.arch, host_arch());
    installation.format = "unsupported".into();
    assert!(select(&release, &installation).is_err());
}
#[test]
fn verified_bytes_require_exact_size_and_digest() {
    let (release, _) = signed_fixture();
    let file = &release.downloads[0];
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("installer");
    fs::write(&path, b"an installer fixture").unwrap();
    verify_file(&path, file).unwrap();
    fs::write(&path, b"an installer fixturE").unwrap();
    assert!(verify_file(&path, file).is_err());
    fs::write(&path, b"truncated").unwrap();
    assert!(verify_file(&path, file).is_err());
    fs::write(&path, b"an installer fixture extra").unwrap();
    assert!(verify_file(&path, file).is_err());
}
#[tokio::test]
async fn download_rejects_corruption_truncation_and_redirects_without_credentials() {
    use axum::{Router, routing::get};
    let app = Router::new()
        .route(
            "/good",
            get(|headers: axum::http::HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                assert!(!headers.contains_key("cookie"));
                "an installer fixture"
            }),
        )
        .route("/bad", get(|| async { "an installer fixturE" }))
        .route("/short", get(|| async { "short" }))
        .route(
            "/redirect",
            get(|| async { (axum::http::StatusCode::FOUND, [("location", "/good")]) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (release, _) = signed_fixture();
    let mut file = release.downloads[0].clone();
    let dir = tempfile::tempdir().unwrap();
    for route in ["good", "bad", "short", "redirect"] {
        file.url = format!("http://{address}/{route}");
        let result = download(&file, &dir.path().join(route), false).await;
        assert_eq!(result.is_ok(), route == "good", "{route}: {result:?}");
        assert_eq!(dir.path().join(route).exists(), route == "good");
    }
    server.abort();
}

#[tokio::test]
async fn cancelled_download_never_publishes_partial_output() {
    use axum::{Router, routing::get};
    let app = Router::new().route(
        "/pending",
        get(|| async {
            use futures::StreamExt as _;
            let bytes =
                futures::stream::once(async { Ok::<_, std::io::Error>(b"partial".as_slice()) })
                    .chain(futures::stream::pending());
            axum::body::Body::from_stream(bytes)
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (release, _) = signed_fixture();
    let mut file = release.downloads[0].clone();
    file.url = format!("http://{address}/pending");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("installer");
    let (progress, mut observed) = tokio::sync::mpsc::unbounded_channel();
    {
        let download = axiom_update_client::download_verified(&file, &path, |bytes, _| {
            let _ = progress.send(bytes);
        });
        tokio::pin!(download);
        tokio::select! {
            result = &mut download => panic!("unexpected completion {result:?}"),
            delta = tokio::time::timeout(std::time::Duration::from_secs(5), observed.recv()) => {
                assert_eq!(delta.unwrap(), Some(7));
            }
        }
    }
    server.abort();
    assert!(!path.exists());
}
#[tokio::test]
async fn bounded_anonymous_transport_rejects_redirects_and_oversized_bodies() {
    use axum::{Router, http::StatusCode, response::IntoResponse as _, routing::get};
    let redirected = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = redirected.clone();
    let app = Router::new()
        .route(
            "/redirect",
            get(|| async { (StatusCode::FOUND, [("location", "/secret")]) }),
        )
        .route(
            "/secret",
            get(move || {
                let observed = observed.clone();
                async move {
                    observed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    "unexpected redirect target"
                }
            }),
        )
        .route("/large", get(|| async { " ".repeat(MAX_FEED_BYTES + 1) }))
        .route(
            "/chunked-large",
            get(|| async {
                axum::body::Body::from_stream(futures::stream::iter(vec![
                    Ok::<
                        _,
                        std::convert::Infallible,
                    >(
                        vec![b' '; MAX_FEED_BYTES / 2 + 1]
                    );
                    2
                ]))
            }),
        )
        .route(
            "/feed",
            get(|headers: axum::http::HeaderMap| async move {
                assert!(!headers.contains_key("authorization"));
                assert!(!headers.contains_key("cookie"));
                let cases: serde_json::Value = serde_json::from_str(include_str!(
                    "../../../../packages/desktop-releases/contract-fixtures.json"
                ))
                .unwrap();
                axum::Json(cases["release"].clone()).into_response()
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let client = release_client().unwrap();
    for route in ["redirect", "large", "chunked-large"] {
        assert!(
            read_release(
                client
                    .get(format!("http://{address}/{route}"))
                    .send()
                    .await
                    .unwrap()
            )
            .await
            .is_err()
        );
    }
    let release = read_release(
        client
            .get(format!("http://{address}/feed"))
            .send()
            .await
            .unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(release.version, "0.2.0");
    assert!(parse_release(&vec![b' '; MAX_FEED_BYTES + 1]).is_err());
    assert_eq!(redirected.load(std::sync::atomic::Ordering::SeqCst), 0);
    server.abort();
}

fn sign_test_release(release: &mut Release) -> String {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::Signer as _;
    let key = ed25519_dalek::SigningKey::from_bytes(&[42; 32]);
    let public = key.verifying_key().to_bytes();
    release.signing = "signed".into();
    release.signature = None;
    let bytes = manifest::canonical_json(&serde_json::to_value(&*release).unwrap()).unwrap();
    release.signature = Some(manifest::ReleaseSignature {
        key_id: hex::encode(Sha256::digest(public))[..16].to_owned(),
        value: STANDARD.encode(key.sign(&bytes).to_bytes()),
    });
    hex::encode(public)
}
#[test]
fn remembered_signed_releases_reject_rollback_and_mutation() {
    let root = tempfile::tempdir().unwrap();
    let installation = Installation {
        product: "cli".into(),
        format: "sh".into(),
        root: root.path().into(),
        cli: "unused".into(),
        desktop: None,
        app_image: None,
    };
    let (mut release, key) = signed_fixture();
    accept_sequence_with_keys(&installation, &release, &key).unwrap();
    accept_sequence_with_keys(&installation, &release, &key).unwrap();
    release.sequence -= 1;
    sign_test_release(&mut release);
    assert!(
        accept_sequence_with_keys(&installation, &release, &key)
            .unwrap_err()
            .to_string()
            .contains("older")
    );
    release.sequence += 2;
    sign_test_release(&mut release);
    assert!(
        accept_sequence_with_keys(&installation, &release, &key)
            .unwrap_err()
            .to_string()
            .contains("immutable")
    );
    fs::remove_dir_all(cache(&installation).unwrap()).unwrap();
}
#[test]
#[cfg(target_os = "linux")]
fn native_helper_installs_a_verified_cli_pair_and_refuses_altered_staging() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{
        os::unix::fs::{PermissionsExt as _, symlink},
        process::Command,
    };
    let version = version_parts(env!("CARGO_PKG_VERSION")).unwrap();
    let next = format!("{}.{}.{}", version[0], version[1], version[2] + 1);
    let root = tempfile::tempdir().unwrap();
    let prefix = root.path().join("prefix with spaces");
    let installed = prefix.join(format!("versions/{}", env!("CARGO_PKG_VERSION")));
    let payload = root.path().join("new");
    let marker = br#"{"schemaVersion":1,"product":"cli","format":"sh","versioned":true}"#;
    for (directory, version) in [
        (&installed, env!("CARGO_PKG_VERSION")),
        (&payload, next.as_str()),
    ] {
        fs::create_dir_all(directory.join("bin")).unwrap();
        fs::write(directory.join("axiom-install.json"), marker).unwrap();
        for name in ["axiomcli", "axiom-proxy"] {
            let file = directory.join("bin").join(name);
            fs::write(&file, format!("#!/bin/sh\nprintf '{name} {version}\\n'\n")).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    symlink(&installed, prefix.join("current")).unwrap();
    let installation = installation::discover_at(&installed.join("bin/axiomcli"), None).unwrap();
    let directory = tempfile::tempdir_in(cache(&installation).unwrap()).unwrap();
    let archive = Command::new("tar")
        .args(["-czf", "-", "-C"])
        .arg(&payload)
        .arg(".")
        .output()
        .unwrap();
    assert!(archive.status.success());
    // The normal installer has optional PATH registration. This integration
    // fixture keeps that part local while exercising the exact activation code.
    let header =
        include_str!("../../../../scripts/cli-installer.sh.in").replace("@VERSION@", &next);
    let header = header.replace(
        "bin_dir=\"${XDG_BIN_HOME:-$HOME/.local/bin}\"",
        &format!("bin_dir='{}'", root.path().join("commands").display()),
    );
    let bytes = format!("{header}{}\n", STANDARD.encode(archive.stdout)).into_bytes();
    let (mut release, _) = signed_fixture();
    let previous = release.version.clone();
    release.version.clone_from(&next);
    for file in release
        .downloads
        .iter_mut()
        .chain(release.cli_downloads.iter_mut())
    {
        file.name = file.name.replace(&previous, &next);
        file.url = file.url.replace(&previous, &next);
        file.github_url = file.github_url.replace(&previous, &next);
    }
    let artifact = release
        .cli_downloads
        .iter_mut()
        .find(|f| f.platform == "linux")
        .unwrap();
    artifact.bytes = bytes.len() as u64;
    artifact.sha256 = hex::encode(Sha256::digest(&bytes));
    let name = artifact.name.clone();
    let key = sign_test_release(&mut release);
    let path = directory.path().join("job.json");
    let job = Job {
        installation: installation.clone(),
        release,
        artifact: name.clone(),
        restart: Restart::Tui {
            cwd: root.path().into(),
            resume: Some("saved-session".into()),
        },
    };
    fs::write(&path, serde_json::to_vec(&job).unwrap()).unwrap();
    fs::write(directory.path().join(&name), b"corrupt").unwrap();
    assert!(apply::install_staged(&path, &key).is_err());
    assert_eq!(
        Command::new(&installation.cli)
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
        format!("axiomcli {}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
    fs::write(directory.path().join(&name), bytes).unwrap();
    apply::install_staged(&path, &key).unwrap();
    assert_eq!(
        Command::new(&installation.cli)
            .arg("--version")
            .output()
            .unwrap()
            .stdout,
        format!("axiomcli {next}\n").as_bytes()
    );
    assert_eq!(
        Command::new(prefix.join("current/bin/axiom-proxy"))
            .output()
            .unwrap()
            .stdout,
        format!("axiom-proxy {next}\n").as_bytes()
    );
    // A simultaneous updater observes that B is already active, without running
    // the installer twice or reporting a successful update as a failure.
    apply::install_staged(&path, &key).unwrap();
    drop(directory);
    fs::remove_dir_all(cache(&installation).unwrap()).unwrap();
}

#[test]
fn version_matches_accepts_both_axiomcli_and_astrea_prefixes() {
    assert!(apply::version_matches("axiomcli 0.1.38\n", "0.1.38"));
    assert!(apply::version_matches("astrea 0.2.0\r\n", "0.2.0"));
    assert!(!apply::version_matches("other 0.2.0", "0.2.0"));
    assert!(!apply::version_matches("astrea 0.1.38", "0.2.0"));
}

#[tokio::test]
async fn latest_release_from_queries_primary_falls_back_and_fails_closed_on_bad_sig() {
    use ed25519_dalek::{Signer as _, SigningKey};
    use sha2::Digest as _;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    async fn serve_once(body: &str, status: &'static str) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/api/releases/latest");
        let body = body.to_owned();
        let handle = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes()).await;
                let _ = sock.shutdown().await;
            }
        });
        (url, handle)
    }

    let signing_key = SigningKey::from_bytes(&[9u8; 32]);
    let pub_hex = hex::encode(signing_key.verifying_key().to_bytes());
    let key_id =
        hex::encode(sha2::Sha256::digest(signing_key.verifying_key().to_bytes()))[..16].to_owned();
    let fixture: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../../packages/desktop-releases/universal-fixture.json"
    ))
    .unwrap();
    let mut release: Release = serde_json::from_value(fixture["release"].clone()).unwrap();
    for file in &mut release.downloads {
        file.name = file.name.replacen("Axiom-", "Astrea-", 1);
        file.url = format!(
            "https://cdn.ai.astrea.systems/downloads/{}/{}",
            release.version, file.name
        );
        file.github_url = format!(
            "https://github.com/astrea-foundation/axiom-releases/releases/download/v{}/{}",
            release.version, file.name
        );
    }
    for file in &mut release.cli_downloads {
        file.name = file.name.replacen("AxiomCLI-", "AstreaCLI-", 1);
        file.url = format!(
            "https://cdn.ai.astrea.systems/downloads/{}/{}",
            release.version, file.name
        );
        file.github_url = format!(
            "https://github.com/astrea-foundation/axiom-releases/releases/download/v{}/{}",
            release.version, file.name
        );
    }
    release.signing = "signed".into();
    release.signature = None;
    let payload = manifest::canonical_json(&serde_json::to_value(&release).unwrap()).unwrap();
    let sig = signing_key.sign(&payload);
    release.signature = Some(manifest::ReleaseSignature {
        key_id,
        value: base64::Engine::encode(&base64::engine::general_purpose::STANDARD, sig.to_bytes()),
    });
    let signed_json: &'static str =
        Box::leak(serde_json::to_string(&release).unwrap().into_boxed_str());

    // 1. Primary 200 signed Astrea manifest succeeds directly.
    let (p1, h1) = serve_once(signed_json, "200 OK").await;
    let got = axiom_update_client::latest_release_from(&[&p1], &pub_hex)
        .await
        .unwrap();
    assert!(got.downloads[0].name.starts_with("Astrea-"));
    let _ = h1.await;

    // 2. Primary 503 falls back cleanly to legacy valid endpoint.
    let (p_err, h_err) = serve_once("unavailable", "503 Service Unavailable").await;
    let (p_fallback, h_fallback) = serve_once(signed_json, "200 OK").await;
    let got_fallback = axiom_update_client::latest_release_from(&[&p_err, &p_fallback], &pub_hex)
        .await
        .unwrap();
    assert_eq!(got_fallback.version, release.version);
    let _ = h_err.await;
    let _ = h_fallback.await;

    // Preserve a good primary even if the legacy feed is offline.
    let (primary, _) = serve_once(signed_json, "200 OK").await;
    let (legacy, _) = serve_once("unavailable", "503 Service Unavailable").await;
    let found = axiom_update_client::latest_release_from(&[&primary, &legacy], &pub_hex)
        .await
        .unwrap();
    assert_eq!(found.version, release.version);

    let (primary, _) = serve_once("unavailable", "503 Service Unavailable").await;
    let (legacy, _) = serve_once("gone", "410 Gone").await;
    let failure = axiom_update_client::latest_release_from(&[&primary, &legacy], &pub_hex)
        .await
        .unwrap_err()
        .downcast::<axiom_update_client::FeedsUnavailable>()
        .unwrap();
    assert!(!failure.dns_failure);
    assert_eq!(
        failure.details,
        "127.0.0.1: HTTP 503 Service Unavailable\n127.0.0.1: HTTP 410 Gone"
    );

    // 3. Primary 200 with invalid signature MUST fail closed without consulting fallback!
    let mut forged = release.clone();
    forged.sequence += 1;
    let forged_json: &'static str =
        Box::leak(serde_json::to_string(&forged).unwrap().into_boxed_str());
    let (p_bad, h_bad) = serve_once(forged_json, "200 OK").await;
    let (p_good, _h_good) = serve_once(signed_json, "200 OK").await;
    let invalid = axiom_update_client::latest_release_from(&[&p_bad, &p_good], &pub_hex)
        .await
        .unwrap_err();
    assert!(!invalid.is::<axiom_update_client::FeedsUnavailable>());
    let _ = h_bad.await;

    // Exercise the same transport used by Setup, with and without saved history.
    let signed_head = |version: &str, sequence: u64, platform: Option<&str>| {
        let mut next: Release = serde_json::from_str(
            &fixture["release"]
                .to_string()
                .replace(fixture["release"]["version"].as_str().unwrap(), version),
        )
        .unwrap();
        if let Some(os) = platform {
            next.platform = Some(os.to_owned());
            next.downloads.retain(|item| item.platform == os);
            next.cli_downloads.retain(|item| item.platform == os);
        }
        next.sequence = sequence;
        next.signing = "signed".into();
        next.signature = None;
        let payload = manifest::canonical_json(&serde_json::to_value(&next).unwrap()).unwrap();
        next.signature = Some(manifest::ReleaseSignature {
            key_id: release.signature.as_ref().unwrap().key_id.clone(),
            value: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                signing_key.sign(&payload).to_bytes(),
            ),
        });
        serde_json::to_string(&next).unwrap()
    };
    let head = |version: &str, sequence: u64| signed_head(version, sequence, None);
    let old = head("0.1.37", 99);
    let bridge = head("0.1.38", 100);
    let history = tempfile::tempdir().unwrap();
    for (first, second) in [(&old, &bridge), (&bridge, &old), (&bridge, &bridge)] {
        let (a, _) = serve_once(first, "200 OK").await;
        let (b, _) = serve_once(second, "200 OK").await;
        let chosen = axiom_update_client::latest_release_from(&[&a, &b], &pub_hex)
            .await
            .unwrap();
        assert_eq!((chosen.version.as_str(), chosen.sequence), ("0.1.38", 100));
        axiom_update_client::accept_sequence(history.path(), &chosen, &pub_hex).unwrap();
    }
    // The newest patch must not hide two conflicting older signed responses.
    let patch = signed_head("0.2.6", 102, Some(host_platform()));
    let shared = head("0.2.5", 101);
    for (legacy, valid) in [(&bridge, true), (&head("0.1.38", 101), false)] {
        let (a, _) = serve_once(&patch, "200 OK").await;
        let (b, _) = serve_once(&shared, "200 OK").await;
        let (c, _) = serve_once(legacy, "200 OK").await;
        let result = axiom_update_client::latest_release_from(&[&a, &b, &c], &pub_hex).await;
        if valid {
            let chosen = result.unwrap();
            assert_eq!(chosen.version, "0.2.6");
            assert_eq!(chosen.platform.as_deref(), Some(host_platform()));
            axiom_update_client::accept_sequence(history.path(), &chosen, &pub_hex).unwrap();
        } else {
            assert!(
                result.is_err(),
                "two different releases reused sequence 101"
            );
        }
    }
    // A later shared release must supersede the targeted patch, even if a
    // mirror still returns the patch while the shared release rolls out.
    let (a, _) = serve_once(&patch, "200 OK").await;
    let (b, _) = serve_once(&head("0.2.7", 103), "200 OK").await;
    let (c, _) = serve_once(&bridge, "200 OK").await;
    let chosen = axiom_update_client::latest_release_from(&[&a, &b, &c], &pub_hex)
        .await
        .unwrap();
    assert_eq!(chosen.version, "0.2.7");
    assert!(chosen.platform.is_none());
    axiom_update_client::accept_sequence(history.path(), &chosen, &pub_hex).unwrap();
    for conflict in [
        head("0.1.38", 101),
        head("0.1.39", 100),
        head("0.1.39", 98),
        forged_json.to_owned(),
        "{".to_owned(),
        " ".repeat(MAX_FEED_BYTES + 1),
    ] {
        for (first, second) in [(&bridge, &conflict), (&conflict, &bridge)] {
            let (a, _) = serve_once(first, "200 OK").await;
            let (b, _) = serve_once(second, "200 OK").await;
            assert!(
                axiom_update_client::latest_release_from(&[&a, &b], &pub_hex)
                    .await
                    .is_err()
            );
        }
    }
}

#[cfg(target_os = "linux")]
#[test]
fn linux_sh_install_staged_rediscovers_astrea_binary() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{
        os::unix::fs::{PermissionsExt as _, symlink},
        process::Command,
    };
    let version = version_parts(env!("CARGO_PKG_VERSION")).unwrap();
    let next = format!("{}.{}.{}", version[0], version[1], version[2] + 1);
    let root = tempfile::tempdir().unwrap();
    let prefix = root.path().join("axiom-cli");
    let installed = prefix.join(format!("versions/{}", env!("CARGO_PKG_VERSION")));
    let payload = root.path().join("new");
    let marker = br#"{"schemaVersion":1,"product":"cli","format":"sh","versioned":true}"#;

    fs::create_dir_all(installed.join("bin")).unwrap();
    fs::write(installed.join("axiom-install.json"), marker).unwrap();
    for name in ["axiomcli", "axiom-proxy"] {
        let file = installed.join("bin").join(name);
        fs::write(
            &file,
            format!(
                "#!/bin/sh\nprintf '{name} {}\\n'\n",
                env!("CARGO_PKG_VERSION")
            ),
        )
        .unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }
    symlink(&installed, prefix.join("current")).unwrap();

    fs::create_dir_all(payload.join("bin")).unwrap();
    fs::write(payload.join("axiom-install.json"), marker).unwrap();
    for name in ["astrea", "astrea-proxy"] {
        let file = payload.join("bin").join(name);
        fs::write(&file, format!("#!/bin/sh\nprintf '{name} {next}\\n'\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    }

    let installation = installation::discover_at(&installed.join("bin/axiomcli"), None).unwrap();
    let directory = tempfile::tempdir_in(cache(&installation).unwrap()).unwrap();
    let archive = Command::new("tar")
        .args(["-czf", "-", "-C"])
        .arg(&payload)
        .arg(".")
        .output()
        .unwrap();
    assert!(archive.status.success());
    // Simulate a Stage 2 AstreaCLI self-extracting installer that installs
    // `astrea` and `astrea-proxy` under the updated prefix so the Stage 1
    // Bridge helper exercises binary rediscovery across the rename.
    let header = format!(
        r#"#!/bin/sh
set -eu
prefix="${{XDG_DATA_HOME:-$HOME/.local/share}}/astrea-cli"
if [ "${{1:-}}" = --prefix ] && [ "$#" = 2 ]; then prefix=$2
elif [ "$#" != 0 ]; then echo 'usage: installer [--prefix DIRECTORY]' >&2; exit 1; fi
version='{next}'
mkdir -p "$prefix/versions" "$prefix/bin"
stage=$(mktemp -d "$prefix/versions/.install.XXXXXX")
trap 'rm -rf "$stage"' EXIT HUP INT TERM
sed '1,/^__AXIOM_PAYLOAD__$/d' "$0" | base64 -d | tar -xz -C "$stage"
test "$("$stage/bin/astrea" --version)" = "astrea $version"
mv "$stage" "$prefix/versions/$version"
link="$prefix/.current.$$"
ln -s "versions/$version" "$link"
mv -Tf "$link" "$prefix/current"
for program in astrea astrea-proxy; do
  ln -sfn "../current/bin/$program" "$prefix/bin/$program"
done
ln -sfn "../current/bin/astrea" "$prefix/bin/axiomcli"
ln -sfn "../current/bin/astrea-proxy" "$prefix/bin/axiom-proxy"
bin_dir='{}'
mkdir -p "$bin_dir"
for program in astrea axiomcli astrea-proxy axiom-proxy; do
  ln -sfn "$prefix/bin/$program" "$bin_dir/$program"
done
exit 0
__AXIOM_PAYLOAD__
"#,
        root.path().join("commands").display()
    );
    let bytes = format!("{header}{}\n", STANDARD.encode(archive.stdout)).into_bytes();
    let (mut release, _) = signed_fixture();
    let previous = release.version.clone();
    release.version.clone_from(&next);
    for file in release
        .downloads
        .iter_mut()
        .chain(release.cli_downloads.iter_mut())
    {
        file.name = file
            .name
            .replace("AxiomCLI-", "AstreaCLI-")
            .replace("Axiom-", "Astrea-")
            .replace(&previous, &next);
        file.url = format!(
            "https://cdn.ai.astrea.systems/downloads/{}/{}",
            next, file.name
        );
        file.github_url = file
            .github_url
            .replace("AxiomCLI-", "AstreaCLI-")
            .replace("Axiom-", "Astrea-")
            .replace(&previous, &next);
    }
    let artifact = release
        .cli_downloads
        .iter_mut()
        .find(|f| f.platform == "linux")
        .unwrap();
    artifact.bytes = bytes.len() as u64;
    artifact.sha256 = hex::encode(Sha256::digest(&bytes));
    let name = artifact.name.clone();
    let key = sign_test_release(&mut release);
    let path = directory.path().join("job.json");
    let job = Job {
        installation: installation.clone(),
        release,
        artifact: name.clone(),
        restart: Restart::Tui {
            cwd: root.path().into(),
            resume: None,
        },
    };
    fs::write(&path, serde_json::to_vec(&job).unwrap()).unwrap();
    fs::write(directory.path().join(&name), bytes).unwrap();
    apply::install_staged(&path, &key).unwrap();
    let rediscovered = installation::rediscover_after_install(&installation).unwrap();
    assert!(rediscovered.cli.ends_with("current/bin/astrea"));
    drop(directory);
    fs::remove_dir_all(cache(&installation).unwrap()).unwrap();
}

fn make_m20_install_pair(base: &Path) -> (Installation, Installation) {
    let (old_leaf, new_leaf, format, sub_bin) = if cfg!(target_os = "macos") {
        ("Axiom.app", "Astrea.app", "pkg", "Contents/Resources/bin")
    } else {
        // Exercise a real rename format even on hosts where NSIS updates in place.
        ("Axiom", "Astrea", "deb", "resources/bin")
    };
    let old_root = base.join(old_leaf);
    let new_root = base.join(new_leaf);
    let old_cli = old_root.join(sub_bin).join(if cfg!(windows) {
        "axiomcli.exe"
    } else {
        "axiomcli"
    });
    let new_cli = new_root.join(sub_bin).join(if cfg!(windows) {
        "astrea.exe"
    } else {
        "astrea"
    });
    let old_inst = Installation {
        product: "desktop".into(),
        format: format.into(),
        root: old_root,
        cli: old_cli,
        desktop: None,
        app_image: None,
    };
    let new_inst = Installation {
        product: "desktop".into(),
        format: format.into(),
        root: new_root,
        cli: new_cli,
        desktop: None,
        app_image: None,
    };
    (old_inst, new_inst)
}

#[test]
fn independent_in_place_installs_never_read_or_prune_a_siblings_cache() {
    let temp = tempfile::tempdir().unwrap();
    let (release, key) = signed_fixture();
    for (product, format, old, new) in [
        ("desktop", "exe", "Axiom", "Astrea"),
        ("cli", "exe", "AxiomCLI", "AstreaCLI"),
        ("cli", "sh", "axiom-cli", "astrea-cli"),
    ] {
        let (mut a, mut b) = make_m20_install_pair(temp.path());
        for (item, leaf) in [(&mut a, old), (&mut b, new)] {
            item.product = product.into();
            item.format = format.into();
            item.root = temp.path().join(leaf);
        }
        let sibling = cache(&b).unwrap();
        fs::write(sibling.join("accepted.json"), "corrupt").unwrap();
        fs::write(sibling.join("last-update.json"), "corrupt").unwrap();
        assert_eq!(
            installation::equivalent_caches(&a).unwrap(),
            vec![cache(&a).unwrap()]
        );
        assert_eq!(
            installation::equivalent_caches(&b).unwrap(),
            vec![sibling.clone()]
        );
        accept_sequence_with_keys(&a, &release, &key).unwrap();
        assert_eq!(last_error(&a), None);
        prune_caches(&a).unwrap();
        assert_eq!(fs::read(sibling.join("accepted.json")).unwrap(), b"corrupt");
        assert!(accept_sequence_with_keys(&b, &release, &key).is_err());
        fs::remove_dir_all(cache(&a).unwrap()).unwrap();
        fs::remove_dir_all(sibling).unwrap();
    }
}

fn make_release(template: &Release, sequence: u64, version: &str) -> (Release, String) {
    let mut rel = template.clone();
    let old_ver = rel.version.clone();
    rel.sequence = sequence;
    rel.version = version.to_owned();
    for file in rel.downloads.iter_mut().chain(rel.cli_downloads.iter_mut()) {
        file.name = file.name.replace(&old_ver, version);
        file.url = file.url.replace(&old_ver, version);
        file.github_url = file.github_url.replace(&old_ver, version);
    }
    let key = sign_test_release(&mut rel);
    (rel, key)
}

#[test]
fn crossed_signed_rename_histories_preserve_both_floors() {
    let temp = tempfile::tempdir().unwrap();
    let (axiom, astrea) = make_m20_install_pair(temp.path());
    let (template, _) = signed_fixture();
    let (old, key) = make_release(&template, 100, "0.1.45");
    let (new, _) = make_release(&template, 101, "0.1.40");
    let (candidate, _) = make_release(&template, 102, "0.1.41");
    let legacy = cache(&axiom).unwrap();
    let current = cache(&astrea).unwrap();
    axiom_update_client::accept_sequence(&legacy, &old, &key).unwrap();
    axiom_update_client::accept_sequence(&current, &new, &key).unwrap();
    assert!(accept_sequence_with_keys(&astrea, &candidate, &key).is_err());
    assert!(seed_accepted_after_rename(&axiom, &astrea, &candidate, &key).is_err());
    for (path, floor) in [(legacy, old), (current, new)] {
        assert_eq!(
            read_verified_accepted(&path, &key)
                .unwrap()
                .unwrap()
                .version,
            floor.version
        );
        fs::remove_dir_all(path).unwrap();
    }
}

#[test]
fn m20_rename_preserves_accepted_rollback_floor_and_rejects_downgrade() {
    let temp = tempfile::tempdir().unwrap();
    let (axiom_inst, astrea_inst) = make_m20_install_pair(temp.path());

    let (template, _) = signed_fixture();
    let (rel_10, key) = make_release(&template, 100, "0.1.38");
    let (rel_9, key_9) = make_release(&template, 99, "0.1.37");
    let (rel_11, key_11) = make_release(&template, 101, "0.2.0");
    assert_eq!(key, key_9);
    assert_eq!(key, key_11);

    // Legacy Axiom install accepted sequence=100 (0.1.38).
    accept_sequence_with_keys(&axiom_inst, &rel_10, &key).unwrap();

    // Even when Axiom bundle directory no longer exists, Astrea rejects downgrade sequence=99.
    assert!(
        accept_sequence_with_keys(&astrea_inst, &rel_9, &key)
            .unwrap_err()
            .to_string()
            .contains("older")
    );
    assert!(cache(&astrea_inst).unwrap().join("accepted.json").is_file());

    // Advancing Astrea to sequence=101 succeeds cleanly.
    accept_sequence_with_keys(&astrea_inst, &rel_11, &key).unwrap();

    // Direct seed_accepted_after_rename preserves highest floor even if axiom was higher (e.g. 102 > 101).
    let (axiom_2, astrea_2) = make_m20_install_pair(&temp.path().join("seeded"));
    let (rel_12, _) = make_release(&template, 102, "0.2.1");
    accept_sequence_with_keys(&axiom_2, &rel_12, &key).unwrap();
    seed_accepted_after_rename(&axiom_2, &astrea_2, &rel_11, &key).unwrap();
    assert!(accept_sequence_with_keys(&astrea_2, &rel_11, &key).is_err());

    for inst in [&axiom_inst, &astrea_inst, &axiom_2, &astrea_2] {
        let _ = fs::remove_dir_all(cache(inst).unwrap());
    }
}

#[test]
fn m20_outcomes_and_legacy_staging_pruning_span_equivalent_caches() {
    let temp = tempfile::tempdir().unwrap();
    let (axiom_inst, astrea_inst) = make_m20_install_pair(temp.path());
    let (template, _) = signed_fixture();
    let current = version_parts(env!("CARGO_PKG_VERSION")).unwrap();
    let next = format!("{}.{}.{}", current[0], current[1], current[2] + 1);
    let (release, _) = make_release(&template, template.sequence + 1, &next);
    let job = Job {
        installation: axiom_inst.clone(),
        release,
        artifact: "Astrea.pkg".into(),
        restart: Restart::Desktop,
    };

    // Missing history is normal. Corruption must be visible until a retry repairs it.
    assert_eq!(last_error(&astrea_inst), None);
    let previous = cache(&axiom_inst).unwrap().join("last-update.json");
    for bad in ["corrupt", "{}", r#"{"success":false}"#] {
        fs::write(&previous, bad).unwrap();
        assert!(
            last_error(&astrea_inst)
                .unwrap()
                .contains("Cannot read update history")
        );
    }

    // 1. Legacy-only failure (e.g. pre-fix helper or failed pre-rename) is still visible via Astrea.
    apply::record_outcome_across(
        &axiom_inst,
        None,
        &job,
        &Err(anyhow::anyhow!("legacy install failed")),
    )
    .unwrap();
    assert_eq!(
        last_error(&astrea_inst).as_deref(),
        Some("legacy install failed")
    );

    // 2. Successful cross-name record updates BOTH caches and clears legacy error.
    apply::record_outcome_across(&axiom_inst, Some(&astrea_inst), &job, &Ok(())).unwrap();
    assert_eq!(last_error(&astrea_inst), None);
    assert_eq!(last_error(&axiom_inst), None);

    // 3. Relaunch failure after rename records failure on BOTH caches.
    apply::record_outcome_across(
        &axiom_inst,
        Some(&astrea_inst),
        &job,
        &Err(anyhow::anyhow!("relaunch failed")),
    )
    .unwrap();
    assert_eq!(last_error(&astrea_inst).as_deref(), Some("relaunch failed"));
    assert_eq!(last_error(&axiom_inst).as_deref(), Some("relaunch failed"));

    // 4. If only Astrea succeeded later while Axiom still had an older failure, Astrea ignores stale failure.
    let stale_only_err =
        serde_json::json!({"version": "0.1.38", "success": false, "error": "stale err"});
    fs::write(
        cache(&axiom_inst).unwrap().join("last-update.json"),
        serde_json::to_vec(&stale_only_err).unwrap(),
    )
    .unwrap();
    apply::record_outcome_across(&astrea_inst, None, &job, &Ok(())).unwrap();
    assert_eq!(last_error(&astrea_inst), None);

    // 5. prune_caches reaps completed pending-* dirs inside legacy Axiom cache without deleting active dirs.
    let legacy_cache = cache(&axiom_inst).unwrap();
    let legacy_completed = legacy_cache.join("pending-completed-old");
    fs::create_dir(&legacy_completed).unwrap();
    fs::write(legacy_completed.join("completed"), b"").unwrap();
    let legacy_active = legacy_cache.join("pending-active");
    fs::create_dir(&legacy_active).unwrap();
    let active_lease = staging::lock(&legacy_active).unwrap();

    prune_caches(&astrea_inst).unwrap();
    assert!(!legacy_completed.exists());
    assert!(legacy_active.is_dir());
    assert!(legacy_cache.join("last-update.json").is_file());

    drop(active_lease);
    let _ = fs::remove_dir_all(cache(&axiom_inst).unwrap());
    let _ = fs::remove_dir_all(cache(&astrea_inst).unwrap());
}

#[test]
fn corrupt_legacy_accepted_history_cannot_silently_reset_the_floor() {
    let temp = tempfile::tempdir().unwrap();
    let old = temp.path().join("old");
    fs::create_dir(&old).unwrap();
    fs::write(old.join("accepted.json"), "corrupt").unwrap();
    let (release, keys) = signed_fixture();
    let target = temp.path().join("new");
    assert!(seed_target_cache(&target, &[old], Some(&release), &keys).is_err());
    assert!(!target.join("accepted.json").exists());
}

#[test]
fn old_update_failure_retires_at_install() {
    let outcome: Outcome = serde_json::from_value(
        serde_json::json!({"success":false,"version":"0.2.0","error":"offline"}),
    )
    .unwrap();
    assert_eq!(
        applicable_failure(&outcome, "0.1.9").unwrap().as_deref(),
        Some("offline")
    );
    assert!(applicable_failure(&outcome, "0.2.0").unwrap().is_none());
    assert!(applicable_failure(&outcome, "0.3.0").unwrap().is_none());
}

#[test]
fn the_terminal_launcher_gets_an_ordinary_path_to_the_same_checked_files() {
    for (path, ordinary) in [
        (
            r"\\?\C:\Users\José\日本\job.json",
            Some(r"C:\Users\José\日本\job.json"),
        ),
        (
            r"\\?\UNC\server\share\job.json",
            Some(r"\\server\share\job.json"),
        ),
        (
            r"\\?\unc\server\share\job.json",
            Some(r"\\server\share\job.json"),
        ),
        (r"C:\Users\a\job.json", Some(r"C:\Users\a\job.json")),
        (r"\\server\share\job.json", Some(r"\\server\share\job.json")),
        // These have no drive or share form that names the same file.
        (r"\\?\Volume{0a}\job.json", None),
        (r"\\?\C:relative", None),
        (r"\\?\", None),
        (r"\\?\日本", None),
    ] {
        assert_eq!(
            crate::paths::ordinary_windows_path(path).as_deref(),
            ordinary,
            "{path}"
        );
    }
}

#[test]
fn an_update_the_terminal_launcher_cannot_use_fails_before_the_app_exits() {
    let root = tempfile::tempdir().unwrap();
    let pending = root.path().join("José 日本");
    fs::create_dir(&pending).unwrap();
    let job = pending.join("job.json");
    let helper = pending.join(if cfg!(windows) {
        "update-helper.exe"
    } else {
        "update-helper"
    });
    fs::write(&job, "{}").unwrap();
    let missing = apply::launcher_handoff(&job.canonicalize().unwrap());
    assert!(missing.is_err());
    fs::write(&helper, "helper").unwrap();
    let handoff = apply::launcher_handoff(&job.canonicalize().unwrap()).unwrap();
    assert!(!handoff.starts_with(r"\\?\"));
    assert!(same_file::is_same_file(&handoff, &job).unwrap());

    let deep = pending.canonicalize().unwrap().join("a".repeat(120));
    let deep = deep.join("b".repeat(120));
    fs::create_dir_all(&deep).unwrap();
    for file in [&job, &helper] {
        fs::copy(file, deep.join(file.file_name().unwrap())).unwrap();
    }
    let error = apply::launcher_handoff(&deep.join("job.json")).unwrap_err();
    assert!(error.to_string().contains("too long"), "{error}");
}
