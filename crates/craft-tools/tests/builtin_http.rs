//! `http_fetch`: SSRF matrix, redirects, DNS pinning and limits, against a
//! local test server.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use craft_application::ports::{ToolHost, ToolOutcomeStatus};
use craft_tools::BuiltinConfig;
use craft_tools::builtin::{HostResolver, HttpFetchConfig};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use common::{completed, rejected, tools_harness_with};

struct TestServer {
    addr: SocketAddr,
    hits: Arc<AtomicUsize>,
    hosts: Arc<std::sync::Mutex<Vec<String>>>,
}

impl TestServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let hosts = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (h2, hosts2) = (hits.clone(), hosts.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                h2.fetch_add(1, Ordering::SeqCst);
                let hosts = hosts2.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                    if let Some(h) = req.lines().find_map(|l| {
                        l.strip_prefix("Host: ")
                            .or_else(|| l.strip_prefix("host: "))
                    }) {
                        hosts.lock().unwrap().push(h.trim().to_owned());
                    }
                    let resp = match path.as_str() {
                        "/ok" => response("200 OK", "text/plain", &[], b"hello world"),
                        "/json" => response("200 OK", "application/json", &[], b"{\"a\":1}"),
                        "/missing" => response("404 Not Found", "text/plain", &[], b"nope"),
                        "/big" => response("200 OK", "text/plain", &[], &vec![b'z'; 300_000]),
                        "/bin" => response("200 OK", "image/png", &[], &[0x89, 0x50, 0, 1, 2]),
                        "/to-ok" => {
                            response("302 Found", "text/plain", &[("Location", "/ok")], b"")
                        }
                        "/loop" => {
                            response("302 Found", "text/plain", &[("Location", "/loop")], b"")
                        }
                        "/to-metadata" => response(
                            "302 Found",
                            "text/plain",
                            &[("Location", "http://169.254.169.254/latest/meta-data/")],
                            b"",
                        ),
                        "/to-file" => response(
                            "302 Found",
                            "text/plain",
                            &[("Location", "file:///etc/passwd")],
                            b"",
                        ),
                        "/to-creds" => response(
                            "302 Found",
                            "text/plain",
                            &[("Location", "http://user:pw@example.com/")],
                            b"",
                        ),
                        "/to-private-name" => response(
                            "302 Found",
                            "text/plain",
                            &[("Location", "http://second.example/")],
                            b"",
                        ),
                        _ => response("404 Not Found", "text/plain", &[], b"?"),
                    };
                    let _ = sock.write_all(&resp).await;
                    let _ = sock.shutdown().await;
                });
            }
        });
        Self { addr, hits, hosts }
    }

    fn hits(&self) -> usize {
        self.hits.load(Ordering::SeqCst)
    }
}

fn response(status: &str, ct: &str, extra: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let mut out = head.into_bytes();
    out.extend_from_slice(body);
    out
}

