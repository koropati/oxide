//! `LanguageClient` over the Language Server Protocol: the server runs as a
//! child process speaking JSON-RPC on stdio. Three threads per server: one
//! writes (so the UI never blocks on a full pipe), one reads and turns
//! messages into `LanguageEvent`s, one keeps the tail of stderr for errors.

mod protocol;

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

use serde_json::{Value, json};
use verdigris_application::{
    Diagnostic, LanguageClient, LanguageEvent, LineCol, Location, Severity,
};

pub use protocol::{Encoding, path_to_uri, uri_to_path};

/// A server for a kind of file. `name` identifies it: one process per name
/// serves every file it covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerSpec {
    pub name: &'static str,
    pub program: String,
    pub args: &'static [&'static str],
}

/// (extensions, LSP language id, server name, program, args, override variable).
type Server = (
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static str,
);
const SERVERS: [Server; 7] = [
    (&["rs"], "rust", "rust-analyzer", &[], "VERDIGRIS_LSP_RUST"),
    (
        &["py", "pyi"],
        "python",
        "pyright-langserver",
        &["--stdio"],
        "VERDIGRIS_LSP_PYTHON",
    ),
    (
        &["ts", "mts", "cts"],
        "typescript",
        "typescript-language-server",
        &["--stdio"],
        "VERDIGRIS_LSP_TYPESCRIPT",
    ),
    (
        &["tsx"],
        "typescriptreact",
        "typescript-language-server",
        &["--stdio"],
        "VERDIGRIS_LSP_TYPESCRIPT",
    ),
    (
        &["js", "mjs", "cjs"],
        "javascript",
        "typescript-language-server",
        &["--stdio"],
        "VERDIGRIS_LSP_TYPESCRIPT",
    ),
    (
        &["jsx"],
        "javascriptreact",
        "typescript-language-server",
        &["--stdio"],
        "VERDIGRIS_LSP_TYPESCRIPT",
    ),
    (
        &["sh", "bash"],
        "shellscript",
        "bash-language-server",
        &["start"],
        "VERDIGRIS_LSP_BASH",
    ),
];

fn server_entry(path: &Path) -> Option<&'static Server> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    SERVERS.iter().find(|s| s.0.contains(&ext.as_str()))
}

/// The server for `path`, found on PATH unless its override variable names a program.
// LIMIT: no settings.json yet; the environment variable is the only way to pick a server.
pub fn server_for(path: &Path) -> Option<ServerSpec> {
    let &(_, _, name, args, var) = server_entry(path)?;
    Some(ServerSpec {
        name,
        program: std::env::var(var).unwrap_or_else(|_| name.to_string()),
        args,
    })
}

fn language_id(path: &Path) -> &'static str {
    server_entry(path).map_or("plaintext", |s| s.1)
}

#[derive(Default)]
struct Shared {
    encoding: Mutex<Encoding>,
    /// Open documents, for converting positions.
    texts: Mutex<HashMap<PathBuf, String>>,
    /// Definition requests awaiting an answer.
    pending: Mutex<Vec<u64>>,
}

impl Shared {
    fn encoding(&self) -> Encoding {
        self.encoding.lock().map(|e| *e).unwrap_or_default()
    }

    /// Run `f` on the text of `path`: the open document, else the file on disk.
    fn with_text<R>(&self, path: &Path, f: impl FnOnce(&str) -> R) -> R {
        if let Ok(texts) = self.texts.lock()
            && let Some(text) = texts.get(path)
        {
            return f(text);
        }
        f(&std::fs::read_to_string(path).unwrap_or_default())
    }
}

pub struct LspClient {
    outgoing: mpsc::Sender<Value>,
    shared: Arc<Shared>,
    next_id: u64,
    child: Child,
}

fn notification(method: &str, params: Value) -> Value {
    json!({"jsonrpc": "2.0", "method": method, "params": params})
}

