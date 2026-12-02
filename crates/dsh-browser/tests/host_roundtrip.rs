//! The Node helper driven against a local static page.
//!
//! One axum fixture serves two pages on an ephemeral loopback port; the helper
//! drives the real Playwright/Chromium install and the crate frames the results.
//! No external network is used.
//!
//! The test needs a Node executable, a Playwright install, and Chromium. It
//! discovers them from `DSH_BROWSER_NODE`, `DSH_BROWSER_PLAYWRIGHT_ROOT`, and
//! `DSH_BROWSER_EXECUTABLE`, else from this repository's `tools/playwright` and
//! the host's Playwright browser cache. When none is found it reports the skip
//! and returns instead of failing.

use axum::Router;
use axum::response::Html;
use axum::routing::get;
use dsh_browser::config::{BrowserConfig, BrowserMode, ImageResponses, ScreenshotLimits};
use dsh_browser::host::{BrowserHost, BrowserHostConfig};
use dsh_browser::tools::BrowserTools;
use dsh_tools::ToolContext;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::net::TcpListener;

const INDEX: &str = r#"<!doctype html>
<html lang="en">
  <head><meta charset="utf-8" /><title>DSH browser fixture</title></head>
  <body>
    <h1>Browser integration works</h1>
    <p id="status">idle</p>
    <button id="go" onclick="document.getElementById('status').textContent = 'clicked'">Click me</button>
    <form onsubmit="event.preventDefault(); document.getElementById('echo').textContent = document.getElementById('name').value">
      <label for="name">Name</label>
      <input id="name" name="name" type="text" placeholder="Your name" />
      <button type="submit">Submit</button>
    </form>
    <p id="echo"></p>
    <a href="/second.html">Second page</a>
    <div style="height: 2000px">tall spacer</div>
    <script>console.log('fixture loaded')</script>
  </body>
</html>
"#;

const SECOND: &str = r#"<!doctype html>
<html lang="en">
  <head><meta charset="utf-8" /><title>Second page</title></head>
  <body><h1>Second page</h1></body>
</html>
"#;

struct Fixture {
    base_url: String,
    _task: tokio::task::JoinHandle<()>,
}

