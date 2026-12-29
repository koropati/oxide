//! Chat providers behind `verdigris_application::LlmProvider` (ADR-0009):
//! Anthropic's Messages API and OpenAI-compatible `/chat/completions`
//! (OpenAI, OpenRouter, Ollama, LM Studio, vLLM...), both streamed over SSE.
//! Blocking HTTP (ureq) on the caller's thread; the UI runs it on a worker.

pub mod claude_code;

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use serde_json::{Value, json};
use verdigris_application::{ChatMessage, Finish, LlmError, LlmProvider, Role};

/// Claude Opus 5.5: the current default Claude model.
pub const DEFAULT_ANTHROPIC_MODEL: &str = "claude-opus-5-5";
pub const ANTHROPIC_URL: &str = "https://api.anthropic.com";
pub const OPENAI_URL: &str = "https://api.openai.com/v1";

/// The `verdigris.ai.*` settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiConfig {
    /// "anthropic" (default) or "openai" (any OpenAI-compatible server).
    pub provider: Option<String>,
    pub model: Option<String>,
    pub base_url: Option<String>,
    /// Environment variable holding the key (default ANTHROPIC_API_KEY / OPENAI_API_KEY).
    pub api_key_env: Option<String>,
    /// Anthropic `output_config.effort`: low, medium (default), high, xhigh, max.
    pub effort: Option<String>,
}

/// The provider `config` asks for. `env` reads environment variables (a
/// parameter so tests needn't touch the process environment).
pub fn provider(
    config: &AiConfig,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Box<dyn LlmProvider>, LlmError> {
    let kind = config.provider.as_deref().unwrap_or("anthropic");
    let key = |default: &'static str| {
        let var: &str = config.api_key_env.as_deref().unwrap_or(default);
        (var, env(var).filter(|k| !k.trim().is_empty()))
    };
    match kind {
        "anthropic" => {
            let (var, key) = key("ANTHROPIC_API_KEY");
            let key = key.ok_or_else(|| {
                LlmError::Config(format!(
                    "Set the {var} environment variable to chat with Claude (or pick another \
                     provider with \"verdigris.ai.provider\" in settings.json)."
                ))
            })?;
            let effort = config.effort.clone().unwrap_or_else(|| "medium".into());
            if !["low", "medium", "high", "xhigh", "max"].contains(&effort.as_str()) {
                return Err(LlmError::Config(format!(
                    "\"verdigris.ai.effort\" must be low, medium, high, xhigh or max, not \"{effort}\"."
                )));
            }
            Ok(Box::new(Anthropic {
                agent: agent(),
                base_url: trimmed(config.base_url.as_deref().unwrap_or(ANTHROPIC_URL)),
                api_key: key,
                model: config
                    .model
                    .clone()
                    .unwrap_or_else(|| DEFAULT_ANTHROPIC_MODEL.into()),
                effort,
            }))
        }
        "openai" => {
            let model = config.model.clone().ok_or_else(|| {
                LlmError::Config(
                    "Set \"verdigris.ai.model\" in settings.json to the model your OpenAI-compatible \
                     server should use."
                        .into(),
                )
            })?;
            let base_url = trimmed(config.base_url.as_deref().unwrap_or(OPENAI_URL));
            let (var, key) = key("OPENAI_API_KEY");
            // Local servers (Ollama, LM Studio) need no key; api.openai.com does.
            if key.is_none() && base_url == OPENAI_URL {
                return Err(LlmError::Config(format!(
                    "Set the {var} environment variable, or point \"verdigris.ai.baseUrl\" at a \
                     local OpenAI-compatible server."
                )));
            }
            Ok(Box::new(OpenAiCompatible {
                agent: agent(),
                base_url,
                api_key: key,
                model,
            }))
        }
        other => Err(LlmError::Config(format!(
            "Unknown \"verdigris.ai.provider\" \"{other}\": use \"anthropic\" or \"openai\"."
        ))),
    }
}

fn trimmed(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

/// HTTPS through rustls (aws-lc-rs backend) and the Mozilla root store.
pub fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            // Error bodies carry the provider's explanation; read them instead.
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(20)))
            // A model may think for minutes before the first token.
            .timeout_recv_response(Some(Duration::from_secs(600)))
            .user_agent(concat!("verdigris/", env!("CARGO_PKG_VERSION")))
            .build(),
    )
}