impl LspClient {
    /// Spawn the server and start the handshake without waiting for it;
    /// anything sent before the server is ready is queued.
    pub fn start(
        spec: &ServerSpec,
        root: &Path,
        on_event: impl Fn(LanguageEvent) + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut cmd = Command::new(&spec.program);
        cmd.args(spec.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let missing = || std::io::Error::other("server pipes unavailable");
        let mut stdin = child.stdin.take().ok_or_else(missing)?;
        let stdout = child.stdout.take().ok_or_else(missing)?;
        let stderr = child.stderr.take().ok_or_else(missing)?;

        let tail = Arc::new(Mutex::new(VecDeque::<String>::new()));
        let tail_writer = tail.clone();
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if let Ok(mut t) = tail_writer.lock() {
                    if t.len() == 20 {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            }
        });

        let (outgoing, queue) = mpsc::channel::<Value>();
        let (ready, ready_rx) = mpsc::channel::<()>();
        let init = json!({
            "jsonrpc": "2.0",
            "id": 0,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": {"name": "Verdigris"},
                "rootUri": path_to_uri(root),
                "workspaceFolders": [{
                    "uri": path_to_uri(root),
                    "name": root.file_name().map(|n| n.to_string_lossy()).unwrap_or_default(),
                }],
                "capabilities": {
                    // UTF-32 columns are char columns; UTF-16 is the fallback every server has.
                    "general": {"positionEncodings": ["utf-32", "utf-16"]},
                    "textDocument": {
                        "synchronization": {"didSave": true},
                        "publishDiagnostics": {},
                        "definition": {"linkSupport": true},
                    },
                },
            },
        });
        thread::spawn(move || {
            let mut write = |m: &Value| protocol::write_message(&mut stdin, m);
            if write(&init).is_err() || ready_rx.recv().is_err() {
                return;
            }
            if write(&notification("initialized", json!({}))).is_err() {
                return;
            }
            // Ends when the client is dropped (the sender goes away) or the pipe breaks.
            for message in queue {
                if write(&message).is_err() {
                    return;
                }
            }
        });

        let shared = Arc::new(Shared::default());
        let reader = Reader {
            shared: shared.clone(),
            replies: outgoing.clone(),
            ready: Some(ready),
            on_event: Box::new(on_event),
        };
        thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            let mut reader = reader;
            let reason = loop {
                match protocol::read_message(&mut stdout) {
                    Ok(Some(message)) => reader.handle(message),
                    Ok(None) => break "the server exited".to_string(),
                    Err(e) => break format!("bad message from the server: {e}"),
                }
            };
            let detail = tail
                .lock()
                .map(|t| t.iter().cloned().collect::<Vec<_>>().join("\n"))
                .unwrap_or_default();
            (reader.on_event)(LanguageEvent::Exited(if detail.is_empty() {
                reason
            } else {
                format!("{reason}:\n{detail}")
            }));
        });

        Ok(Self {
            outgoing,
            shared,
            next_id: 1,
            child,
        })
    }

    fn send(&self, message: Value) {
        // A send only fails once the writer stopped; `Exited` reports that.
        let _ = self.outgoing.send(message);
    }

    fn document(&self, path: &Path, version: u64) -> Value {
        json!({"uri": path_to_uri(path), "version": version})
    }
}

impl Drop for LspClient {
    // LIMIT: kills instead of the shutdown/exit handshake; servers keep no state worth saving.
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl LanguageClient for LspClient {
    fn did_open(&mut self, path: &Path, version: u64, text: String) {
        self.send(notification(
            "textDocument/didOpen",
            json!({"textDocument": {
                "uri": path_to_uri(path),
                "languageId": language_id(path),
                "version": version,
                "text": text,
            }}),
        ));
        if let Ok(mut texts) = self.shared.texts.lock() {
            texts.insert(path.to_path_buf(), text);
        }
    }

    // LIMIT: full-text sync on every change; send ranges (incremental sync) if large files lag.
    fn did_change(&mut self, path: &Path, version: u64, text: String) {
        self.send(notification(
            "textDocument/didChange",
            json!({
                "textDocument": self.document(path, version),
                "contentChanges": [{"text": text}],
            }),
        ));
        if let Ok(mut texts) = self.shared.texts.lock() {
            texts.insert(path.to_path_buf(), text);
        }
    }

    fn did_save(&mut self, path: &Path) {
        self.send(notification(
            "textDocument/didSave",
            json!({"textDocument": {"uri": path_to_uri(path)}}),
        ));
    }

    fn did_close(&mut self, path: &Path) {
        self.send(notification(
            "textDocument/didClose",
            json!({"textDocument": {"uri": path_to_uri(path)}}),
        ));
        if let Ok(mut texts) = self.shared.texts.lock() {
            texts.remove(path);
        }
    }

    fn definition(&mut self, path: &Path, pos: LineCol) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let encoding = self.shared.encoding();
        let character = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            encoding.to_protocol(lines.get(pos.line).copied().unwrap_or(""), pos.col)
        });
        if let Ok(mut pending) = self.shared.pending.lock() {
            pending.push(id);
        }
        self.send(json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "textDocument/definition",
            "params": {
                "textDocument": {"uri": path_to_uri(path)},
                "position": {"line": pos.line, "character": character},
            },
        }));
        id
    }
}

