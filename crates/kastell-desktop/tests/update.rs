//! Update checks and signature verification against a local manifest server.

use std::time::Duration;

use kastell_desktop::update::{self, UpdateSource};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const PACKAGE: &[u8] = include_bytes!("fixtures/update-package.bin");
const SIGNATURE: &str = include_str!("fixtures/update-package.bin.sig");
const TEST_KEY: &str = include_str!("fixtures/update-test-key.pub");

/// A manifest server for one release, with the package for every platform.
async fn server(version: &str, package: &'static [u8]) -> MockServer {
    server_at(version, package, None).await
}

/// Like [`server`], with the package at another address.
async fn server_at(version: &str, package: &'static [u8], url: Option<String>) -> MockServer {
    let server = MockServer::start().await;
    let url = url.unwrap_or_else(|| format!("{}/download/kastell-package", server.uri()));
    let platforms: serde_json::Map<String, serde_json::Value> = [
        ("linux-x86_64", "appimage"),
        ("linux-aarch64", "appimage"),
        ("macos-x86_64", "app"),
        ("macos-aarch64", "app"),
        ("windows-x86_64", "nsis"),
        ("windows-aarch64", "nsis"),
    ]
    .into_iter()
    .map(|(platform, format)| {
        (platform.to_owned(), json!({ "url": url, "signature": SIGNATURE.trim(), "format": format }))
    })
    .collect();
    let manifest = json!({
        "version": version,
        "notes": "Neue Funktionen",
        "pub_date": "2026-12-17T08:00:00Z",
        "platforms": platforms,
    });
    Mock::given(method("GET"))
        .and(path("/latest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(manifest))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/download/kastell-package"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(package))
        .mount(&server)
        .await;
    server
}

fn source(server: &MockServer, current: &str, key: &str) -> UpdateSource {
    UpdateSource {
        manifest: format!("{}/latest.json", server.uri()).parse().unwrap(),
        public_key: key.trim().to_owned(),
        current_version: current.parse().unwrap(),
        check_limit: Duration::from_secs(1),
    }
}

/// The updater blocks, so it runs on a blocking thread like in the app.
async fn blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(work).await.unwrap()
}

#[tokio::test]
async fn finds_a_newer_version_and_verifies_its_package() {
    let server = server("0.2.0", PACKAGE).await;
    let source = source(&server, "0.1.0", TEST_KEY);
    let found = blocking(move || update::check(&source)).await.unwrap().expect("an update");
    assert_eq!(found.version, "0.2.0");
    assert_eq!(found.notes.as_deref(), Some("Neue Funktionen"));

    let package = blocking(move || update::download(&found)).await.unwrap();
    assert_eq!(package, PACKAGE);
}

/// A server that hands out the package in pieces, `pause` apart.
fn slow_package(pause: Duration) -> String {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/package", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", PACKAGE.len()).unwrap();
        for piece in PACKAGE.chunks(PACKAGE.len().div_ceil(5)) {
            std::thread::sleep(pause);
            if stream.write_all(piece).is_err() {
                return;
            }
        }
    });
    url
}

#[tokio::test]
async fn a_slow_download_may_take_longer_than_the_check() {
    let server = server_at("0.2.0", PACKAGE, Some(slow_package(Duration::from_millis(400)))).await;
    let source = source(&server, "0.1.0", TEST_KEY);
    let found = blocking(move || update::check(&source)).await.unwrap().expect("an update");
    let package = blocking(move || update::download(&found)).await.unwrap();
    assert_eq!(package, PACKAGE);
}

/// A connection that breaks and a server that is too slow need different help.
#[tokio::test]
async fn a_broken_download_names_its_cause() {
    use std::io::{Read, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/package", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", PACKAGE.len()).unwrap();
        stream.write_all(&PACKAGE[..PACKAGE.len() / 2]).unwrap();
    });
    let server = server_at("0.2.0", PACKAGE, Some(url)).await;
    let source = source(&server, "0.1.0", TEST_KEY);
    let found = blocking(move || update::check(&source)).await.unwrap().expect("an update");
    let error = blocking(move || update::download(&found)).await.unwrap_err();
    assert!(error.contains("end of file before message length reached"), "{error}");
}

/// The macOS packages join a release later than the others.
#[tokio::test]
async fn a_release_without_a_package_for_this_system_is_no_update() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/latest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "version": "0.2.0", "platforms": {} })))
        .mount(&server)
        .await;
    let source = source(&server, "0.1.0", TEST_KEY);
    assert!(blocking(move || update::check(&source)).await.unwrap().is_none());
}

#[tokio::test]
async fn the_same_or_an_older_version_is_no_update() {
    let server = server("0.2.0", PACKAGE).await;
    for current in ["0.2.0", "0.3.0"] {
        let source = source(&server, current, TEST_KEY);
        assert!(blocking(move || update::check(&source)).await.unwrap().is_none(), "{current}");
    }
}

#[tokio::test]
async fn rejects_a_package_that_was_changed() {
    let server = server("0.2.0", b"Kastell test update package, but changed\n").await;
    let source = source(&server, "0.1.0", TEST_KEY);
    let found = blocking(move || update::check(&source)).await.unwrap().unwrap();
    let error = blocking(move || update::download(&found)).await.unwrap_err();
    assert!(error.to_lowercase().contains("signature"), "{error}");
}

#[tokio::test]
async fn rejects_a_package_signed_with_another_key() {
    let server = server("0.2.0", PACKAGE).await;
    // The real release key did not sign the test package.
    let source = source(&server, "0.1.0", update::PUBLIC_KEY);
    let found = blocking(move || update::check(&source)).await.unwrap().unwrap();
    assert!(blocking(move || update::download(&found)).await.is_err());
}

#[tokio::test]
async fn reports_a_failing_server() {
    // A dropped mock server's port can be reused by a parallel test, so
    // the server stays up and answers with an error instead.
    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    let source = source(&server, "0.1.0", TEST_KEY);
    assert!(blocking(move || update::check(&source)).await.is_err());
}