fn network(e: ureq::Error) -> LlmError {
    LlmError::Network(e.to_string())
}

/// Server-sent events: `on_event(event, data)` per dispatched event;
/// returning `Ok(false)` stops reading.
fn sse(
    reader: impl BufRead,
    mut on_event: impl FnMut(&str, &str) -> Result<bool, LlmError>,
) -> Result<(), LlmError> {
    let (mut event, mut data) = (String::new(), String::new());
    for line in reader.lines() {
        let line = line.map_err(|e| LlmError::Network(e.to_string()))?;
        let line = line.strip_suffix('\r').unwrap_or(&line);
        if line.is_empty() {
            if !data.is_empty() && !on_event(&event, &data)? {
                return Ok(());
            }
            event.clear();
            data.clear();
        } else if let Some(v) = line.strip_prefix("event:") {
            event = v.trim_start().to_string();
        } else if let Some(v) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(v.strip_prefix(' ').unwrap_or(v));
        }
        // Comments (":...") and other fields are ignored.
    }
    if !data.is_empty() {
        on_event(&event, &data)?;
    }
    Ok(())
}

fn json(data: &str) -> Result<Value, LlmError> {
    serde_json::from_str(data).map_err(|e| LlmError::Protocol(format!("{e}: {data}")))
}

/// The message of a JSON error body (`{"error": {"message": ...}}`), or the body.
fn error_message(body: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.pointer("/error/message")
                .or_else(|| v.get("message"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| body.chars().take(500).collect())
}

fn read_error(provider: &str, status: u16, body: &mut ureq::Body) -> LlmError {
    let text = body
        .with_config()
        .limit(64 * 1024)
        .read_to_string()
        .unwrap_or_default();
    LlmError::Http {
        provider: provider.into(),
        status,
        message: error_message(&text),
    }
}

fn role(role: Role) -> &'static str {
    match role {
        Role::User => "user",
        Role::Assistant => "assistant",
    }
}

struct Anthropic {
    agent: ureq::Agent,
    base_url: String,
    api_key: String,
    model: String,
    effort: String,
}

impl Anthropic {
    fn body(&self, system: &str, messages: &[ChatMessage]) -> Value {
        json!({
            "model": self.model,
            "max_tokens": 64000,
            "stream": true,
            "system": system,
            "output_config": { "effort": self.effort },
            // A declined request is retried server-side on Anthropic's recommended model.
            "fallbacks": "default",
            "messages": messages
                .iter()
                .map(|m| json!({ "role": role(m.role), "content": m.text }))
                .collect::<Vec<_>>(),
        })
    }
}

/// Reads a Messages API event stream.
fn anthropic_stream(
    reader: impl Read,
    on_text: &mut dyn FnMut(&str) -> bool,
) -> Result<Finish, LlmError> {
    let mut finish = Finish::Complete;
    sse(BufReader::new(reader), |event, data| {
        let v = json(data)?;
        match (event, v.get("type").and_then(Value::as_str)) {
            (_, Some("content_block_delta")) => {
                if let Some(text) = v.pointer("/delta/text").and_then(Value::as_str)
                    && v.pointer("/delta/type").and_then(Value::as_str) == Some("text_delta")
                    && !on_text(text)
                {
                    finish = Finish::Cancelled;
                    return Ok(false);
                }
            }
            (_, Some("message_delta")) => {
                match v.pointer("/delta/stop_reason").and_then(Value::as_str) {
                    Some("max_tokens") => finish = Finish::Truncated,
                    Some("refusal") => finish = Finish::Refused,
                    _ => {}
                }
            }
            (_, Some("error")) => {
                return Err(LlmError::Api {
                    provider: "Claude".into(),
                    message: error_message(data),
                });
            }
            (_, Some("message_stop")) => return Ok(false),
            _ => {}
        }
        Ok(true)
    })?;
    Ok(finish)
}

impl LlmProvider for Anthropic {
    fn label(&self) -> String {
        format!("Claude ({})", self.model)
    }