#[derive(Debug)]
struct FakeResolver(Vec<(&'static str, Vec<IpAddr>)>);

#[async_trait]
impl HostResolver for FakeResolver {
    async fn resolve(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.0
            .iter()
            .find(|(h, _)| *h == host)
            .map(|(_, ips)| ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
            .ok_or_else(|| std::io::Error::other("nxdomain"))
    }
}

fn harness(cfg: HttpFetchConfig) -> common::Harness {
    tools_harness_with(BuiltinConfig {
        http: Some(cfg),
        ..BuiltinConfig::default()
    })
}

fn open_cfg() -> HttpFetchConfig {
    HttpFetchConfig {
        allow_private_networks: true,
        ..HttpFetchConfig::default()
    }
}

#[tokio::test]
async fn fetches_text_json_and_reports_http_errors() {
    let srv = TestServer::start().await;
    let h = harness(open_cfg());
    let base = format!("http://{}", srv.addr);
    let ok = completed(
        h.begin("http_fetch", json!({"url": format!("{base}/ok")}))
            .await,
    );
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded, "{}", ok.model_text);
    assert!(ok.model_text.starts_with("HTTP 200 OK"));
    assert!(ok.model_text.ends_with("hello world"));
    let js = completed(
        h.begin("http_fetch", json!({"url": format!("{base}/json")}))
            .await,
    );
    assert!(js.model_text.contains("application/json") && js.model_text.contains("{\"a\":1}"));
    let nf = completed(
        h.begin("http_fetch", json!({"url": format!("{base}/missing")}))
            .await,
    );
    assert!(nf.is_error);
    assert!(nf.model_text.contains("HTTP 404"));
    let bin = completed(
        h.begin("http_fetch", json!({"url": format!("{base}/bin")}))
            .await,
    );
    assert!(
        bin.model_text.contains("binary content"),
        "{}",
        bin.model_text
    );
}

#[tokio::test]
async fn body_is_bounded() {
    let srv = TestServer::start().await;
    let h = harness(open_cfg());
    let out = completed(
        h.begin(
            "http_fetch",
            json!({"url": format!("http://{}/big", srv.addr), "max_bytes": 2048}),
        )
        .await,
    );
    assert!(out.truncated);
    assert!(
        out.model_text.contains("body truncated at 2048"),
        "{}",
        out.model_text
    );
    assert!(out.model_text.len() < 4000);
}

#[tokio::test]
async fn private_targets_are_blocked_before_any_connection() {
    let srv = TestServer::start().await;
    let h = harness(HttpFetchConfig::default());
    for url in [
        format!("http://{}/ok", srv.addr),
        format!("http://localhost:{}/ok", srv.addr.port()),
        format!("http://[::1]:{}/ok", srv.addr.port()),
        format!("http://2130706433:{}/ok", srv.addr.port()),
        "http://169.254.169.254/latest/meta-data/".to_owned(),
        "http://metadata.google.internal/computeMetadata/v1/".to_owned(),
        "file:///etc/passwd".to_owned(),
        "ftp://example.com/".to_owned(),
        "http://user:pw@example.com/".to_owned(),
    ] {
        let out = rejected(h.begin("http_fetch", json!({"url": url})).await);
        assert_eq!(out.status, ToolOutcomeStatus::Failed, "{url}");
        assert!(
            out.error_code
                .as_deref()
                .is_some_and(|c| c.starts_with("http.") || c == "tool.invalid_arguments"),
            "{url}: {:?}",
            out.error_code
        );
    }
    assert_eq!(srv.hits(), 0, "no request may reach the server");
}

#[tokio::test]
async fn dns_rebinding_is_stopped_by_resolving_and_checking_every_address() {
    let srv = TestServer::start().await;
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let public: IpAddr = "93.184.216.34".parse().unwrap();
    let cfg = HttpFetchConfig {
        resolver: Arc::new(FakeResolver(vec![
            ("rebind.example", vec![loopback]),
            ("mixed.example", vec![public, loopback]),
        ])),
        ..HttpFetchConfig::default()
    };
    let h = harness(cfg);
    for host in ["rebind.example", "mixed.example"] {
        let out = completed(
            h.begin(
                "http_fetch",
                json!({"url": format!("http://{host}:{}/ok", srv.addr.port())}),
            )
            .await,
        );
        assert_eq!(
            out.error_code.as_deref(),
            Some("http.blocked_target"),
            "{host}"
        );
    }
    assert_eq!(srv.hits(), 0);
}

#[tokio::test]
async fn connection_is_pinned_to_the_validated_address() {
    let srv = TestServer::start().await;
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    // The exact address is exempted; the hostname must resolve to it, and the
    // Host header keeps the name.
    let cfg = HttpFetchConfig {
        allowed_addresses: vec![loopback],
        resolver: Arc::new(FakeResolver(vec![("docs.example", vec![loopback])])),
        ..HttpFetchConfig::default()
    };
    let h = harness(cfg);
    let out = completed(
        h.begin(
            "http_fetch",
            json!({"url": format!("http://docs.example:{}/ok", srv.addr.port())}),
        )
        .await,
    );
    assert_eq!(
        out.status,
        ToolOutcomeStatus::Succeeded,
        "{}",
        out.model_text
    );
    assert_eq!(srv.hits(), 1);
    assert_eq!(
        srv.hosts.lock().unwrap().as_slice(),
        [format!("docs.example:{}", srv.addr.port())]
    );
}

#[tokio::test]
async fn redirects_are_followed_and_revalidated() {
    let srv = TestServer::start().await;
    let loopback: IpAddr = "127.0.0.1".parse().unwrap();
    let private: IpAddr = "10.0.0.5".parse().unwrap();
    let cfg = HttpFetchConfig {
        allowed_addresses: vec![loopback],
        resolver: Arc::new(FakeResolver(vec![
            ("first.example", vec![loopback]),
            ("second.example", vec![private]),
        ])),
        max_redirects: 3,
        ..HttpFetchConfig::default()
    };
    let h = harness(cfg);
    let port = srv.addr.port();
    let url = |p: &str| json!({"url": format!("http://first.example:{port}{p}")});

    let ok = completed(h.begin("http_fetch", url("/to-ok")).await);
    assert_eq!(ok.status, ToolOutcomeStatus::Succeeded, "{}", ok.model_text);
    assert!(ok.model_text.ends_with("hello world"));

    // Redirect to the metadata IP literal: blocked at the second hop.
    let md = completed(h.begin("http_fetch", url("/to-metadata")).await);
    assert_eq!(md.error_code.as_deref(), Some("http.blocked_target"));
    // Redirect to a name that resolves to a private address: blocked by DNS check.
    let pn = completed(h.begin("http_fetch", url("/to-private-name")).await);
    assert_eq!(pn.error_code.as_deref(), Some("http.blocked_target"));
    // Scheme and credential rules apply to redirect targets as well.
    let file = completed(h.begin("http_fetch", url("/to-file")).await);
    assert_eq!(file.error_code.as_deref(), Some("http.scheme_not_allowed"));
    let creds = completed(h.begin("http_fetch", url("/to-creds")).await);
    assert_eq!(creds.error_code.as_deref(), Some("tool.invalid_arguments"));
    // Loops end.
    let lp = completed(h.begin("http_fetch", url("/loop")).await);
    assert_eq!(lp.error_code.as_deref(), Some("http.too_many_redirects"));
}

#[tokio::test]
async fn system_proxy_settings_are_ignored_and_no_custom_headers_exist() {
    let h = harness(open_cfg());
    let defs = h
        .runtime
        .definitions(&craft_application::ports::ToolScope::default());
    let fetch = defs.iter().find(|d| d.name == "http_fetch").unwrap();
    let props = fetch.input_schema["properties"].as_object().unwrap();
    assert!(
        props
            .keys()
            .all(|k| ["url", "max_bytes", "timeout_secs"].contains(&k.as_str()))
    );
    assert_eq!(fetch.input_schema["additionalProperties"], json!(false));
    let out = rejected(
        h.begin(
            "http_fetch",
            json!({"url": "https://example.com/", "headers": {"Authorization": "x"}}),
        )
        .await,
    );
    assert_eq!(out.error_code.as_deref(), Some("tool.invalid_arguments"));
}
