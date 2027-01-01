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
    CodeAction, CompletionItem, CompletionKind, Completions, Diagnostic, DocumentSymbol,
    LanguageClient, LanguageEvent, LineCol, Location, Severity, SignatureHelp, TextEdit,
    WorkspaceSymbol,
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
const SERVERS: [Server; 10] = [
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
    // One clangd serves C and C++ (servers are keyed by name).
    (&["c", "h"], "c", "clangd", &[], "VERDIGRIS_LSP_C"),
    (
        &["cpp", "cc", "cxx", "hpp", "hh", "hxx"],
        "cpp",
        "clangd",
        &[],
        "VERDIGRIS_LSP_C",
    ),
    (&["go"], "go", "gopls", &[], "VERDIGRIS_LSP_GO"),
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

/// What an answer is for; completions convert positions in their document.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Pending {
    Definition,
    References,
    /// Outline of this document.
    Symbols(PathBuf),
    FoldingRanges,
    /// Selection range chains in this document.
    SelectionRanges(PathBuf),
    WorkspaceSymbols,
    CodeActions,
    Completion(PathBuf),
    Hover,
    Signature,
    /// `TextEdit[]` for this document.
    Format(PathBuf),
    /// A `WorkspaceEdit`.
    Rename,
}

#[derive(Default)]
struct Shared {
    encoding: Mutex<Encoding>,
    /// Open documents, for converting positions.
    texts: Mutex<HashMap<PathBuf, String>>,
    /// Requests awaiting an answer, with the message (resent when the server
    /// says the content changed under it) and how often it was sent.
    pending: Mutex<HashMap<u64, (Pending, Value, u8)>>,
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
                    "workspace": {"symbol": {}},
                    // UTF-32 columns are char columns; UTF-16 is the fallback every server has.
                    "general": {"positionEncodings": ["utf-32", "utf-16"]},
                    "textDocument": {
                        "synchronization": {"didSave": true},
                        "publishDiagnostics": {},
                        "definition": {"linkSupport": true},
                        "typeDefinition": {"linkSupport": true},
                        "implementation": {"linkSupport": true},
                        "references": {},
                        "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                        // Whole lines: the last line given is the last one hidden.
                        "foldingRange": {"lineFoldingOnly": true},
                        "selectionRange": {},
                        // Plain insert texts: no snippet placeholders to walk through yet.
                        "completion": {"completionItem": {"snippetSupport": false}},
                        "hover": {"contentFormat": ["markdown", "plaintext"]},
                        // String parameter labels (no offsets), found in the signature by text.
                        "signatureHelp": {"signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                        }},
                        "formatting": {},
                        "rename": {},
                        // Literal actions carry their edits; bare commands (which need
                        // workspace/executeCommand) are skipped.
                        "codeAction": {
                            "codeActionLiteralSupport": {"codeActionKind": {"valueSet": [
                                "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                                "refactor.rewrite", "source", "source.organizeImports",
                            ]}},
                            "isPreferredSupport": true,
                        },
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
        self.request("textDocument/definition", path, pos, Pending::Definition)
    }

    fn type_definition(&mut self, path: &Path, pos: LineCol) -> u64 {
        self.request(
            "textDocument/typeDefinition",
            path,
            pos,
            Pending::Definition,
        )
    }

    // Several answers are usual (each impl of a trait): listed as references are.
    fn implementation(&mut self, path: &Path, pos: LineCol) -> u64 {
        self.request(
            "textDocument/implementation",
            path,
            pos,
            Pending::References,
        )
    }

    fn references(&mut self, path: &Path, pos: LineCol) -> u64 {
        let mut params = self.position_params(path, pos);
        params["context"] = json!({"includeDeclaration": true});
        self.send_request("textDocument/references", params, Pending::References)
    }

    fn document_symbols(&mut self, path: &Path) -> u64 {
        let params = json!({"textDocument": {"uri": path_to_uri(path)}});
        let kind = Pending::Symbols(path.to_path_buf());
        self.send_request("textDocument/documentSymbol", params, kind)
    }

    fn folding_ranges(&mut self, path: &Path) -> u64 {
        let params = json!({"textDocument": {"uri": path_to_uri(path)}});
        self.send_request("textDocument/foldingRange", params, Pending::FoldingRanges)
    }

    fn selection_ranges(&mut self, path: &Path, positions: &[LineCol]) -> u64 {
        let encoding = self.shared.encoding();
        let positions: Vec<Value> = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            positions
                .iter()
                .map(|p| {
                    let line = lines.get(p.line).copied().unwrap_or("");
                    json!({"line": p.line, "character": encoding.to_protocol(line, p.col)})
                })
                .collect()
        });
        let params = json!({"textDocument": {"uri": path_to_uri(path)}, "positions": positions});
        let kind = Pending::SelectionRanges(path.to_path_buf());
        self.send_request("textDocument/selectionRange", params, kind)
    }

    fn code_actions(
        &mut self,
        path: &Path,
        range: std::ops::Range<LineCol>,
        problems: &[Diagnostic],
    ) -> u64 {
        let encoding = self.shared.encoding();
        let at = |lines: &[&str], p: LineCol| {
            let character = encoding.to_protocol(lines.get(p.line).copied().unwrap_or(""), p.col);
            json!({"line": p.line, "character": character})
        };
        let (range, diagnostics) = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            let span = |r: &std::ops::Range<LineCol>| {
                json!({"start": at(&lines, r.start), "end": at(&lines, r.end)})
            };
            let diagnostics: Vec<Value> = problems
                .iter()
                .map(|d| {
                    json!({
                        "range": span(&d.range),
                        "severity": match d.severity {
                            Severity::Error => 1,
                            Severity::Warning => 2,
                            Severity::Information => 3,
                            Severity::Hint => 4,
                        },
                        "message": d.message,
                        "source": d.source,
                    })
                })
                .collect();
            (span(&range), diagnostics)
        });
        let params = json!({
            "textDocument": {"uri": path_to_uri(path)},
            "range": range,
            "context": {"diagnostics": diagnostics, "triggerKind": 1},
        });
        self.send_request("textDocument/codeAction", params, Pending::CodeActions)
    }

    fn workspace_symbols(&mut self, query: &str) -> u64 {
        let params = json!({ "query": query });
        self.send_request("workspace/symbol", params, Pending::WorkspaceSymbols)
    }

    fn completion(&mut self, path: &Path, pos: LineCol) -> u64 {
        let pending = Pending::Completion(path.to_path_buf());
        self.request("textDocument/completion", path, pos, pending)
    }

    fn hover(&mut self, path: &Path, pos: LineCol) -> u64 {
        self.request("textDocument/hover", path, pos, Pending::Hover)
    }

    fn signature_help(&mut self, path: &Path, pos: LineCol) -> u64 {
        self.request("textDocument/signatureHelp", path, pos, Pending::Signature)
    }

    fn format(&mut self, path: &Path, tab_size: usize, spaces: bool) -> u64 {
        let params = json!({
            "textDocument": {"uri": path_to_uri(path)},
            "options": {"tabSize": tab_size, "insertSpaces": spaces},
        });
        let kind = Pending::Format(path.to_path_buf());
        self.send_request("textDocument/formatting", params, kind)
    }

    fn rename(&mut self, path: &Path, pos: LineCol, new_name: &str) -> u64 {
        let mut params = self.position_params(path, pos);
        params["newName"] = json!(new_name);
        self.send_request("textDocument/rename", params, Pending::Rename)
    }
}