    fn chat(
        &self,
        system: &str,
        messages: &[ChatMessage],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Finish, LlmError> {
        let response = self
            .agent
            .post(format!("{}/v1/messages", self.base_url))
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .header("anthropic-beta", "server-side-fallback-2026-07-01")
            .header("content-type", "application/json")
            .send(self.body(system, messages).to_string())
            .map_err(network)?;
        let status = response.status().as_u16();
        let mut body = response.into_body();
        if status != 200 {
            return Err(read_error("Claude", status, &mut body));
        }
        anthropic_stream(body.into_reader(), on_text)
    }
}

struct OpenAiCompatible {
    agent: ureq::Agent,
    base_url: String,
    api_key: Option<String>,
    model: String,
}

impl OpenAiCompatible {
    fn body(&self, system: &str, messages: &[ChatMessage]) -> Value {
        let history = messages
            .iter()
            .map(|m| json!({ "role": role(m.role), "content": m.text }));
        json!({
            "model": self.model,
            "stream": true,
            "messages": std::iter::once(json!({ "role": "system", "content": system }))
                .chain(history)
                .collect::<Vec<_>>(),
        })
    }
}

/// Reads a `/chat/completions` stream (`data: {...}` chunks, then `[DONE]`).
fn openai_stream(
    reader: impl Read,
    on_text: &mut dyn FnMut(&str) -> bool,
) -> Result<Finish, LlmError> {
    let mut finish = Finish::Complete;
    sse(BufReader::new(reader), |_, data| {
        if data.trim() == "[DONE]" {
            return Ok(false);
        }
        let v = json(data)?;
        if v.get("error").is_some() {
            return Err(LlmError::Api {
                provider: "OpenAI-compatible".into(),
                message: error_message(data),
            });
        }
        let choice = v.pointer("/choices/0");
        if let Some(text) = choice
            .and_then(|c| c.pointer("/delta/content"))
            .and_then(Value::as_str)
            && !text.is_empty()
            && !on_text(text)
        {
            finish = Finish::Cancelled;
            return Ok(false);
        }
        match choice
            .and_then(|c| c.get("finish_reason"))
            .and_then(Value::as_str)
        {
            Some("length") => finish = Finish::Truncated,
            Some("content_filter") => finish = Finish::Refused,
            _ => {}
        }
        Ok(true)
    })?;
    Ok(finish)
}

impl LlmProvider for OpenAiCompatible {
    fn label(&self) -> String {
        self.model.clone()
    }

    fn chat(
        &self,
        system: &str,
        messages: &[ChatMessage],
        on_text: &mut dyn FnMut(&str) -> bool,
    ) -> Result<Finish, LlmError> {
        let mut request = self
            .agent
            .post(format!("{}/chat/completions", self.base_url))
            .header("content-type", "application/json");
        if let Some(key) = &self.api_key {
            request = request.header("authorization", &format!("Bearer {key}"));
        }
        let response = request
            .send(self.body(system, messages).to_string())
            .map_err(network)?;
        let status = response.status().as_u16();
        let mut body = response.into_body();
        if status != 200 {
            return Err(read_error(&self.model, status, &mut body));
        }
        openai_stream(body.into_reader(), on_text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpListener;

    fn user(text: &str) -> ChatMessage {
        ChatMessage {
            role: Role::User,
            text: text.into(),
        }
    }

    type Stream = fn(&[u8], &mut dyn FnMut(&str) -> bool) -> Result<Finish, LlmError>;

    fn collect(stream: Stream, input: &str) -> (String, Result<Finish, LlmError>) {
        let mut out = String::new();
        let finish = stream(input.as_bytes(), &mut |t| {
            out.push_str(t);
            true
        });
        (out, finish)
    }

    fn anthropic(input: &[u8], on: &mut dyn FnMut(&str) -> bool) -> Result<Finish, LlmError> {
        anthropic_stream(input, on)
    }

    fn openai(input: &[u8], on: &mut dyn FnMut(&str) -> bool) -> Result<Finish, LlmError> {
        openai_stream(input, on)
    }

    const CLAUDE_STREAM: &str = "event: message_start\r\ndata: {\"type\":\"message_start\",\"message\":{}}\r\n\r\n\
        : ping comment\n\n\
        event: content_block_start\ndata: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n\
        event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"\"}}\n\n\
        event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hel\"}}\n\n\
        event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"lo\"}}\n\n\
        event: message_delta\ndata: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"}}\n\n\
        event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

    #[test]
    fn claude_streams_text_and_skips_thinking() {
        let (text, finish) = collect(anthropic, CLAUDE_STREAM);
        assert_eq!(text, "Hello");
        assert_eq!(finish.unwrap(), Finish::Complete);
    }

