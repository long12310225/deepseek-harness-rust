//! Tauri shell: start the loopback web host, then load the vendored client.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    let static_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/dsh-frontend/dist");
    let static_dir = static_dir.canonicalize().unwrap_or(static_dir);
    if !static_dir.join("index.html").is_file() {
        eprintln!(
            "dsh-desktop: vendored frontend missing at {} (run the wave 0 vendoring step)",
            static_dir.display()
        );
        std::process::exit(1);
    }
    let server = tauri::async_runtime::block_on(dsh_web::start_server(
        dsh_web::WebServerConfig::loopback(static_dir, dsh_web::WebAuth::Anonymous),
    ))
    .expect("start web host");
    let url = format!("{}/", server.url());

    tauri::Builder::default()
        .setup(move |app| {
            let parsed = url.parse().map_err(|error| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!("invalid web host URL: {error}"),
                )
            })?;
            tauri::WebviewWindowBuilder::new(app, "main", tauri::WebviewUrl::External(parsed))
                .title("DeepSeek Harness")
                .inner_size(1200.0, 800.0)
                .min_inner_size(800.0, 600.0)
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("failed to run DeepSeek Harness desktop shell");
    tauri::async_runtime::block_on(server.shutdown());
}
