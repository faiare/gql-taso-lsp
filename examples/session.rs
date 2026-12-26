//! サーバーを起動し、1 文字の編集を続けたときの命令数とメモリを書き出す。macOS だけで動く。
//!
//! `cargo run --release --example session -- <サーバー> <ディレクトリ> [<編集するファイル> [回数]]`
//!
//! 編集のたびに、エディターと同じく、診断・色分け・アウトラインを尋ねて、答えを待つ。回数を 0 にした
//! ときとの差が、編集の分になる。

use std::env;
use std::error::Error;
use std::io::{BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use lsp_server::{Message, Notification, Request, RequestId};
use serde_json::{Value, json};

const ASKED: [&str; 3] = [
    "textDocument/diagnostic",
    "textDocument/semanticTokens/full",
    "textDocument/documentSymbol",
];

fn main() -> Result<(), Box<dyn Error>> {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let [server, root, rest @ ..] = &arguments[..] else {
        return Err("usage: session <server> <directory> [<file> [<times>]]".into());
    };
    let uri = |path: &Path| {
        path.canonicalize()
            .map(|path| format!("file://{}", path.display()))
    };
    let times: usize = rest.get(1).map_or(Ok(50), |times| times.parse())?;

    let mut process = Command::new("/usr/bin/time")
        .args(["-l", server])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let mut input = process.stdin.take().ok_or("no input")?;
    let mut output = BufReader::new(process.stdout.take().ok_or("no output")?);
    let mut last = 0;
    let mut ask = |input: &mut dyn Write, asked: &[&str], params: &Value| {
        let first = last + 1;
        for method in asked {
            last += 1;
            let id = RequestId::from(last);
            send(input, Request::new(id, (*method).into(), params))?;
        }
        let mut left: Vec<RequestId> = (first..=last).map(RequestId::from).collect();
        while !left.is_empty() {
            match Message::read(&mut output)?.ok_or("the server ended")? {
                Message::Response(response) => {
                    response.response_result.map_err(|error| error.message)?;
                    left.retain(|id| *id != response.id);
                }
                Message::Request(_) | Message::Notification(_) => {}
            }
        }
        Ok::<(), Box<dyn Error>>(())
    };

    let kinds: Vec<u32> = (0..23).collect();
    let capabilities = json!({"textDocument": {
        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
        "semanticTokens": {
            "requests": {"full": true}, "formats": ["relative"], "tokenModifiers": [],
            "tokenTypes": ["type", "property", "parameter", "variable", "enumMember", "function"],
        },
        "symbol": {"symbolKind": {"valueSet": kinds}},
    }});
    let params = json!({"rootUri": uri(Path::new(root))?, "capabilities": capabilities});
    ask(&mut input, &["initialize"], &params)?;
    send(
        &mut input,
        Notification::new("initialized".into(), json!({})),
    )?;
    // 索引ができてから答える。
    ask(&mut input, &["workspace/symbol"], &json!({"query": "zzzz"}))?;
    if let Some(path) = rest.first() {
        let uri = uri(Path::new(path))?;
        let text = std::fs::read_to_string(path)?;
        let line = text.matches('\n').count() / 2;
        let opened = json!({"uri": uri, "languageId": "graphql", "version": 0, "text": text});
        let opened = json!({ "textDocument": opened });
        send(
            &mut input,
            Notification::new("textDocument/didOpen".into(), opened),
        )?;
        let document = json!({"textDocument": {"uri": uri}});
        ask(&mut input, &ASKED, &document)?;
        for time in 0..times {
            // 空白を、足しては消す。
            let (end, text) = if time % 2 == 0 { (0, " ") } else { (1, "") };
            let start = json!({"line": line, "character": 0});
            let range = json!({"start": start, "end": {"line": line, "character": end}});
            let changed = json!({
                "textDocument": {"uri": uri, "version": time + 1},
                "contentChanges": [{"range": range, "text": text}],
            });
            send(
                &mut input,
                Notification::new("textDocument/didChange".into(), changed),
            )?;
            ask(&mut input, &ASKED, &document)?;
        }
    }
    // 手放したメモリは、少し後に OS に返ることがある。
    thread::sleep(Duration::from_secs(2));
    let children = Command::new("pgrep")
        .args(["-P", &process.id().to_string()])
        .output()?;
    let server = String::from_utf8(children.stdout)?;
    let used = Command::new("footprint").arg(server.trim()).output()?;
    let used = String::from_utf8_lossy(&used.stdout).into_owned();
    let used = used.lines().find(|line| line.contains("Footprint:"));
    eprintln!("{}", used.unwrap_or("the footprint is unknown"));
    ask(&mut input, &["shutdown"], &Value::Null)?;
    send(&mut input, Notification::new("exit".into(), Value::Null))?;
    process.wait()?;
    Ok(())
}

fn send(input: &mut dyn Write, message: impl Into<Message>) -> std::io::Result<()> {
    message.into().write(&mut &mut *input)
}
