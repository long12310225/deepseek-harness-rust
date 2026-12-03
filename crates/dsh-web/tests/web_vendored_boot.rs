//! The vendored frontend must carry the bootstrap client-module manifest the
//! server injects; without it the shell fails with the missing-preload error.

use dsh_web::{WebAuth, WebServerConfig, start_server};
use std::path::PathBuf;

fn dist() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../vendor/dsh-frontend/dist")
}

#[tokio::test]
async fn the_vendored_frontend_preloads_the_bootstrap_client_module() {
    let directory = dist();
    if !directory.join("index.html").is_file() {
        return;
    }
    let server = start_server(WebServerConfig::loopback(&directory, WebAuth::Anonymous))
        .await
        .expect("server");
    let client = reqwest::Client::new();
    let index = client
        .get(format!("{}/", server.url()))
        .send()
        .await
        .expect("index")
        .text()
        .await
        .expect("index body");
    assert!(index.contains("@deepseek-ai/dsh-client-modules"));
    assert!(index.contains("plugins/??@deepseek-ai/dsh-client-modules/client.js"));
    for package in [
        "dsh-client-ui-layout",
        "dsh-client-ui-chat",
        "dsh-client-ui-session",
        "dsh-client-ui-sidebar",
    ] {
        assert!(index.contains(&format!("{package}/client.js")), "{package}");
    }
    let combo = index
        .split("src=\"")
        .find_map(|part| {
            part.split('"').next().filter(|url| {
                url.starts_with("plugins/??@deepseek-ai/dsh-client-modules/client.js")
            })
        })
        .expect("bootstrap script");
    let combo = combo.replace("&amp;", "&");
    let response = client
        .get(format!("{}/{}", server.url(), combo))
        .send()
        .await
        .expect("bundle");
    assert_eq!(response.status(), reqwest::StatusCode::OK);
    let body = response.text().await.expect("body");
    assert!(body.contains("window.__ModuleLoader__.load"));
    let mut batches = Vec::new();
    for marker in ["src=\"", "href=\""] {
        for part in index.split(marker).skip(1) {
            let url = part.split('"').next().unwrap_or_default();
            if url.starts_with("plugins/??") {
                batches.push(url.replace("&amp;", "&"));
            }
        }
    }
    assert!(!batches.is_empty());
    for batch in batches {
        let response = client
            .get(format!("{}/{}", server.url(), batch))
            .send()
            .await
            .expect("batch");
        assert_eq!(response.status(), reqwest::StatusCode::OK, "{batch}");
        assert!(
            response
                .text()
                .await
                .expect("batch body")
                .contains("__ModuleLoader__.load"),
            "{batch}"
        );
    }
    server.shutdown().await;
}
