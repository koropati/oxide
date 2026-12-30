//! Claude Code as a chat panel (ADR-0010): the `claude` CLI in headless
//! stream-json mode, as Anthropic's VS Code extension drives it. One process
//! per session; user messages and control requests (interrupt, permission
//! mode, permission answers) go in on stdin, events come back on stdout.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};

/// How Claude Code asks before acting (`--permission-mode`), as the VS
/// Code extension names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Mode {
    /// Ask before edits and commands.
    #[default]
    Default,
    /// Edit files without asking.
    AcceptEdits,
    /// Plan only; change nothing.
    Plan,
}

impl Mode {
    pub fn cli(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "acceptEdits",
            Self::Plan => "plan",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Ask before edits",
            Self::AcceptEdits => "Edit automatically",
            Self::Plan => "Plan mode",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Default => Self::AcceptEdits,
            Self::AcceptEdits => Self::Plan,
            Self::Plan => Self::Default,
        }
    }

    fn from_cli(mode: &str) -> Option<Self> {
        match mode {
            "default" => Some(Self::Default),
            "acceptEdits" => Some(Self::AcceptEdits),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }
}

/// What the CLI reports, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The session started (or a turn began): its id, model and mode.
    Init {
        session_id: String,
        model: String,
        mode: Option<Mode>,
    },
    Text(String),
    /// A prompt the user typed (only in replayed transcripts).
    User(String),
    /// The model is thinking (its text is not shown by the CLI).
    Thinking,
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        output: String,
        is_error: bool,
    },
    /// Claude wants to use a tool and the mode says to ask.
    Permission(PermissionRequest),
    /// A pending question was withdrawn (the turn was interrupted).
    PermissionCancelled(String),
    /// The turn ended.
    Done {
        is_error: bool,
        text: String,
        cost_usd: f64,
        duration_ms: u64,
    },
    /// The process ended; `stderr` holds its last words.
    Exited(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub request_id: String,
    pub tool: String,
    pub input: Value,
    pub tool_use_id: Option<String>,
    /// "note.txt", "Run shell command", ...
    pub description: String,
    /// What "always allow" would add (rules or a mode switch), sent back as is.
    pub suggestions: Value,
}

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub model: Option<String>,
    pub mode: Mode,
    /// Session id to continue.
    pub resume: Option<String>,
}

pub struct Session {
    child: Child,
    stdin: ChildStdin,
}

static REQUEST: AtomicU64 = AtomicU64::new(1);

impl Session {
    /// Starts `program` (the `claude` CLI) in `cwd`. `on_event` runs on a
    /// reader thread; returning `false` stops reading.
    pub fn start(
        program: &Path,
        cwd: &Path,
        options: &Options,
        mut on_event: impl FnMut(Event) -> bool + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut cmd = Command::new(program);
        cmd.current_dir(cwd)
            .args([
                "-p",
                "--output-format",
                "stream-json",
                "--input-format",
                "stream-json",
                "--verbose",
                // Permission questions come to us as `can_use_tool` requests.
                "--permission-prompt-tool",
                "stdio",
                "--permission-mode",
                options.mode.cli(),
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(model) = &options.model {
            cmd.args(["--model", model]);
        }
        if let Some(id) = &options.resume {
            cmd.arg(format!("--resume={id}"));
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn()?;
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            let _ = child.kill();
            return Err(std::io::Error::other("claude: no pipes"));
        };
        let errors = std::thread::Builder::new()
            .name("claude-stderr".into())
            .spawn(move || {
                let mut tail = String::new();
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    tail.push_str(&line);
                    tail.push('\n');
                    if tail.len() > 4000 {
                        tail.drain(..tail.len() - 4000);
                    }
                }
                tail
            })?;
        std::thread::Builder::new()
            .name("claude-stdout".into())
            .spawn(move || {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    for event in parse(&line) {
                        if !on_event(event) {
                            return;
                        }
                    }
                }
                let stderr = errors.join().unwrap_or_default();
                on_event(Event::Exited(stderr.trim().to_string()));
            })?;
        Ok(Self { child, stdin })
    }

    fn write(&mut self, message: &Value) -> std::io::Result<()> {
        writeln!(self.stdin, "{message}")?;
        self.stdin.flush()
    }

    /// A user turn: optional context blocks (open file, selection) then the text.
    pub fn send(&mut self, context: &[String], text: &str) -> std::io::Result<()> {
        let content: Vec<Value> = context
            .iter()
            .map(String::as_str)
            .chain([text])
            .map(|t| json!({ "type": "text", "text": t }))
            .collect();
        self.write(&json!({
            "type": "user",
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null,
            "session_id": "",
        }))
    }