    #[test]
    fn claude_stop_reasons_and_stream_errors() {
        let delta = |reason: &str| {
            format!(
                "data: {{\"type\":\"message_delta\",\"delta\":{{\"stop_reason\":\"{reason}\"}}}}\n\n"
            )
        };
        assert_eq!(
            collect(anthropic, &delta("max_tokens")).1.unwrap(),
            Finish::Truncated
        );
        assert_eq!(
            collect(anthropic, &delta("refusal")).1.unwrap(),
            Finish::Refused
        );
        let err = collect(
            anthropic,
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n",
        )
        .1
        .unwrap_err();
        assert_eq!(err.to_string(), "Claude: Overloaded");
        assert!(matches!(
            collect(anthropic, "data: {not json}\n\n").1,
            Err(LlmError::Protocol(_))
        ));
    }

    #[test]
    fn returning_false_cancels_the_stream() {
        let mut seen = 0;
        let finish = anthropic_stream(CLAUDE_STREAM.as_bytes(), &mut |_| {
            seen += 1;
            false
        });
        assert_eq!((seen, finish.unwrap()), (1, Finish::Cancelled));
    }

    #[test]
    fn openai_chunks_and_done() {
        let input = "data: {\"choices\":[{\"delta\":{\"role\":\"assistant\"}}]}\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\" there\"},\"finish_reason\":\"length\"}]}\n\n\
            data: [DONE]\n\n\
            data: {\"choices\":[{\"delta\":{\"content\":\"ignored\"}}]}\n\n";
        let (text, finish) = collect(openai, input);
        assert_eq!(text, "Hi there");
        assert_eq!(finish.unwrap(), Finish::Truncated);
        let err = collect(
            openai,
            "data: {\"error\":{\"message\":\"model not found\"}}\n\n",
        )
        .1
        .unwrap_err();
        assert!(err.to_string().contains("model not found"));
    }

    #[test]
    fn sse_joins_multiline_data_and_flushes_at_eof() {
        let mut got = Vec::new();
        sse(
            "event: x\ndata: a\ndata: b\n\ndata: tail".as_bytes(),
            |e, d| {
                got.push((e.to_string(), d.to_string()));
                Ok(true)
            },
        )
        .unwrap();
        assert_eq!(
            got,
            [("x".into(), "a\nb".into()), (String::new(), "tail".into())]
        );
    }

    #[test]
    fn config_picks_providers_and_explains_what_is_missing() {
        let no_env = |_: &str| None;
        let keys = |v: &str| (v == "ANTHROPIC_API_KEY" || v == "MY_KEY").then(|| "k".to_string());
        let err = |c: AiConfig| provider(&c, &no_env).err().map(|e| e.to_string()).unwrap();
        assert!(err(AiConfig::default()).contains("ANTHROPIC_API_KEY"));
        let p = provider(&AiConfig::default(), &keys).unwrap();
        assert_eq!(p.label(), "Claude (claude-opus-5-5)");
        let custom = AiConfig {
            api_key_env: Some("MY_KEY".into()),
            model: Some("claude-sonnet-5-5".into()),
            ..AiConfig::default()
        };
        assert_eq!(
            provider(&custom, &keys).unwrap().label(),
            "Claude (claude-sonnet-5-5)"
        );
        let huge = AiConfig {
            effort: Some("huge".into()),
            ..AiConfig::default()
        };
        assert!(
            provider(&huge, &keys)
                .err()
                .is_some_and(|e| e.to_string().contains("effort"))
        );
        let openai = |base: Option<&str>, model: Option<&str>| AiConfig {
            provider: Some("openai".into()),
            base_url: base.map(Into::into),
            model: model.map(Into::into),
            ..AiConfig::default()
        };
        assert!(err(openai(None, None)).contains("verdigris.ai.model"));
        assert!(err(openai(None, Some("gpt"))).contains("OPENAI_API_KEY"));
        // A local server needs no key.
        let local = provider(
            &openai(Some("http://localhost:11434/v1/"), Some("llama")),
            &no_env,
        );
        assert_eq!(local.unwrap().label(), "llama");
        assert!(
            err(AiConfig {
                provider: Some("gemini".into()),
                ..AiConfig::default()
            })
            .contains("Unknown")
        );
    }