struct Reader {
    shared: Arc<Shared>,
    /// For answering the server's own requests.
    replies: mpsc::Sender<Value>,
    /// Signals the writer once `initialize` is answered.
    ready: Option<mpsc::Sender<()>>,
    on_event: Box<dyn Fn(LanguageEvent) + Send>,
}

impl Reader {
    fn handle(&mut self, m: Value) {
        let method = m.get("method").and_then(Value::as_str);
        let id = m.get("id").cloned();
        match (method, id) {
            // A request from the server: we offer no such features, so answer empty.
            (Some(method), Some(id)) => {
                let result = match method {
                    "workspace/configuration" => {
                        let n = m["params"]["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    _ => Value::Null,
                };
                let _ = self
                    .replies
                    .send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            (Some(method), None) => self.notification(method, &m["params"]),
            (None, Some(id)) => self.response(id.as_u64(), &m),
            (None, None) => {}
        }
    }

    fn response(&mut self, id: Option<u64>, m: &Value) {
        if id == Some(0) {
            if let Some(e) = m.get("error") {
                (self.on_event)(LanguageEvent::Log(format!("initialize failed: {e}")));
                return;
            }
            if let Some(name) = m["result"]["capabilities"]["positionEncoding"].as_str()
                && let Ok(mut encoding) = self.shared.encoding.lock()
            {
                *encoding = Encoding::from_name(name);
            }
            if let Some(ready) = self.ready.take() {
                let _ = ready.send(());
            }
            return;
        }
        let Some(id) = id else { return };
        let known = self
            .shared
            .pending
            .lock()
            .map(|mut p| {
                let found = p.contains(&id);
                p.retain(|&x| x != id);
                found
            })
            .unwrap_or(false);
        if known {
            let locations = self.locations(&m["result"]);
            (self.on_event)(LanguageEvent::Definition(id, locations));
        }
    }

    fn notification(&mut self, method: &str, params: &Value) {
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(path) = params["uri"].as_str().and_then(uri_to_path) else {
                    return;
                };
                let items = params["diagnostics"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                let diagnostics = self.diagnostics(&path, &items);
                (self.on_event)(LanguageEvent::Diagnostics(path, diagnostics));
            }
            "window/showMessage" => {
                if let Some(text) = params["message"].as_str() {
                    (self.on_event)(LanguageEvent::Log(text.to_string()));
                }
            }
            _ => {}
        }
    }

    fn diagnostics(&self, path: &Path, items: &[Value]) -> Vec<Diagnostic> {
        let encoding = self.shared.encoding();
        self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            items
                .iter()
                .filter_map(|d| {
                    let at = |p: &Value| point(&lines, encoding, p);
                    Some(Diagnostic {
                        range: at(&d["range"]["start"])?..at(&d["range"]["end"])?,
                        severity: match d["severity"].as_u64() {
                            Some(2) => Severity::Warning,
                            Some(3) => Severity::Information,
                            Some(4) => Severity::Hint,
                            _ => Severity::Error,
                        },
                        message: d["message"].as_str()?.to_string(),
                        source: d["source"].as_str().map(str::to_string),
                    })
                })
                .collect()
        })
    }

    /// `Location`, `Location[]` or `LocationLink[]`; null means none.
    fn locations(&self, result: &Value) -> Vec<Location> {
        let items = match result {
            Value::Array(a) => a.clone(),
            Value::Null => Vec::new(),
            single => vec![single.clone()],
        };
        let encoding = self.shared.encoding();
        items
            .iter()
            .filter_map(|l| {
                let uri = l["uri"].as_str().or(l["targetUri"].as_str())?;
                let path = uri_to_path(uri)?;
                let range = if l.get("targetSelectionRange").is_some() {
                    &l["targetSelectionRange"]
                } else {
                    &l["range"]
                };
                let pos = self.shared.with_text(&path, |text| {
                    point(&protocol::lines(text), encoding, &range["start"])
                })?;
                Some(Location { path, pos })
            })
            .collect()
    }
}