    fn request(&mut self, request: Value) -> std::io::Result<()> {
        let id = format!("verdigris-{}", REQUEST.fetch_add(1, Ordering::Relaxed));
        self.write(&json!({ "type": "control_request", "request_id": id, "request": request }))
    }

    /// Stops the current turn.
    pub fn interrupt(&mut self) -> std::io::Result<()> {
        self.request(json!({ "subtype": "interrupt" }))
    }

    pub fn set_mode(&mut self, mode: Mode) -> std::io::Result<()> {
        self.request(json!({ "subtype": "set_permission_mode", "mode": mode.cli() }))
    }

    /// Answers a permission request; `always` also applies its suggestions
    /// (e.g. switching to "Edit automatically" for this session).
    pub fn allow(&mut self, request: &PermissionRequest, always: bool) -> std::io::Result<()> {
        let mut answer = json!({ "behavior": "allow", "updatedInput": request.input });
        if let Some(id) = &request.tool_use_id {
            answer["toolUseID"] = json!(id);
        }
        if always && request.suggestions.is_array() {
            answer["updatedPermissions"] = request.suggestions.clone();
        }
        self.answer(&request.request_id, answer)
    }

    pub fn deny(&mut self, request: &PermissionRequest) -> std::io::Result<()> {
        let mut answer = json!({
            "behavior": "deny",
            "message": "The user declined this in Verdigris.",
        });
        if let Some(id) = &request.tool_use_id {
            answer["toolUseID"] = json!(id);
        }
        self.answer(&request.request_id, answer)
    }

    fn answer(&mut self, request_id: &str, response: Value) -> std::io::Result<()> {
        self.write(&json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }))
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// The events in one stdout line (an assistant message may hold several blocks).
pub fn parse(line: &str) -> Vec<Event> {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let str_of = |v: &Value, k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    match v.get("type").and_then(Value::as_str) {
        Some("system") if v.get("subtype").and_then(Value::as_str) == Some("init") => {
            vec![Event::Init {
                session_id: str_of(&v, "session_id"),
                model: str_of(&v, "model"),
                mode: v
                    .get("permissionMode")
                    .and_then(Value::as_str)
                    .and_then(Mode::from_cli),
            }]
        }
        // Subagent traffic (parent_tool_use_id set) stays inside its Task tool.
        Some("assistant") if v.get("parent_tool_use_id").is_none_or(Value::is_null) => v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter_map(|block| match block.get("type").and_then(Value::as_str) {
                Some("text") => Some(Event::Text(str_of(block, "text"))),
                Some("thinking" | "redacted_thinking") => Some(Event::Thinking),
                Some("tool_use") => Some(Event::ToolUse {
                    id: str_of(block, "id"),
                    name: str_of(block, "name"),
                    input: block.get("input").cloned().unwrap_or(Value::Null),
                }),
                _ => None,
            })
            .collect(),
        Some("user") if v.get("parent_tool_use_id").is_none_or(Value::is_null) => v
            .pointer("/message/content")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_result"))
            .map(|b| Event::ToolResult {
                tool_use_id: str_of(b, "tool_use_id"),
                output: b.get("content").map(text_of).unwrap_or_default(),
                is_error: b.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            })
            .collect(),
        Some("result") => vec![Event::Done {
            is_error: v.get("is_error").and_then(Value::as_bool).unwrap_or(false),
            text: str_of(&v, "result"),
            cost_usd: v
                .get("total_cost_usd")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        }],
        Some("control_request")
            if v.pointer("/request/subtype").and_then(Value::as_str) == Some("can_use_tool") =>
        {
            let r = &v["request"];
            let tool = str_of(r, "tool_name");
            vec![Event::Permission(PermissionRequest {
                request_id: str_of(&v, "request_id"),
                description: match (str_of(r, "title"), str_of(r, "description")) {
                    (t, _) if !t.is_empty() => t,
                    (_, d) if !d.is_empty() => d,
                    _ => tool.clone(),
                },
                tool,
                input: r.get("input").cloned().unwrap_or(Value::Null),
                tool_use_id: r
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                suggestions: r
                    .get("permission_suggestions")
                    .cloned()
                    .unwrap_or(Value::Null),
            })]
        }
        Some("control_cancel_request") => {
            vec![Event::PermissionCancelled(str_of(&v, "request_id"))]
        }
        _ => Vec::new(),
    }
}