impl LspClient {
    /// A request about one position in a document.
    fn request(&mut self, method: &str, path: &Path, pos: LineCol, kind: Pending) -> u64 {
        let params = self.position_params(path, pos);
        self.send_request(method, params, kind)
    }

    fn position_params(&self, path: &Path, pos: LineCol) -> Value {
        let encoding = self.shared.encoding();
        let character = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            encoding.to_protocol(lines.get(pos.line).copied().unwrap_or(""), pos.col)
        });
        json!({
            "textDocument": {"uri": path_to_uri(path)},
            "position": {"line": pos.line, "character": character},
        })
    }

    fn send_request(&mut self, method: &str, params: Value, kind: Pending) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        if let Ok(mut pending) = self.shared.pending.lock() {
            pending.insert(id, (kind, message.clone(), 1));
        }
        self.send(message);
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
        let Some((kind, request, tries)) = self
            .shared
            .pending
            .lock()
            .ok()
            .and_then(|mut p| p.remove(&id))
        else {
            return;
        };
        // ContentModified: the server's view changed (an edit, or the project
        // finished loading) while it worked; the spec says to ask again.
        if m["error"]["code"].as_i64() == Some(CONTENT_MODIFIED) && tries < 3 {
            if let Ok(mut pending) = self.shared.pending.lock() {
                pending.insert(id, (kind, request.clone(), tries + 1));
            }
            let _ = self.replies.send(request);
            return;
        }
        // Errors of edits are worth a message; other errors count as an empty answer.
        if let Some(message) = m["error"]["message"].as_str()
            && matches!(kind, Pending::Format(_) | Pending::Rename)
        {
            (self.on_event)(LanguageEvent::Failed(id, message.to_string()));
            return;
        }
        let result = &m["result"];
        let event = match kind {
            Pending::Definition => LanguageEvent::Definition(id, self.locations(result)),
            Pending::References => {
                let mut found = self.locations(result);
                found.sort_by(|a, b| {
                    (&a.path, a.pos.line, a.pos.col).cmp(&(&b.path, b.pos.line, b.pos.col))
                });
                LanguageEvent::References(id, found)
            }
            Pending::Symbols(path) => LanguageEvent::Symbols(id, self.symbols(&path, result)),
            Pending::FoldingRanges => LanguageEvent::FoldingRanges(id, folding_ranges(result)),
            Pending::SelectionRanges(path) => {
                LanguageEvent::SelectionRanges(id, self.selection_ranges(&path, result))
            }
            Pending::CodeActions => LanguageEvent::CodeActions(id, self.code_action_list(result)),
            Pending::WorkspaceSymbols => {
                LanguageEvent::WorkspaceSymbols(id, self.workspace_symbols(result))
            }
            Pending::Completion(path) => {
                LanguageEvent::Completion(id, self.completions(&path, result))
            }
            Pending::Hover => LanguageEvent::Hover(id, hover_text(result)),
            Pending::Signature => LanguageEvent::Signature(id, signature(result)),
            Pending::Format(path) => {
                let edits = result.as_array().map_or(&[][..], Vec::as_slice);
                let edits = self.text_edits(&path, edits);
                LanguageEvent::Edits(id, vec![(path, edits)])
            }
            Pending::Rename => LanguageEvent::Edits(id, self.workspace_edit(result)),
        };
        (self.on_event)(event);
    }

    fn text_edits(&self, path: &Path, edits: &[Value]) -> Vec<TextEdit> {
        let encoding = self.shared.encoding();
        self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            edits
                .iter()
                .filter_map(|e| {
                    let at = |p: &Value| point(&lines, encoding, p);
                    Some(TextEdit {
                        range: at(&e["range"]["start"])?..at(&e["range"]["end"])?,
                        text: e["newText"].as_str()?.to_string(),
                    })
                })
                .collect()
        })
    }

    /// `changes` (uri → edits) or `documentChanges` (text document edits).
    // LIMIT: file creates, renames and deletes in `documentChanges` are skipped.
    fn workspace_edit(&self, edit: &Value) -> Vec<(PathBuf, Vec<TextEdit>)> {
        let mut files: Vec<(PathBuf, Vec<TextEdit>)> = Vec::new();
        let mut add = |uri: Option<&str>, edits: &Value| {
            let Some(path) = uri.and_then(uri_to_path) else {
                return;
            };
            let edits = self.text_edits(&path, edits.as_array().map_or(&[][..], Vec::as_slice));
            files.push((path, edits));
        };
        if let Some(changes) = edit["changes"].as_object() {
            for (uri, edits) in changes {
                add(Some(uri), edits);
            }
        }
        for change in edit["documentChanges"].as_array().into_iter().flatten() {
            if change.get("edits").is_some() {
                add(change["textDocument"]["uri"].as_str(), &change["edits"]);
            }
        }
        files
    }

    /// `CompletionList` or `CompletionItem[]`.
    fn completions(&self, path: &Path, result: &Value) -> Completions {
        let (incomplete, items) = match result {
            Value::Array(items) => (false, items.as_slice()),
            list => (
                list["isIncomplete"].as_bool().unwrap_or(false),
                list["items"].as_array().map_or(&[][..], Vec::as_slice),
            ),
        };
        let encoding = self.shared.encoding();
        let items = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            items
                .iter()
                .filter_map(|i| {
                    let label = i["label"].as_str()?.to_string();
                    let edit = &i["textEdit"];
                    // TextEdit has `range`; InsertReplaceEdit has `insert` and `replace`.
                    let range = edit.get("range").or(edit.get("insert"));
                    let replace = range.and_then(|r| {
                        Some(
                            point(&lines, encoding, &r["start"])?
                                ..point(&lines, encoding, &r["end"])?,
                        )
                    });
                    let raw = edit["newText"]
                        .as_str()
                        .or(i["insertText"].as_str())
                        .unwrap_or(&label);
                    let insert = if i["insertTextFormat"].as_u64() == Some(2) {
                        plain_snippet(raw)
                    } else {
                        raw.to_string()
                    };
                    Some(CompletionItem {
                        kind: completion_kind(i["kind"].as_u64()),
                        detail: i["detail"].as_str().map(str::to_string),
                        sort: i["sortText"].as_str().unwrap_or(&label).to_string(),
                        filter: i["filterText"].as_str().unwrap_or(&label).to_string(),
                        insert,
                        replace,
                        label,
                    })
                })
                .collect()
        });
        Completions { incomplete, items }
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

    /// `Location`, `Location[]` or `LocationLink[]`; null means none. Each
    /// file is read once, however many locations it holds (references).
    fn locations(&self, result: &Value) -> Vec<Location> {
        let items = match result {
            Value::Array(a) => a.iter().collect(),
            Value::Null => Vec::new(),
            single => vec![single],
        };
        let encoding = self.shared.encoding();
        // Grouped by file in first-seen order; within a file, in answer order.
        let mut files: Vec<(PathBuf, Vec<&Value>)> = Vec::new();
        for l in items {
            let Some(path) = l["uri"]
                .as_str()
                .or(l["targetUri"].as_str())
                .and_then(uri_to_path)
            else {
                continue;
            };
            let start = if l.get("targetSelectionRange").is_some() {
                &l["targetSelectionRange"]["start"]
            } else {
                &l["range"]["start"]
            };
            match files.iter_mut().find(|(p, _)| *p == path) {
                Some((_, starts)) => starts.push(start),
                None => files.push((path, vec![start])),
            }
        }
        let mut out = Vec::new();
        for (path, starts) in files {
            let points: Vec<LineCol> = self.shared.with_text(&path, |text| {
                let lines = protocol::lines(text);
                starts
                    .iter()
                    .filter_map(|s| point(&lines, encoding, s))
                    .collect()
            });
            out.extend(points.into_iter().map(|pos| Location {
                path: path.clone(),
                pos,
            }));
        }
        out
    }

    /// `(Command | CodeAction)[]`: the actions that carry edits, preferred
    /// first. Disabled actions and bare commands are dropped.
    // LIMIT: no workspace/executeCommand or codeAction/resolve, so actions that
    // only run a command on the server aren't offered.
    fn code_action_list(&self, result: &Value) -> Vec<CodeAction> {
        let mut actions: Vec<CodeAction> = result
            .as_array()
            .into_iter()
            .flatten()
            .filter(|a| a.get("disabled").is_none())
            .filter_map(|a| {
                let edits = self.workspace_edit(a.get("edit")?);
                (!edits.iter().all(|(_, e)| e.is_empty())).then(|| CodeAction {
                    title: a["title"].as_str().unwrap_or_default().to_string(),
                    kind: a["kind"].as_str().map(Into::into),
                    preferred: a["isPreferred"].as_bool().unwrap_or(false),
                    edits,
                })
            })
            .collect();
        actions.sort_by_key(|a| !a.preferred); // stable: the server's order otherwise
        actions
    }

    /// `SymbolInformation[]` or `WorkspaceSymbol[]`, in the answer's order.
    /// Each file's text is read once to convert positions.
    // LIMIT: a `WorkspaceSymbol` without a range lands on the file's first line;
    // `workspaceSymbol/resolve` would give its position.
    fn workspace_symbols(&self, result: &Value) -> Vec<WorkspaceSymbol> {
        let encoding = self.shared.encoding();
        let items = result.as_array().map_or(&[][..], Vec::as_slice);
        let mut files: Vec<(PathBuf, Vec<(usize, &Value)>)> = Vec::new();
        for (i, item) in items.iter().enumerate() {
            let Some(path) = item["location"]["uri"].as_str().and_then(uri_to_path) else {
                continue;
            };
            match files.iter_mut().find(|(p, _)| *p == path) {
                Some((_, found)) => found.push((i, item)),
                None => files.push((path, vec![(i, item)])),
            }
        }
        let mut out: Vec<(usize, WorkspaceSymbol)> = Vec::new();
        for (path, found) in files {
            let converted: Vec<(usize, WorkspaceSymbol)> = self.shared.with_text(&path, |text| {
                let lines = protocol::lines(text);
                found
                    .iter()
                    .filter_map(|&(i, item)| {
                        let start = &item["location"]["range"]["start"];
                        let pos =
                            point(&lines, encoding, start).unwrap_or(LineCol { line: 0, col: 0 });
                        Some((
                            i,
                            WorkspaceSymbol {
                                name: item["name"].as_str()?.to_string(),
                                container: item["containerName"]
                                    .as_str()
                                    .filter(|c| !c.is_empty())
                                    .map(Into::into),
                                kind: symbol_kind(item["kind"].as_u64()),
                                location: Location {
                                    path: path.clone(),
                                    pos,
                                },
                            },
                        ))
                    })
                    .collect()
            });
            out.extend(converted);
        }
        out.sort_by_key(|(i, _)| *i);
        out.into_iter().map(|(_, s)| s).collect()
    }

    /// `DocumentSymbol[]` (a tree, flattened depth first) or the older flat
    /// `SymbolInformation[]` (sorted by position).
    /// `SelectionRange[]`, each followed up its `parent` chain, flattened.
    fn selection_ranges(&self, path: &Path, result: &Value) -> Vec<std::ops::Range<LineCol>> {
        let encoding = self.shared.encoding();
        self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            let mut out = Vec::new();
            for mut r in result.as_array().into_iter().flatten() {
                // A chain is short (a few dozen at most); the bound guards a cycle.
                for _ in 0..256 {
                    if let (Some(start), Some(end)) = (
                        point(&lines, encoding, &r["range"]["start"]),
                        point(&lines, encoding, &r["range"]["end"]),
                    ) {
                        out.push(start..end);
                    }
                    match r.get("parent") {
                        Some(parent) if parent.is_object() => r = parent,
                        _ => break,
                    }
                }
            }
            out
        })
    }

    fn symbols(&self, path: &Path, result: &Value) -> Vec<DocumentSymbol> {
        fn walk(
            v: &Value,
            depth: usize,
            lines: &[&str],
            encoding: Encoding,
            out: &mut Vec<DocumentSymbol>,
        ) {
            let whole = if v.get("location").is_some() {
                &v["location"]["range"]
            } else {
                &v["range"]
            };
            let range = if v.get("selectionRange").is_some() {
                &v["selectionRange"]
            } else {
                whole
            };
            if let (Some(name), Some(pos)) =
                (v["name"].as_str(), point(lines, encoding, &range["start"]))
            {
                let start = point(lines, encoding, &whole["start"]).unwrap_or(pos);
                let end = point(lines, encoding, &whole["end"]).unwrap_or(pos);
                out.push(DocumentSymbol {
                    name: name.to_string(),
                    detail: v["detail"]
                        .as_str()
                        .filter(|d| !d.is_empty())
                        .map(Into::into),
                    kind: symbol_kind(v["kind"].as_u64()),
                    pos,
                    range: start..end,
                    depth,
                });
            }
            for child in v["children"].as_array().into_iter().flatten() {
                walk(child, depth + 1, lines, encoding, out);
            }
        }
        let encoding = self.shared.encoding();
        let items = result.as_array().map_or(&[][..], Vec::as_slice);
        let mut out = self.shared.with_text(path, |text| {
            let lines = protocol::lines(text);
            let mut out = Vec::new();
            for item in items {
                walk(item, 0, &lines, encoding, &mut out);
            }
            out
        });
        if items.iter().any(|i| i.get("location").is_some()) {
            out.sort_by_key(|s| (s.pos.line, s.pos.col));
        }
        out
    }
}