    #[test]
    fn request_bodies_follow_each_api() {
        let a = Anthropic {
            agent: agent(),
            base_url: ANTHROPIC_URL.into(),
            api_key: "k".into(),
            model: DEFAULT_ANTHROPIC_MODEL.into(),
            effort: "medium".into(),
        };
        let b = a.body("sys", &[user("q")]);
        assert_eq!(b["system"], "sys");
        assert_eq!(b["stream"], true);
        assert_eq!(b["fallbacks"], "default");
        assert_eq!(b["output_config"]["effort"], "medium");
        assert_eq!(b["messages"], json!([{ "role": "user", "content": "q" }]));
        assert!(
            b.get("thinking").is_none(),
            "Opus 5.5 always thinks; no setting sent"
        );
        let o = OpenAiCompatible {
            agent: agent(),
            base_url: OPENAI_URL.into(),
            api_key: None,
            model: "m".into(),
        };
        let b = o.body("sys", &[user("q")]);
        assert_eq!(
            b["messages"][0],
            json!({ "role": "system", "content": "sys" })
        );
        assert_eq!(b["messages"][1]["content"], "q");
    }

    /// One canned HTTP response on a local port; returns the base URL and
    /// the request the server received.
    fn serve(response: String) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            // Read headers, then the body by Content-Length.
            loop {
                let n = stream.read(&mut buf).unwrap();
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request).to_string();
                if let Some(end) = text.find("\r\n\r\n") {
                    let len = text
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap())
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&request).to_string()
        });
        (url, handle)
    }

    fn http(status: &str, content_type: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn claude_over_http_sends_headers_and_streams() {
        let (url, server) = serve(http("200 OK", "text/event-stream", CLAUDE_STREAM));
        let keys = |_: &str| Some("secret-key".to_string());
        let p = provider(
            &AiConfig {
                base_url: Some(url),
                ..AiConfig::default()
            },
            &keys,
        )
        .unwrap();
        let mut text = String::new();
        let finish = p.chat("sys", &[user("hi")], &mut |t| {
            text.push_str(t);
            true
        });
        assert_eq!(
            (text.as_str(), finish.unwrap()),
            ("Hello", Finish::Complete)
        );
        let request = server.join().unwrap().to_ascii_lowercase();
        assert!(request.starts_with("post /v1/messages "), "{request}");
        assert!(request.contains("x-api-key: secret-key"));
        assert!(request.contains("anthropic-version: 2023-06-01"));
        assert!(request.contains("anthropic-beta: server-side-fallback-2026-07-01"));
        assert!(request.contains("\"model\":\"claude-opus-5-5\""));
    }

    #[test]
    fn http_errors_carry_the_providers_message() {
        let body = "{\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"invalid x-api-key\"}}";
        let (url, server) = serve(http("401 Unauthorized", "application/json", body));
        let keys = |_: &str| Some("bad".to_string());
        let p = provider(
            &AiConfig {
                base_url: Some(url),
                ..AiConfig::default()
            },
            &keys,
        )
        .unwrap();
        let err = p.chat("s", &[user("q")], &mut |_| true).unwrap_err();
        assert_eq!(err.to_string(), "Claude: HTTP 401: invalid x-api-key");
        server.join().unwrap();
    }

    #[test]
    fn openai_compatible_over_http_without_a_key() {
        let stream = "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n";
        let (url, server) = serve(http("200 OK", "text/event-stream", stream));
        let config = AiConfig {
            provider: Some("openai".into()),
            base_url: Some(format!("{url}/v1")),
            model: Some("local-model".into()),
            ..AiConfig::default()
        };
        let p = provider(&config, &|_| None).unwrap();
        let mut text = String::new();
        p.chat("s", &[user("q")], &mut |t| {
            text.push_str(t);
            true
        })
        .unwrap();
        assert_eq!(text, "ok");
        let request = server.join().unwrap().to_ascii_lowercase();
        assert!(request.starts_with("post /v1/chat/completions "));
        assert!(!request.contains("authorization:"), "no key, no header");
    }

    #[test]
    fn an_unreachable_server_is_a_network_error() {
        // Bind then drop: the port is (almost certainly) closed now.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let config = AiConfig {
            base_url: Some(format!("http://127.0.0.1:{port}")),
            ..AiConfig::default()
        };
        let p = provider(&config, &|_| Some("k".into())).unwrap();
        assert!(matches!(
            p.chat("s", &[user("q")], &mut |_| true),
            Err(LlmError::Network(_))
        ));
    }
}