/// A one-line summary of a tool call, as the VS Code extension shows it:
/// "Read src/main.rs", "Bash: cargo test", "Edit theme.rs".
pub fn tool_summary(name: &str, input: &Value, cwd: &Path) -> String {
    let field = |k: &str| input.get(k).and_then(Value::as_str).unwrap_or("");
    let path = |k: &str| {
        let p = Path::new(field(k));
        p.strip_prefix(cwd).unwrap_or(p).display().to_string()
    };
    let detail = match name {
        "Read" | "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => path("file_path"),
        "Bash" => field("command").lines().next().unwrap_or("").to_string(),
        "Glob" | "Grep" => field("pattern").to_string(),
        "WebFetch" => field("url").to_string(),
        "WebSearch" => field("query").to_string(),
        "Task" | "Agent" => field("description").to_string(),
        "TodoWrite" => "update the to-do list".into(),
        _ => String::new(),
    };
    if detail.is_empty() {
        name.to_string()
    } else {
        format!("{name} {detail}")
    }
}

/// A past session of `cwd`, for the history list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub modified: std::time::SystemTime,
}

/// Where Claude Code keeps `cwd`'s sessions: ~/.claude/projects/<cwd with
/// every non-alphanumeric char as '-'>.
pub fn sessions_dir(home: &Path, cwd: &Path) -> PathBuf {
    let key: String = cwd
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    home.join(".claude").join("projects").join(key)
}

/// `cwd`'s sessions, newest first.
pub fn list_sessions(home: &Path, cwd: &Path) -> Vec<SessionSummary> {
    let Ok(entries) = std::fs::read_dir(sessions_dir(home, cwd)) else {
        return Vec::new();
    };
    let mut found: Vec<SessionSummary> = entries
        .filter_map(Result::ok)
        .filter(|e| e.path().extension().is_some_and(|x| x == "jsonl"))
        .filter_map(|e| {
            let path = e.path();
            let id = path.file_stem()?.to_str()?.to_string();
            let modified = e.metadata().ok()?.modified().ok()?;
            let text = std::fs::read_to_string(&path).ok()?;
            let (mut title, mut first_prompt) = (None, None);
            for line in text.lines() {
                let Ok(v) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                match v.get("type").and_then(Value::as_str) {
                    Some("ai-title") | Some("custom-title") => {
                        if let Some(t) = v
                            .get("aiTitle")
                            .or_else(|| v.get("customTitle"))
                            .and_then(Value::as_str)
                        {
                            title = Some(t.to_string());
                        }
                    }
                    Some("user") if first_prompt.is_none() && !is_meta(&v) => {
                        first_prompt =
                            prompt_text(v.pointer("/message/content").unwrap_or(&Value::Null))
                                .map(|t| t.lines().next().unwrap_or("").to_string());
                    }
                    _ => {}
                }
            }
            // A session with no prompt (started, then closed) isn't worth listing.
            let title = title.or(first_prompt)?;
            Some(SessionSummary {
                id,
                title,
                modified,
            })
        })
        .collect();
    found.sort_by_key(|s| std::cmp::Reverse(s.modified));
    found
}

fn is_meta(v: &Value) -> bool {
    v.get("isMeta").and_then(Value::as_bool).unwrap_or(false)
        || v.get("isSidechain")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

/// The text a user typed, without the context blocks sent along with it.
fn prompt_text(content: &Value) -> Option<String> {
    let text = match content {
        Value::String(s) => s.clone(),
        Value::Array(parts) => {
            if parts
                .iter()
                .any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return None;
            }
            parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .filter(|t| !t.starts_with("<ide_"))
                .collect::<Vec<_>>()
                .join("\n")
        }
        _ => return None,
    };
    (!text.trim().is_empty()).then_some(text)
}

/// A saved session replayed as events, to show it again before resuming.
pub fn load_transcript(home: &Path, cwd: &Path, id: &str) -> Vec<Event> {
    let path = sessions_dir(home, cwd).join(format!("{id}.jsonl"));
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut events = Vec::new();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if is_meta(&v) {
            continue;
        }
        match v.get("type").and_then(Value::as_str) {
            Some("user") => {
                match prompt_text(v.pointer("/message/content").unwrap_or(&Value::Null)) {
                    Some(prompt) => events.push(Event::User(prompt)),
                    None => events.extend(parse(line)),
                }
            }
            Some("assistant") => events.extend(parse(line)),
            _ => {}
        }
    }
    events
}