fn point(lines: &[&str], encoding: Encoding, p: &Value) -> Option<LineCol> {
    let line = usize::try_from(p["line"].as_u64()?).ok()?;
    let units = usize::try_from(p["character"].as_u64()?).ok()?;
    let text = lines.get(line).copied().unwrap_or("");
    Some(LineCol {
        line,
        col: encoding.from_protocol(text, units),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reader() -> (Reader, mpsc::Receiver<LanguageEvent>, mpsc::Receiver<Value>) {
        let (events, rx) = mpsc::channel();
        let (replies, replies_rx) = mpsc::channel();
        let reader = Reader {
            shared: Arc::new(Shared::default()),
            replies,
            ready: None,
            on_event: Box::new(move |e| {
                let _ = events.send(e);
            }),
        };
        (reader, rx, replies_rx)
    }

    #[test]
    fn diagnostics_convert_utf16_columns() {
        let (mut r, events, _) = reader();
        let path = PathBuf::from("/p/a.rs");
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert(path.clone(), "fn x() {}\nlet s = \"😀\"; bad\n".into());
        r.handle(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": "file:///p/a.rs", "diagnostics": [{
                // "bad" starts at char 13 = UTF-16 unit 14 (the emoji is 2 units).
                "range": {"start": {"line": 1, "character": 14}, "end": {"line": 1, "character": 17}},
                "severity": 2,
                "message": "unused",
                "source": "rustc",
            }]},
        }));
        let LanguageEvent::Diagnostics(p, ds) = events.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(p, path);
        assert_eq!(ds[0].range.start, LineCol { line: 1, col: 13 });
        assert_eq!(ds[0].range.end, LineCol { line: 1, col: 16 });
        assert_eq!(ds[0].severity, Severity::Warning);
        assert_eq!(ds[0].source.as_deref(), Some("rustc"));
    }

    #[test]
    fn definition_answers_and_server_requests() {
        let (mut r, events, replies) = reader();
        r.shared.pending.lock().unwrap().push(7);
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert("/p/b.rs".into(), "x\nfn target() {}\n".into());
        r.handle(json!({"jsonrpc": "2.0", "id": 7, "result": [{
            "targetUri": "file:///p/b.rs",
            "targetRange": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 15}},
            "targetSelectionRange": {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 9}},
        }]}));
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::Definition(
                7,
                vec![Location {
                    path: "/p/b.rs".into(),
                    pos: LineCol { line: 1, col: 3 }
                }]
            )
        );
        // Unknown ids are ignored; server requests get an empty answer.
        r.handle(json!({"jsonrpc": "2.0", "id": 99, "result": null}));
        r.handle(
            json!({"jsonrpc": "2.0", "id": "c1", "method": "workspace/configuration",
            "params": {"items": [{}, {}]}}),
        );
        assert_eq!(
            replies.recv().unwrap(),
            json!({"jsonrpc": "2.0", "id": "c1", "result": [null, null]})
        );
        assert!(events.try_recv().is_err());
    }

    #[test]
    fn initialize_answer_sets_encoding_and_releases_the_writer() {
        let (mut r, _, _) = reader();
        let (ready, ready_rx) = mpsc::channel();
        r.ready = Some(ready);
        r.handle(json!({"jsonrpc": "2.0", "id": 0, "result": {
            "capabilities": {"positionEncoding": "utf-32"}}}));
        assert_eq!(r.shared.encoding(), Encoding::Utf32);
        assert!(ready_rx.try_recv().is_ok());
    }

    /// Against a real rust-analyzer when VERDIGRIS_TEST_RUST_ANALYZER names one.
    #[test]
    fn rust_analyzer_end_to_end() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_RUST_ANALYZER") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("verdigris-lsp-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"t\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("src/main.rs");
        let text = "fn target() {}\nfn main() { target(); let x: u32 = \"no\"; }\n";
        std::fs::write(&file, text).unwrap();

        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "rust-analyzer",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let at = LineCol { line: 1, col: 13 };
        let mut id = client.definition(&file, at);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        let (mut definition, mut mismatch) = (None, false);
        while (definition.is_none() || !mismatch) && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                // Empty while the project is still loading: ask again.
                Ok(LanguageEvent::Definition(i, locs)) if i == id && locs.is_empty() => {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                    id = client.definition(&file, at);
                }
                Ok(LanguageEvent::Definition(i, locs)) if i == id => definition = Some(locs),
                Ok(LanguageEvent::Diagnostics(p, ds)) if p == file => {
                    mismatch |= ds.iter().any(|d| d.severity == Severity::Error);
                }
                Ok(LanguageEvent::Exited(why)) => panic!("{why}"),
                _ => {}
            }
        }
        drop(client);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(
            definition.unwrap(),
            [Location {
                path: file.clone(),
                pos: LineCol { line: 0, col: 3 }
            }]
        );
        assert!(mismatch, "no type error reported");
    }

    #[test]
    fn servers_by_extension() {
        let rust = server_for(Path::new("src/main.rs")).unwrap();
        assert_eq!(rust.name, "rust-analyzer");
        assert_eq!(language_id(Path::new("a.TSX")), "typescriptreact");
        assert!(server_for(Path::new("notes.txt")).is_none());
    }
}