const CONTENT_MODIFIED: i64 = -32801;

/// LSP's SymbolKind, coarsened to the icons completions use.
fn symbol_kind(kind: Option<u64>) -> CompletionKind {
    use CompletionKind as K;
    match kind {
        Some(2..=4) => K::Module,
        Some(5 | 23 | 26) => K::Type,
        Some(6 | 9 | 12) => K::Function,
        Some(7 | 8 | 20) => K::Field,
        Some(10 | 22) => K::Enum,
        Some(11) => K::Interface,
        Some(13) => K::Variable,
        Some(14) => K::Constant,
        _ => K::Other,
    }
}

fn completion_kind(kind: Option<u64>) -> CompletionKind {
    use CompletionKind as K;
    match kind {
        Some(2..=4) => K::Function,
        Some(5 | 10) => K::Field,
        Some(6) => K::Variable,
        Some(7 | 22 | 25) => K::Type,
        Some(8) => K::Interface,
        Some(9) => K::Module,
        Some(13 | 20) => K::Enum,
        Some(14) => K::Keyword,
        Some(15) => K::Snippet,
        Some(21) => K::Constant,
        _ => K::Other,
    }
}

/// Snippet syntax to plain text: `${1:name}` → `name`, `$1`/`$0` dropped, `\$` → `$`.
// LIMIT: placeholders become plain text; tab-stops need a snippet session in the editor.
fn plain_snippet(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => out.extend(chars.next()),
            '$' if chars.peek() == Some(&'{') => {
                chars.next();
                // Skip the tab-stop number and the colon, keep the default text.
                while chars.next_if(char::is_ascii_digit).is_some() {}
                chars.next_if_eq(&':');
                let mut depth = 1;
                for c in chars.by_ref() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    out.push(c);
                }
            }
            '$' if chars.peek().is_some_and(char::is_ascii_digit) => {
                while chars.next_if(char::is_ascii_digit).is_some() {}
            }
            c => out.push(c),
        }
    }
    out
}