/// The account Claude Code is signed in with (`~/.claude.json`): its email,
/// or its display name. `None` when it isn't signed in or isn't installed.
pub fn account(home: &Path) -> Option<String> {
    let text = std::fs::read_to_string(home.join(".claude.json")).ok()?;
    let config: Value = serde_json::from_str(&text).ok()?;
    let account = config.get("oauthAccount")?;
    ["emailAddress", "displayName"]
        .iter()
        .find_map(|key| account.get(key)?.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signed_in_account_comes_from_claude_json() {
        let home =
            std::env::temp_dir().join(format!("verdigris-claude-acct-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        assert_eq!(account(&home), None, "not installed");
        std::fs::write(home.join(".claude.json"), r#"{"numStartups": 3}"#).unwrap();
        assert_eq!(account(&home), None, "not signed in");
        std::fs::write(
            home.join(".claude.json"),
            r#"{"oauthAccount": {"emailAddress": "a@b.c", "displayName": "A"}}"#,
        )
        .unwrap();
        assert_eq!(account(&home).as_deref(), Some("a@b.c"));
        let _ = std::fs::remove_dir_all(home);
    }

    // Lines as the CLI printed them (claude 2.1.354, probed).
    const INIT: &str = r#"{"type":"system","subtype":"init","cwd":"/w","session_id":"ac63","tools":["Read"],"model":"claude-haiku-5-5","permissionMode":"default"}"#;
    const ASSISTANT: &str = r#"{"type":"assistant","message":{"content":[{"type":"thinking","thinking":"","signature":"x"},{"type":"text","text":"Hi"},{"type":"tool_use","id":"t1","name":"Write","input":{"file_path":"/w/note.txt","content":"hi"}}]},"parent_tool_use_id":null,"session_id":"ac63"}"#;
    const RESULT: &str = r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t1","type":"tool_result","content":"File created","is_error":false}]},"parent_tool_use_id":null}"#;
    const ASK: &str = r#"{"type":"control_request","request_id":"r1","request":{"subtype":"can_use_tool","tool_name":"Write","input":{"file_path":"/w/note.txt","content":"hi"},"tool_use_id":"t1","display_name":"Write","description":"note.txt","permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}]}}"#;
    const DONE: &str = r#"{"type":"result","subtype":"success","result":"Done","is_error":false,"total_cost_usd":0.0069,"duration_ms":5113,"num_turns":2,"session_id":"ac63"}"#;

    #[test]
    fn cli_lines_become_events() {
        assert_eq!(
            parse(INIT),
            [Event::Init {
                session_id: "ac63".into(),
                model: "claude-haiku-5-5".into(),
                mode: Some(Mode::Default)
            }]
        );
        let events = parse(ASSISTANT);
        assert_eq!(events.len(), 3);
        assert_eq!(events[0], Event::Thinking);
        assert_eq!(events[1], Event::Text("Hi".into()));
        assert!(matches!(&events[2], Event::ToolUse { name, .. } if name == "Write"));
        assert_eq!(
            parse(RESULT),
            [Event::ToolResult {
                tool_use_id: "t1".into(),
                output: "File created".into(),
                is_error: false
            }]
        );
        let asked = parse(ASK);
        let [Event::Permission(ask)] = asked.as_slice() else {
            panic!("{:?}", parse(ASK));
        };
        assert_eq!(
            (ask.tool.as_str(), ask.description.as_str()),
            ("Write", "note.txt")
        );
        assert_eq!(ask.tool_use_id.as_deref(), Some("t1"));
        assert!(ask.suggestions.is_array());
        assert!(matches!(
            parse(DONE).as_slice(),
            [Event::Done {
                is_error: false,
                duration_ms: 5113,
                ..
            }]
        ));
        // Noise and subagent traffic are dropped.
        for quiet in [
            r#"{"type":"system","subtype":"hook_started"}"#,
            r#"{"type":"rate_limit_event"}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"sub"}]},"parent_tool_use_id":"t9"}"#,
            "not json",
        ] {
            assert!(parse(quiet).is_empty(), "{quiet}");
        }
        assert_eq!(
            parse(r#"{"type":"control_cancel_request","request_id":"r1"}"#),
            [Event::PermissionCancelled("r1".into())]
        );
    }

    #[test]
    fn tools_summarize_like_vs_code() {
        let cwd = Path::new("/w");
        let s = |name, input: Value| tool_summary(name, &input, cwd);
        assert_eq!(
            s("Read", json!({ "file_path": "/w/src/main.rs" })),
            "Read src/main.rs"
        );
        assert_eq!(
            s("Bash", json!({ "command": "cargo test\necho" })),
            "Bash cargo test"
        );
        assert_eq!(s("Grep", json!({ "pattern": "fn main" })), "Grep fn main");
        assert_eq!(s("Mystery", json!({})), "Mystery");
        assert_eq!(Mode::Default.next().next().next(), Mode::Default);
        assert_eq!(Mode::AcceptEdits.label(), "Edit automatically");
    }

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("verdigris-cc-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn sessions_are_listed_newest_first_and_replayed() {
        let home = temp("home");
        let cwd = Path::new("/home/me/my_project.v2");
        let dir = sessions_dir(&home, cwd);
        assert!(dir.ends_with(".claude/projects/-home-me-my-project-v2"));
        std::fs::create_dir_all(&dir).unwrap();
        let first = [
            r#"{"type":"user","isMeta":true,"message":{"role":"user","content":"<command>"}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"<ide_opened_file>x</ide_opened_file>"},{"type":"text","text":"Fix the bug\nplease"}]}}"#,
            ASSISTANT,
            RESULT,
            r#"{"type":"ai-title","aiTitle":"Bug fix"}"#,
        ]
        .join("\n");
        std::fs::write(dir.join("aaa.jsonl"), first).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(
            dir.join("bbb.jsonl"),
            r#"{"type":"user","message":{"role":"user","content":"Add tests"}}"#,
        )
        .unwrap();
        std::fs::write(dir.join("empty.jsonl"), "{}").unwrap();
        let sessions = list_sessions(&home, cwd);
        let titles: Vec<_> = sessions
            .iter()
            .map(|s| (s.id.as_str(), s.title.as_str()))
            .collect();
        assert_eq!(titles, [("bbb", "Add tests"), ("aaa", "Bug fix")]);

        let replay = load_transcript(&home, cwd, "aaa");
        assert_eq!(
            replay[0],
            Event::User("Fix the bug\nplease".into()),
            "context blocks dropped"
        );
        assert!(replay.contains(&Event::Text("Hi".into())));
        assert!(matches!(replay.last(), Some(Event::ToolResult { .. })));
        assert!(load_transcript(&home, cwd, "missing").is_empty());
        assert!(list_sessions(&home, Path::new("/nowhere")).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// A stand-in `claude` that records its arguments and input, asks one
    /// permission question, and ends the turn once it is answered.
    #[cfg(unix)]
    #[test]
    fn a_session_talks_the_stream_json_protocol() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::mpsc;
        let dir = temp("session");
        let log = dir.join("stdin.log");
        let script = dir.join("claude");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\necho \"$@\" > '{log}.args'\necho '{INIT}'\n\
                 while IFS= read -r line; do\n  echo \"$line\" >> '{log}'\n  case \"$line\" in\n\
                 *'\"type\":\"user\"'*) echo '{ASK}';;\n\
                 *control_response*) echo '{DONE}'; exit 0;;\n  esac\ndone\n",
                log = log.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (tx, rx) = mpsc::channel();
        let options = Options {
            model: Some("haiku".into()),
            mode: Mode::Plan,
            resume: Some("ac63".into()),
        };
        let mut session =
            Session::start(&script, &dir, &options, move |e| tx.send(e).is_ok()).unwrap();
        let next = || rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(matches!(next(), Event::Init { .. }));
        session
            .send(&["<ide_opened_file>a.rs</ide_opened_file>".into()], "hello")
            .unwrap();
        let Event::Permission(ask) = next() else {
            panic!("expected a permission request");
        };
        session.allow(&ask, true).unwrap();
        assert!(matches!(next(), Event::Done { .. }));
        assert!(matches!(next(), Event::Exited(_)));

        let args = std::fs::read_to_string(format!("{}.args", log.display())).unwrap();
        for want in [
            "-p --output-format stream-json --input-format stream-json --verbose",
            "--permission-prompt-tool stdio",
            "--permission-mode plan",
            "--model haiku",
            "--resume=ac63",
        ] {
            assert!(args.contains(want), "{want} in {args}");
        }
        let lines: Vec<Value> = std::fs::read_to_string(&log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(
            lines[0]["message"]["content"][0]["text"],
            "<ide_opened_file>a.rs</ide_opened_file>"
        );
        assert_eq!(lines[0]["message"]["content"][1]["text"], "hello");
        let answer = &lines[1]["response"];
        assert_eq!(answer["request_id"], "r1");
        assert_eq!(answer["response"]["behavior"], "allow");
        assert_eq!(answer["response"]["toolUseID"], "t1");
        assert_eq!(
            answer["response"]["updatedPermissions"][0]["mode"],
            "acceptEdits"
        );
        assert_eq!(
            answer["response"]["updatedInput"]["file_path"],
            "/w/note.txt"
        );
        // Writing to a finished process fails cleanly instead of panicking.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let _ = session.interrupt();
        let _ = session.deny(&ask);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