async fn serve() -> Fixture {
    let app = Router::new()
        .route("/", get(|| async { Html(INDEX) }))
        .route("/second.html", get(|| async { Html(SECOND) }))
        .route(
            "/missing",
            get(|| async { (axum::http::StatusCode::NOT_FOUND, Html("missing")) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
    let address = listener.local_addr().expect("address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Fixture {
        base_url: format!("http://127.0.0.1:{}", address.port()),
        _task: task,
    }
}

/// Resolve the helper's external dependencies, or explain why they are absent.
fn discover() -> Option<(PathBuf, PathBuf, Option<PathBuf>)> {
    let node = std::env::var_os("DSH_BROWSER_NODE")
        .map(PathBuf::from)
        .or_else(|| {
            [
                PathBuf::from(r"D:\nvm\v24.22.1\node.exe"),
                PathBuf::from("/usr/local/bin/node"),
                PathBuf::from("/usr/bin/node"),
            ]
            .into_iter()
            .find(|path| path.is_file())
        })?;
    let playwright_root = std::env::var_os("DSH_BROWSER_PLAYWRIGHT_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/playwright/node_modules")
        });
    if !playwright_root.join("playwright").is_dir() {
        eprintln!(
            "skipping browser host test: playwright is not installed at {}",
            playwright_root.display()
        );
        return None;
    }
    let executable = std::env::var_os("DSH_BROWSER_EXECUTABLE")
        .map(PathBuf::from)
        .or_else(chromium_from_cache);
    Some((node, playwright_root, executable))
}

/// Find a Chromium build in the host's Playwright cache.
fn chromium_from_cache() -> Option<PathBuf> {
    let cache = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(PathBuf::from))?;
    let cache = if cfg!(windows) {
        cache.join("ms-playwright")
    } else {
        cache.join(".cache/ms-playwright")
    };
    let mut candidates: Vec<PathBuf> = std::fs::read_dir(&cache)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with("chromium-"))
        })
        .collect();
    candidates.sort();
    candidates.reverse();
    for directory in candidates {
        for relative in [
            "chrome-win64/chrome.exe",
            "chrome-win/chrome.exe",
            "chrome-linux/chrome",
        ] {
            let candidate = directory.join(relative);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn helper_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/browser-host/host.mjs")
}

async fn spawn_host() -> Option<BrowserHost> {
    let (node, playwright_root, executable) = discover()?;
    let mut browser = BrowserConfig {
        mode: BrowserMode::Launch,
        headless: true,
        executable_path: executable,
        ..BrowserConfig::launch_headless()
    };
    if !browser
        .executable_path
        .as_ref()
        .is_some_and(|path| path.is_file())
    {
        browser.executable_path = None;
    }
    let config = BrowserHostConfig {
        node_executable: node,
        helper_script: helper_script(),
        playwright_root,
        browser,
    };
    Some(
        BrowserHost::spawn(config)
            .await
            .expect("spawn browser host"),
    )
}

fn text_of(output: &dsh_tools::ToolOutput) -> String {
    output.content[0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_owned()
}

/// Extract the reference a snapshot line carries for `needle`.
fn reference_for(snapshot: &str, needle: &str) -> String {
    let line = snapshot
        .lines()
        .find(|line| line.contains(needle))
        .unwrap_or_else(|| panic!("no snapshot line contains {needle:?}:\n{snapshot}"));
    let start = line
        .find("[ref=")
        .unwrap_or_else(|| panic!("no ref in {line:?}"));
    let rest = &line[start + 5..];
    rest.split(']').next().expect("ref").to_owned()
}

#[tokio::test]
async fn browser_host_drives_a_local_page_end_to_end() {
    let Some(host) = spawn_host().await else {
        return;
    };
    let fixture = serve().await;
    let host = Arc::new(host);
    let working = tempfile::tempdir().expect("tempdir");
    let tools = Arc::new(BrowserTools::new(
        Arc::clone(&host),
        Arc::new(BrowserConfig {
            image_responses: ImageResponses::Allow,
            screenshot_limits: ScreenshotLimits {
                max_bytes: 16 * 1024 * 1024,
                max_width: 4096,
                max_height: 4096,
            },
            ..BrowserConfig::launch_headless()
        }),
    ));
    let context = ToolContext::new("call", working.path());

    // Navigation: the pinned server's sections in order.
    let navigate = tools.tool("browser_navigate").expect("navigate tool");
    let output = navigate
        .execute(
            &serde_json::json!({"url": format!("{}/", fixture.base_url)}),
            &context,
        )
        .await
        .expect("navigate");
    let text = text_of(&output);
    assert!(
        text.starts_with("### Ran Playwright code\n```js\nawait page.goto('"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "### Page\n- Page URL: {}/\n- Page Title: DSH browser fixture",
            fixture.base_url
        )),
        "{text}"
    );
    assert!(
        text.contains("### Snapshot\n- [Snapshot](.playwright-mcp\\page-")
            || text.contains("### Snapshot\n- [Snapshot](.playwright-mcp/page-"),
        "{text}"
    );
    let snapshot_file = text
        .split("### Snapshot\n- [Snapshot](")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("snapshot link");
    assert!(
        working.path().join(snapshot_file).is_file(),
        "snapshot file exists: {snapshot_file}"
    );

    // The inline snapshot is the accessibility projection.
    let snapshot = tools.tool("browser_snapshot").expect("snapshot tool");
    let output = snapshot
        .execute(&serde_json::json!({}), &context)
        .await
        .expect("snapshot");
    let text = text_of(&output);
    assert!(text.starts_with("### Page\n- Page URL: "), "{text}");
    assert!(text.contains("### Snapshot\n```yaml\n- generic"), "{text}");
    assert!(
        text.contains("- heading \"Browser integration works\" [level=1] [ref="),
        "{text}"
    );
    assert!(
        text.contains("- paragraph [ref=") && text.contains("]: idle"),
        "{text}"
    );
    let click_ref = reference_for(&text, "button \"Click me\"");
    let textbox_ref = reference_for(&text, "textbox \"Name\"");
    let submit_ref = reference_for(&text, "button \"Submit\"");

    // Click-through: the button's handler flips the status paragraph.
    let click = tools.tool("browser_click").expect("click tool");
    let output = click
        .execute(
            &serde_json::json!({"element": "the Click me button", "target": click_ref}),
            &context,
        )
        .await
        .expect("click");
    let text = text_of(&output);
    assert!(
        text.starts_with("### Ran Playwright code\n```js\nawait page.getByRole('button', { name: 'Click me' }).click();"),
        "{text}"
    );
    assert!(text.contains("### Page\n- Page URL: "), "{text}");
    assert!(
        !text.contains("- HTTP status: 200"),
        "a 2xx document prints no HTTP status line: {text}"
    );
    assert!(text.contains("### Snapshot\n- [Snapshot]("), "{text}");

    // Typing fills the textbox; submitting shows the echoed value.
    let type_ = tools.tool("browser_type").expect("type tool");
    let output = type_
        .execute(
            &serde_json::json!({"target": textbox_ref, "text": "Ada"}),
            &context,
        )
        .await
        .expect("type");
    let text = text_of(&output);
    assert!(text.contains(".fill('Ada');"), "{text}");
    assert!(
        !text.contains("### Snapshot"),
        "type renders code only: {text}"
    );
    click
        .execute(&serde_json::json!({"target": submit_ref}), &context)
        .await
        .expect("submit");

    let output = snapshot
        .execute(&serde_json::json!({}), &context)
        .await
        .expect("snapshot");
    let text = text_of(&output);
    assert!(text.contains("clicked"), "{text}");
    assert!(text.contains("Ada"), "{text}");

    // Console messages and tabs use the pinned server's formats.
    let console = tools
        .tool("browser_console_messages")
        .expect("console tool");
    let output = console
        .execute(&serde_json::json!({"level": "info"}), &context)
        .await
        .expect("console");
    let text = text_of(&output);
    assert!(text.starts_with("### Result\nTotal messages: "), "{text}");
    assert!(text.contains("[LOG] fixture loaded @ "), "{text}");

    let tabs = tools.tool("browser_tabs").expect("tabs tool");
    let output = tabs
        .execute(&serde_json::json!({"action": "list"}), &context)
        .await
        .expect("tabs");
    let text = text_of(&output);
    assert!(
        text.contains("- 0: (current) [DSH browser fixture]("),
        "{text}"
    );

    // Screenshot: a written image plus the pinned result/code frames.
    let screenshot = tools
        .tool("browser_take_screenshot")
        .expect("screenshot tool");
    let output = screenshot
        .execute(&serde_json::json!({"scale": "css"}), &context)
        .await
        .expect("screenshot");
    let text = text_of(&output);
    assert!(
        text.starts_with("### Result\n- [Screenshot of viewport]("),
        "{text}"
    );
    assert!(text.contains("await page.screenshot({"), "{text}");
    let image = output
        .content
        .iter()
        .find(|block| block["type"] == "image")
        .expect("image content block");
    assert_eq!(image["mimeType"], "image/png");
    assert!(!image["data"].as_str().unwrap_or_default().is_empty());
    let shot = text
        .split("### Result\n- [Screenshot of viewport](")
        .nth(1)
        .and_then(|rest| rest.split(')').next())
        .expect("screenshot link");
    let bytes = std::fs::read(working.path().join(shot)).expect("screenshot file");
    assert!(bytes.len() > 1000, "a real PNG: {} bytes", bytes.len());
    assert_eq!(&bytes[1..4], b"PNG");

    // Error propagation: a stale reference is the pinned server's text.
    let error = click
        .execute(&serde_json::json!({"target": "e999"}), &context)
        .await
        .expect_err("stale ref");
    assert_eq!(error.code, "BROWSER_ACTION_FAILED");
    assert_eq!(
        error.message,
        "Error: Ref e999 not found in the current page snapshot. Try capturing new snapshot."
    );

    // Navigation to a missing document still renders the page state.
    let output = navigate
        .execute(
            &serde_json::json!({"url": format!("{}/missing", fixture.base_url)}),
            &context,
        )
        .await
        .expect("navigate missing");
    let text = text_of(&output);
    assert!(text.contains("- HTTP status: 404"), "{text}");

    // find projects matching snapshot snippets.
    let find = tools.tool("browser_find").expect("find tool");
    let output = find
        .execute(&serde_json::json!({"text": "missing"}), &context)
        .await
        .expect("find");
    let text = text_of(&output);
    assert!(text.starts_with("### Result\nFound "), "{text}");

    // Scrolling is the `--caps=vision` mouse group: the catalog is gated, and
    // the wheel action moves the real page.
    navigate
        .execute(
            &serde_json::json!({"url": format!("{}/", fixture.base_url)}),
            &context,
        )
        .await
        .expect("return to the tall page");
    assert!(
        tools.tool("browser_mouse_wheel").is_none(),
        "the default catalog carries no coordinate mouse tools"
    );
    let vision = Arc::new(BrowserTools::new(
        Arc::clone(&host),
        Arc::new(BrowserConfig {
            caps: vec![dsh_browser::config::BrowserCapability::Vision],
            ..BrowserConfig::launch_headless()
        }),
    ));
    let wheel = vision
        .tool("browser_mouse_wheel")
        .expect("vision wheel tool");
    let output = wheel
        .execute(&serde_json::json!({"deltaX": 0, "deltaY": 400}), &context)
        .await
        .expect("wheel");
    assert!(text_of(&output).contains("await page.mouse.wheel(0, 400);"));
    let output = vision
        .tool("browser_evaluate")
        .expect("evaluate")
        .execute(
            &serde_json::json!({"function": "() => window.scrollY"}),
            &context,
        )
        .await
        .expect("evaluate scroll");
    let text = text_of(&output);
    let scroll_y: f64 = text
        .lines()
        .nth(1)
        .and_then(|line| line.trim().parse().ok())
        .unwrap_or_else(|| panic!("scrollY is a number: {text}"));
    assert!(scroll_y > 0.0, "scrollY = {scroll_y}");

    host.shutdown().await;
}

#[tokio::test]
async fn screenshot_limits_replace_the_image_with_the_diagnostic() {
    let Some(host) = spawn_host().await else {
        return;
    };
    let fixture = serve().await;
    let host = Arc::new(host);
    let working = tempfile::tempdir().expect("tempdir");
    let tools = Arc::new(BrowserTools::new(
        Arc::clone(&host),
        Arc::new(BrowserConfig {
            image_responses: ImageResponses::Allow,
            screenshot_limits: ScreenshotLimits {
                max_bytes: 1,
                max_width: 1,
                max_height: 1,
            },
            ..BrowserConfig::launch_headless()
        }),
    ));
    let context = ToolContext::new("call", working.path());
    tools
        .tool("browser_navigate")
        .expect("navigate")
        .execute(
            &serde_json::json!({"url": format!("{}/", fixture.base_url)}),
            &context,
        )
        .await
        .expect("navigate");
    let output = tools
        .tool("browser_take_screenshot")
        .expect("screenshot")
        .execute(&serde_json::json!({"scale": "css"}), &context)
        .await
        .expect("screenshot");
    assert!(
        output.content.iter().all(|block| block["type"] != "image"),
        "no image block over the limit"
    );
    let diagnostic = output
        .content
        .iter()
        .filter_map(|block| block["text"].as_str())
        .find(|text| text.starts_with("[image unavailable: image/png;"))
        .expect("diagnostic block");
    assert!(
        diagnostic.contains("over the configured 1x1 and 1 byte limit"),
        "{diagnostic}"
    );
    assert!(diagnostic.ends_with("raw image data remains available to programmatic callers]"));
    host.shutdown().await;
}