/// The active signature, with its active parameter found by its label text.
fn signature(help: &Value) -> Option<SignatureHelp> {
    let signatures = help["signatures"].as_array()?;
    let index = help["activeSignature"].as_u64().unwrap_or(0) as usize;
    let sig = signatures.get(index).or(signatures.first())?;
    let label = sig["label"].as_str()?.to_string();
    let param = sig["activeParameter"]
        .as_u64()
        .or(help["activeParameter"].as_u64())
        .unwrap_or(0) as usize;
    let active = sig["parameters"][param]["label"].as_str().and_then(|p| {
        let byte = label.find(p)?;
        let start = label[..byte].chars().count();
        Some(start..start + p.chars().count())
    });
    let documentation = match &sig["documentation"] {
        Value::String(s) => Some(s.clone()),
        doc => doc["value"].as_str().map(str::to_string),
    }
    .filter(|d| !d.trim().is_empty());
    Some(SignatureHelp {
        label,
        active,
        documentation,
    })
}

/// Hover `contents`: MarkupContent, a MarkedString, or a list of them.
fn hover_text(result: &Value) -> Option<String> {
    fn marked(v: &Value) -> Option<String> {
        match v {
            Value::String(s) => Some(s.clone()),
            v if v.get("language").is_some() => Some(format!(
                "```{}\n{}\n```",
                v["language"].as_str()?,
                v["value"].as_str()?
            )),
            v => v["value"].as_str().map(str::to_string),
        }
    }
    let contents = &result["contents"];
    let text = match contents {
        Value::Array(parts) => parts
            .iter()
            .filter_map(marked)
            .collect::<Vec<_>>()
            .join("\n\n"),
        v => marked(v)?,
    };
    (!text.trim().is_empty()).then_some(text)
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

/// `FoldingRange[]` as (start line, end line); lines need no encoding.
fn folding_ranges(result: &Value) -> Vec<(usize, usize)> {
    let line = |v: &Value| v.as_u64().and_then(|l| usize::try_from(l).ok());
    result
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| Some((line(&r["startLine"])?, line(&r["endLine"])?)))
        .collect()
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
    fn code_actions_with_edits_preferred_first() {
        let (mut r, events, _) = reader();
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(4, (Pending::CodeActions, Value::Null, 1));
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert("/p/a.rs".into(), "let x = 1;\n".into());
        let edit = |text: &str| {
            json!({"changes": {"file:///p/a.rs": [{
                "range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 5}},
                "newText": text,
            }]}})
        };
        r.handle(json!({"jsonrpc": "2.0", "id": 4, "result": [
            {"title": "Run command", "command": "rust-analyzer.run"},
            {"title": "Rename to _x", "kind": "refactor.rewrite", "edit": edit("_x")},
            {"title": "Disabled", "kind": "refactor", "edit": edit("y"), "disabled": {"reason": "no"}},
            {"title": "Prefix with _", "kind": "quickfix", "isPreferred": true, "edit": edit("_x")},
            {"title": "Needs resolve", "kind": "refactor", "data": {}},
        ]}));
        let LanguageEvent::CodeActions(4, actions) = events.recv().unwrap() else {
            unreachable!()
        };
        let titles: Vec<_> = actions.iter().map(|a| a.title.as_str()).collect();
        assert_eq!(titles, ["Prefix with _", "Rename to _x"]);
        assert!(actions[0].preferred);
        assert_eq!(actions[0].kind.as_deref(), Some("quickfix"));
        let (path, edits) = &actions[0].edits[0];
        assert_eq!(path, &PathBuf::from("/p/a.rs"));
        assert_eq!(edits[0].text, "_x");
        assert_eq!(edits[0].range.start, LineCol { line: 0, col: 4 });
    }

    #[test]
    fn workspace_symbols_keep_the_server_order() {
        let (mut r, events, _) = reader();
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(7, (Pending::WorkspaceSymbols, Value::Null, 1));
        let mut texts = r.shared.texts.lock().unwrap();
        texts.insert(
            "/p/a.rs".into(),
            "struct Foo;
"
            .into(),
        );
        texts.insert(
            "/p/b.rs".into(),
            "fn foo() {}
"
            .into(),
        );
        drop(texts);
        let at = |line, character| json!({"start": {"line": line, "character": character}, "end": {"line": line, "character": character + 1}});
        r.handle(json!({"jsonrpc": "2.0", "id": 7, "result": [
            {"name": "foo", "kind": 12, "location": {"uri": "file:///p/b.rs", "range": at(0, 3)}},
            {"name": "Foo", "kind": 23, "containerName": "a", "location": {"uri": "file:///p/a.rs", "range": at(0, 7)}},
            // A WorkspaceSymbol without a range: the file's start.
            {"name": "foo2", "kind": 12, "location": {"uri": "file:///p/b.rs"}},
            {"name": "nowhere", "kind": 12, "location": {}},
        ]}));
        let LanguageEvent::WorkspaceSymbols(7, found) = events.recv().unwrap() else {
            unreachable!()
        };
        let got: Vec<_> = found
            .iter()
            .map(|s| {
                (
                    s.name.as_str(),
                    s.container.as_deref(),
                    s.location.path.to_str().unwrap(),
                    s.location.pos,
                )
            })
            .collect();
        let lc = |line, col| LineCol { line, col };
        assert_eq!(
            got,
            [
                ("foo", None, "/p/b.rs", lc(0, 3)),
                ("Foo", Some("a"), "/p/a.rs", lc(0, 7)),
                ("foo2", None, "/p/b.rs", lc(0, 0)),
            ]
        );
        assert_eq!(found[1].kind, CompletionKind::Type);
    }

    #[test]
    fn selection_ranges_follow_their_parents() {
        let (mut r, events, _) = reader();
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert("/p/a.c".into(), "int x = a + b;\n".into());
        r.shared.pending.lock().unwrap().insert(
            5,
            (Pending::SelectionRanges("/p/a.c".into()), Value::Null, 1),
        );
        let range = |s: u64, e: u64| json!({"start": {"line": 0, "character": s}, "end": {"line": 0, "character": e}});
        r.handle(json!({"jsonrpc": "2.0", "id": 5, "result": [
            {"range": range(8, 9), "parent": {"range": range(8, 13), "parent": {"range": range(0, 14)}}},
        ]}));
        let at = |col| LineCol { line: 0, col };
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::SelectionRanges(5, vec![at(8)..at(9), at(8)..at(13), at(0)..at(14)])
        );
    }

    #[test]
    fn folding_ranges_are_lines() {
        let (mut r, events, _) = reader();
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(4, (Pending::FoldingRanges, Value::Null, 1));
        r.handle(json!({"jsonrpc": "2.0", "id": 4, "result": [
            {"startLine": 0, "endLine": 2, "kind": "comment"},
            {"startLine": 3, "startCharacter": 8, "endLine": 4},
            {"startLine": 5},
        ]}));
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::FoldingRanges(4, vec![(0, 2), (3, 4)])
        );
    }

    #[test]
    fn references_and_symbols() {
        let (mut r, events, _) = reader();
        for (id, kind) in [
            (1, Pending::References),
            (2, Pending::Symbols("/p/a.rs".into())),
            (3, Pending::Symbols("/p/a.rs".into())),
        ] {
            r.shared
                .pending
                .lock()
                .unwrap()
                .insert(id, (kind, Value::Null, 1));
        }
        let mut texts = r.shared.texts.lock().unwrap();
        texts.insert(
            "/p/a.rs".into(),
            "struct S;\nimpl S {\n    fn go() {}\n}\n".into(),
        );
        texts.insert("/p/b.rs".into(), "use a::S;\n".into());
        drop(texts);
        let at = |line, character| json!({"start": {"line": line, "character": character}, "end": {"line": line, "character": character + 1}});
        r.handle(json!({"jsonrpc": "2.0", "id": 1, "result": [
            {"uri": "file:///p/b.rs", "range": at(0, 7)},
            {"uri": "file:///p/a.rs", "range": at(1, 5)},
            {"uri": "file:///p/a.rs", "range": at(0, 7)},
        ]}));
        let loc = |p: &str, line, col| Location {
            path: p.into(),
            pos: LineCol { line, col },
        };
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::References(
                1,
                vec![
                    loc("/p/a.rs", 0, 7),
                    loc("/p/a.rs", 1, 5),
                    loc("/p/b.rs", 0, 7)
                ]
            )
        );
        // A tree of DocumentSymbol, flattened with depths.
        r.handle(json!({"jsonrpc": "2.0", "id": 2, "result": [
            {"name": "S", "kind": 23, "range": at(0, 0), "selectionRange": at(0, 7)},
            {"name": "impl S", "kind": 19, "range": at(1, 0), "selectionRange": at(1, 5), "children": [
                {"name": "go", "detail": "fn()", "kind": 12, "range": at(2, 4), "selectionRange": at(2, 7)},
            ]},
        ]}));
        let LanguageEvent::Symbols(2, symbols) = events.recv().unwrap() else {
            unreachable!()
        };
        let summary: Vec<_> = symbols
            .iter()
            .map(|s| (s.name.as_str(), s.depth, s.pos.line, s.kind))
            .collect();
        assert_eq!(
            summary,
            [
                ("S", 0, 0, CompletionKind::Type),
                ("impl S", 0, 1, CompletionKind::Other),
                ("go", 1, 2, CompletionKind::Function)
            ]
        );
        // The whole range (here `at(2, 4)`), apart from where the name is.
        assert_eq!(symbols[2].range.start, LineCol { line: 2, col: 4 });
        assert_eq!(symbols[2].range.end, LineCol { line: 2, col: 5 });
        assert_eq!(symbols[2].pos, LineCol { line: 2, col: 7 });
        assert_eq!(symbols[2].detail.as_deref(), Some("fn()"));
        // Flat SymbolInformation comes back in document order.
        r.handle(json!({"jsonrpc": "2.0", "id": 3, "result": [
            {"name": "go", "kind": 12, "location": {"uri": "file:///p/a.rs", "range": at(2, 7)}},
            {"name": "S", "kind": 23, "location": {"uri": "file:///p/a.rs", "range": at(0, 7)}},
        ]}));
        let LanguageEvent::Symbols(3, symbols) = events.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(
            symbols.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["S", "go"]
        );
    }

    #[test]
    fn definition_answers_and_server_requests() {
        let (mut r, events, replies) = reader();
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(7, (Pending::Definition, Value::Null, 1));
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

    /// References and the outline against a real clangd, when
    /// VERDIGRIS_TEST_CLANGD names one (it needs no project setup).
    #[test]
    fn clangd_references_and_symbols() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_CLANGD") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("verdigris-clangd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("a.c");
        let text =
            "int target(void) { return 1; }\nint main(void) { return target() + target(); }\n";
        std::fs::write(&file, text).unwrap();
        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "clangd",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let refs = client.references(&file, LineCol { line: 0, col: 5 });
        let symbols = client.document_symbols(&file);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let (mut found, mut outline) = (None, None);
        while (found.is_none() || outline.is_none()) && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(LanguageEvent::References(i, locs)) if i == refs => found = Some(locs),
                Ok(LanguageEvent::Symbols(i, s)) if i == symbols => outline = Some(s),
                Ok(LanguageEvent::Exited(why)) => panic!("{why}"),
                _ => {}
            }
        }
        let lines: Vec<(usize, usize)> = found
            .unwrap()
            .iter()
            .map(|l| (l.pos.line, l.pos.col))
            .collect();
        assert_eq!(
            lines,
            [(0, 4), (1, 24), (1, 35)],
            "the declaration and two calls"
        );
        let names: Vec<String> = outline.unwrap().into_iter().map(|s| s.name).collect();
        assert_eq!(names, ["target", "main"]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Implementations and type definitions against a real clangd when
    /// VERDIGRIS_TEST_CLANGD names one.
    #[test]
    fn clangd_implementation_and_type_definition() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_CLANGD") else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("verdigris-clangd-impl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("a.cpp");
        let text = "struct A { virtual void f(); };\nstruct B : A { void f() override; };\nB b;\n";
        std::fs::write(&file, text).unwrap();
        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "clangd",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let implementation = client.implementation(&file, LineCol { line: 0, col: 24 });
        let typedef = client.type_definition(&file, LineCol { line: 2, col: 2 });
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let (mut impls, mut types) = (None, None);
        while (impls.is_none() || types.is_none()) && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(LanguageEvent::References(i, l)) if i == implementation => impls = Some(l),
                Ok(LanguageEvent::Definition(i, l)) if i == typedef => types = Some(l),
                Ok(LanguageEvent::Exited(why)) => panic!("{why}"),
                _ => {}
            }
        }
        let lines = |l: Vec<Location>| l.iter().map(|l| l.pos.line).collect::<Vec<_>>();
        assert_eq!(lines(impls.unwrap()), [1], "B::f implements A::f");
        assert_eq!(lines(types.unwrap()), [1], "b is a B");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Selection ranges against a real clangd when VERDIGRIS_TEST_CLANGD names one.
    #[test]
    fn clangd_selection_ranges() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_CLANGD") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("verdigris-clangd-sel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("a.c");
        let text = "int f(int a, int b) {\n  int x = a + b;\n  return x;\n}\n";
        std::fs::write(&file, text).unwrap();
        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "clangd",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let id = client.selection_ranges(&file, &[LineCol { line: 1, col: 10 }]);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut ranges = None;
        while ranges.is_none() && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(LanguageEvent::SelectionRanges(i, r)) if i == id => ranges = Some(r),
                Ok(LanguageEvent::Exited(why)) => panic!("{why}"),
                _ => {}
            }
        }
        let lines: Vec<&str> = text.lines().collect();
        let shown: Vec<String> = ranges
            .unwrap()
            .iter()
            .filter(|r| r.start.line == 1 && r.end.line == 1)
            .map(|r| lines[1][r.start.col..r.end.col].to_string())
            .collect();
        assert!(shown.contains(&"a + b".to_string()), "{shown:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Folding ranges against a real clangd when VERDIGRIS_TEST_CLANGD names one.
    #[test]
    fn clangd_folding_ranges() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_CLANGD") else {
            return;
        };
        let dir =
            std::env::temp_dir().join(format!("verdigris-clangd-fold-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("a.c");
        let text = "int main(void) {\n  int a = 1;\n  return a;\n}\n";
        std::fs::write(&file, text).unwrap();
        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "clangd",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let id = client.folding_ranges(&file);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let mut ranges = None;
        while ranges.is_none() && std::time::Instant::now() < deadline {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(LanguageEvent::FoldingRanges(i, r)) if i == id => ranges = Some(r),
                Ok(LanguageEvent::Exited(why)) => panic!("{why}"),
                _ => {}
            }
        }
        // The body's lines, the closing brace's line left out (lineFoldingOnly).
        assert_eq!(ranges.unwrap(), [(0, 2)]);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Quick fixes and workspace symbols against a real clangd when
    /// VERDIGRIS_TEST_CLANGD names one.
    #[test]
    fn clangd_quick_fix_and_workspace_symbols() {
        let Ok(program) = std::env::var("VERDIGRIS_TEST_CLANGD") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("verdigris-clangd-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = std::fs::canonicalize(&dir).unwrap().join("a.c");
        let text = "int answer(void) { return 42 }\n";
        std::fs::write(&file, text).unwrap();
        let (tx, rx) = mpsc::channel();
        let spec = ServerSpec {
            name: "clangd",
            program,
            args: &[],
        };
        let mut client = LspClient::start(&spec, &dir, move |e| {
            let _ = tx.send(e);
        })
        .unwrap();
        client.did_open(&file, 1, text.into());
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let wait = |pred: &mut dyn FnMut(LanguageEvent) -> bool| {
            while std::time::Instant::now() < deadline {
                if let Ok(e) = rx.recv_timeout(std::time::Duration::from_secs(1))
                    && pred(e)
                {
                    return true;
                }
            }
            false
        };
        let mut problems = Vec::new();
        assert!(wait(&mut |e| match e {
            LanguageEvent::Diagnostics(p, ds) if p == file && !ds.is_empty() => {
                problems = ds;
                true
            }
            _ => false,
        }));
        let range = problems[0].range.clone();
        let id = client.code_actions(&file, range, &problems);
        let mut actions = Vec::new();
        assert!(wait(&mut |e| match e {
            LanguageEvent::CodeActions(i, a) if i == id => {
                actions = a;
                true
            }
            _ => false,
        }));
        let fix = actions
            .iter()
            .find(|a| a.title.contains(';'))
            .expect("insert ';'");
        assert_eq!(fix.edits[0].1[0].text, ";");
        let id = client.workspace_symbols("answ");
        let mut found = Vec::new();
        assert!(wait(&mut |e| match e {
            LanguageEvent::WorkspaceSymbols(i, s) if i == id => {
                found = s;
                true
            }
            _ => false,
        }));
        assert!(
            found
                .iter()
                .any(|s| s.name == "answer" && s.location.path == file),
            "{found:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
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
        // Hover on the call; then, after typing "tar" (a change cancels
        // requests in flight, so it waits), completion.
        let hover_id = client.hover(&file, at);
        let mut hover = None;
        while hover.is_none() && std::time::Instant::now() < deadline {
            if let Ok(LanguageEvent::Hover(i, text)) =
                rx.recv_timeout(std::time::Duration::from_secs(1))
                && i == hover_id
            {
                hover = Some(text);
            }
        }
        let typed = "fn target() {}\nfn main() { target(); let x: u32 = \"no\"; tar }\n";
        client.did_change(&file, 2, typed.into());
        let completion_id = client.completion(&file, LineCol { line: 1, col: 44 });
        let mut labels = None;
        while labels.is_none() && std::time::Instant::now() < deadline {
            if let Ok(LanguageEvent::Completion(i, list)) =
                rx.recv_timeout(std::time::Duration::from_secs(1))
                && i == completion_id
            {
                labels = Some(list.items.into_iter().map(|c| c.label).collect::<Vec<_>>());
            }
        }
        // Rename, format and signature help on a fresh text.
        let text3 = "fn target(n: u32) {}\nfn main() {  target(1); target(2 ) }\n";
        client.did_change(&file, 3, text3.into());
        let ids = [
            client.rename(&file, LineCol { line: 0, col: 3 }, "aim"),
            client.format(&file, 4, true),
            client.signature_help(&file, LineCol { line: 1, col: 32 }),
        ];
        let (mut renamed, mut formatted, mut signature) = (None, None, None);
        while (renamed.is_none() || formatted.is_none() || signature.is_none())
            && std::time::Instant::now() < deadline
        {
            match rx.recv_timeout(std::time::Duration::from_secs(1)) {
                Ok(LanguageEvent::Edits(i, files)) if i == ids[0] => renamed = Some(files),
                Ok(LanguageEvent::Edits(i, files)) if i == ids[1] => formatted = Some(files),
                Ok(LanguageEvent::Signature(i, help)) if i == ids[2] => signature = Some(help),
                Ok(LanguageEvent::Failed(i, why)) if ids.contains(&i) => panic!("{why}"),
                _ => {}
            }
        }
        drop(client);
        let _ = std::fs::remove_dir_all(&dir);
        let renamed = renamed.expect("rename");
        assert_eq!(renamed[0].1.len(), 3, "{renamed:?}"); // the definition and two calls
        assert!(renamed[0].1.iter().all(|e| e.text == "aim"));
        assert!(!formatted.expect("format")[0].1.is_empty());
        let signature = signature.expect("signature").expect("some signature");
        assert!(signature.label.contains("n: u32"), "{signature:?}");
        assert!(
            hover
                .clone()
                .flatten()
                .is_some_and(|h| h.contains("fn target")),
            "hover: {hover:?}"
        );
        assert!(
            labels.is_some_and(|l| l.iter().any(|l| l.starts_with("target"))),
            "completion"
        );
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
    fn completion_and_hover_answers() {
        let (mut r, events, replies) = reader();
        let path = PathBuf::from("/p/c.rs");
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert(path.clone(), "fn f() { s.le }\n".into());
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(3, (Pending::Completion(path.clone()), Value::Null, 1));
        r.handle(json!({"jsonrpc": "2.0", "id": 3, "result": {"isIncomplete": true, "items": [
            {"label": "len", "kind": 2, "detail": "fn len(&self) -> usize", "sortText": "1",
             "textEdit": {"range": {"start": {"line": 0, "character": 11}, "end": {"line": 0, "character": 13}},
                          "newText": "len()"}},
            {"label": "push", "insertText": "push(${1:value})$0", "insertTextFormat": 2},
        ]}}));
        let LanguageEvent::Completion(3, list) = events.recv().unwrap() else {
            unreachable!()
        };
        assert!(list.incomplete);
        assert_eq!(list.items[0].insert, "len()");
        assert_eq!(list.items[0].kind, CompletionKind::Function);
        assert_eq!(
            list.items[0].replace,
            Some(LineCol { line: 0, col: 11 }..LineCol { line: 0, col: 13 })
        );
        assert_eq!(list.items[1].insert, "push(value)");
        assert_eq!(list.items[1].sort, "push");

        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(4, (Pending::Hover, Value::Null, 1));
        r.handle(json!({"jsonrpc": "2.0", "id": 4, "result": {
            "contents": {"kind": "markdown", "value": "```rust\nfn len(&self)\n```"}}}));
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::Hover(4, Some("```rust\nfn len(&self)\n```".into()))
        );
        r.shared
            .pending
            .lock()
            .unwrap()
            .insert(5, (Pending::Hover, json!({"id": 5}), 1));
        // Content modified: sent again (same id) instead of answered.
        r.handle(json!({"jsonrpc": "2.0", "id": 5,
            "error": {"code": -32801, "message": "content modified"}}));
        assert_eq!(replies.try_recv().unwrap(), json!({"id": 5}));
        assert!(events.try_recv().is_err());
        r.handle(json!({"jsonrpc": "2.0", "id": 5, "result": null}));
        assert_eq!(events.recv().unwrap(), LanguageEvent::Hover(5, None));
    }

    #[test]
    fn edits_signatures_and_failures() {
        let (mut r, events, _) = reader();
        let a = PathBuf::from("/p/a.rs");
        r.shared
            .texts
            .lock()
            .unwrap()
            .insert(a.clone(), "let 😀x = 1;\n".into());
        let pend = |r: &Reader, id, kind| {
            r.shared
                .pending
                .lock()
                .unwrap()
                .insert(id, (kind, Value::Null, 1));
        };
        // Rename through `changes`; UTF-16 columns (the emoji is 2 units).
        pend(&r, 1, Pending::Rename);
        r.handle(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"changes": {"file:///p/a.rs": [
            {"range": {"start": {"line": 0, "character": 6}, "end": {"line": 0, "character": 7}},
             "newText": "y"}]}}}),
        );
        let LanguageEvent::Edits(1, files) = events.recv().unwrap() else {
            unreachable!()
        };
        assert_eq!(files[0].0, a);
        assert_eq!(
            files[0].1,
            [TextEdit {
                range: LineCol { line: 0, col: 5 }..LineCol { line: 0, col: 6 },
                text: "y".into()
            }]
        );
        // Formatting answers plain TextEdit[]; failures carry the server's message.
        pend(&r, 2, Pending::Format(a.clone()));
        r.handle(json!({"jsonrpc": "2.0", "id": 2, "result": null}));
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::Edits(2, vec![(a, vec![])])
        );
        pend(&r, 3, Pending::Rename);
        r.handle(json!({"jsonrpc": "2.0", "id": 3, "error": {"code": -32602, "message": "No references found"}}));
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::Failed(3, "No references found".into())
        );
        pend(&r, 4, Pending::Signature);
        r.handle(
            json!({"jsonrpc": "2.0", "id": 4, "result": {"signatures": [{
            "label": "fn scale(&mut self, by: f64)",
            "parameters": [{"label": "&mut self"}, {"label": "by: f64"}],
            "documentation": {"kind": "markdown", "value": "Scales it."}}],
            "activeParameter": 1}}),
        );
        assert_eq!(
            events.recv().unwrap(),
            LanguageEvent::Signature(
                4,
                Some(SignatureHelp {
                    label: "fn scale(&mut self, by: f64)".into(),
                    active: Some(20..27),
                    documentation: Some("Scales it.".into()),
                })
            )
        );
    }

    #[test]
    fn snippets_become_plain_text() {
        assert_eq!(plain_snippet("push(${1:value})$0"), "push(value)");
        assert_eq!(plain_snippet("f(${1:a}, ${2:{b}})"), "f(a, {b})");
        assert_eq!(plain_snippet("cost \\$5 $12x"), "cost $5 x");
    }

    #[test]
    fn servers_by_extension() {
        let rust = server_for(Path::new("src/main.rs")).unwrap();
        assert_eq!(rust.name, "rust-analyzer");
        assert_eq!(language_id(Path::new("a.TSX")), "typescriptreact");
        assert_eq!(server_for(Path::new("a.h")).unwrap().name, "clangd");
        assert_eq!(language_id(Path::new("a.hpp")), "cpp");
        assert_eq!(server_for(Path::new("main.go")).unwrap().name, "gopls");
        assert!(server_for(Path::new("notes.txt")).is_none());
    }
}
