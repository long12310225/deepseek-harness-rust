//! End-to-end LSP stack: registry → local provider → process → instance → tool.

use dsh_lsp::{LocalLspConfig, LocalLspProvider, LspProvider, LspRegistry};
use dsh_tool_lsp::{LspTool, LspToolConfig};
use dsh_tools::{Tool, ToolContext};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;

const SCRIPT: &str = r#"
let buf=Buffer.alloc(0);
function send(m){const b=Buffer.from(JSON.stringify(m));process.stdout.write('Content-Length: '+b.length+'\r\n\r\n'+b)}
function handle(m){
 if(m.method==='initialize'){send({jsonrpc:'2.0',id:m.id,result:{capabilities:{hoverProvider:true,definitionProvider:true,textDocumentSync:{openClose:true}}}})}
 else if(m.method==='initialized'||m.method==='textDocument/didOpen'||m.method==='textDocument/didClose'){}
 else if(m.method==='textDocument/hover'){send({jsonrpc:'2.0',id:m.id,result:{contents:{kind:'markdown',value:'# H'}}})}
 else if(m.method==='shutdown'){send({jsonrpc:'2.0',id:m.id,result:null})}
 else if(m.method==='exit'){process.exit(0)}
}
process.stdin.on('data',(chunk)=>{buf=Buffer.concat([buf,chunk]);for(;;){const i=buf.indexOf('\r\n\r\n');if(i<0)return;const m=/Content-Length: (\d+)/i.exec(buf.slice(0,i).toString());if(!m)process.exit(1);const n=+m[1];const start=i+4;if(buf.length<start+n)return;const msg=JSON.parse(buf.slice(start,start+n).toString());buf=buf.slice(start+n);handle(msg)}});
"#;

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .map(|output| output.status.success())
        .unwrap_or(false)
}

#[tokio::test]
async fn run_a_real_server_through_the_registry_provider_and_tool() {
    if !node_available() {
        return;
    }
    let temp = tempfile::tempdir().expect("temp");
    let workspace = temp.path().join("ws");
    std::fs::create_dir(&workspace).expect("ws");
    std::fs::write(workspace.join("a.ts"), "const x = 1\n").expect("source");

    let config = LocalLspConfig {
        command: "node".to_owned(),
        args: vec!["-e".to_owned(), SCRIPT.to_owned()],
        extension_to_language: BTreeMap::from([(".ts".to_owned(), "typescript".to_owned())]),
        kill_grace_ms: 100,
        shutdown_timeout_ms: 500,
        ..LocalLspConfig::default()
    };
    let provider = Arc::new(LocalLspProvider::new("ts", config).expect("provider"));
    let registry = Arc::new(LspRegistry::new());
    let registration = registry
        .register_provider(provider.clone() as Arc<dyn LspProvider>)
        .expect("register");
    let tool = LspTool::new(Arc::clone(&registry), LspToolConfig::default()).expect("tool");

    let output = tool
        .execute(
            &json!({
                "operation": "hover",
                "file_path": "a.ts",
                "line": 1,
                "character": 1,
            }),
            &ToolContext::new("call", workspace),
        )
        .await
        .expect("execute");

    assert_eq!(output.value["kind"], json!("hover"));
    assert_eq!(output.value["hover"]["contents"], json!("# H"));
    assert_eq!(output.content[0]["text"], json!("# H"));
    drop(registration);
    provider.dispose_all().await;
}
