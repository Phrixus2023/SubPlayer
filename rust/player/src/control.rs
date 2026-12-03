//! 两种 stdio 通道：JSON 控制通道（NDJSON）和 MCP（JSON-RPC 2.0）。
//!
//! 两种都跑在 stdin/stdout 上，日志一律走 stderr——stdout 上只能有协议内容，
//! 混进一行日志就把协议流冲坏了。
//!
//! 读 stdin 的线程只管收，收到的请求塞进队列；主线程每帧取出来执行，
//! 再把应答写回 stdout。这样引擎永远只在主线程上被碰，mpv 不用考虑加锁。

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Arc, Mutex};

use crate::caps;
use crate::json::Value;

/// 通道类型
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// JSON 控制通道：一行一条 `{"id":1,"cmd":"seek","args":{...}}`
    Control,
    /// MCP 服务器：标准 JSON-RPC 2.0
    Mcp,
}

/// 从 stdin 收到的一条请求
pub enum Incoming {
    /// 控制通道的请求
    Control {
        id: Option<Value>,
        cmd: String,
        args: Value,
    },
    /// MCP 的请求
    Mcp {
        id: Option<Value>,
        method: String,
        params: Value,
    },
    /// 解析不出来
    Bad {
        id: Option<Value>,
        error: String,
    },
    /// 对端把 stdin 关了：没得聊了，收工
    Eof,
}

/// 通道：后台线程收请求，主线程取请求
pub struct Channel {
    queue: Arc<Mutex<VecDeque<Incoming>>>,
}

impl Channel {
    /// 开通道，后台线程开始读 stdin
    pub fn start() -> Channel {
        let queue: Arc<Mutex<VecDeque<Incoming>>> = Arc::new(Mutex::new(VecDeque::new()));
        let q = queue.clone();
        std::thread::spawn(move || {
            let stdin = std::io::stdin();
            let mut line = String::new();
            loop {
                line.clear();
                match stdin.read_line(&mut line) {
                    // 对端关了：告诉主线程一声，然后收工
                    Ok(0) => {
                        if let Ok(mut q) = q.lock() {
                            q.push_back(Incoming::Eof);
                        }
                        break;
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
                let text = line.trim().trim_start_matches('\u{feff}').trim();
                if text.is_empty() {
                    continue;
                }
                let inc = parse_incoming(text);
                if let Ok(mut q) = q.lock() {
                    q.push_back(inc);
                }
            }
        });
        Channel { queue }
    }

    /// 把攒着的请求取走
    pub fn take(&self) -> Vec<Incoming> {
        match self.queue.lock() {
            Ok(mut q) => q.drain(..).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// 写一行应答到 stdout（断了也不慌：客户端可能先走了）
    pub fn write_line(&self, text: &str) {
        let stdout = std::io::stdout();
        let mut out = stdout.lock();
        let _ = writeln!(out, "{text}");
        let _ = out.flush();
    }
}

/// 解析一行请求：看形状区分是控制通道还是 MCP
fn parse_incoming(line: &str) -> Incoming {
    let Some(v) = Value::parse(line) else {
        return Incoming::Bad {
            id: None,
            error: "不是合法的 JSON".to_string(),
        };
    };
    let id = v.get("id").cloned();
    if let Some(cmd) = v.get("cmd").and_then(|c| c.as_str()) {
        let args = v.get("args").cloned().unwrap_or_else(Value::object);
        return Incoming::Control {
            id,
            cmd: cmd.to_string(),
            args,
        };
    }
    if let Some(method) = v.get("method").and_then(|m| m.as_str()) {
        let params = v.get("params").cloned().unwrap_or_else(Value::object);
        return Incoming::Mcp {
            id,
            method: method.to_string(),
            params,
        };
    }
    Incoming::Bad {
        id,
        error: "既没有 cmd 字段，也没有 method 字段".to_string(),
    }
}

/// 处理一条请求，返回要写回去的那一行（None = 不用回）
pub fn respond(mode: Mode, app: &mut crate::PlayerApp, inc: Incoming) -> Option<String> {
    match (mode, inc) {
        (Mode::Control, Incoming::Control { id, cmd, args }) => {
            Some(match caps::run(app, &cmd, &args) {
                Ok(data) => control_ok(id, data),
                Err(e) => control_error(id, &e),
            })
        }
        (Mode::Control, Incoming::Mcp { id, .. }) => {
            Some(control_error(id, "控制通道只认 cmd 字段"))
        }
        (Mode::Control, Incoming::Bad { id, error }) => Some(control_error(id, &error)),
        (Mode::Mcp, Incoming::Mcp {
            id,
            method,
            params,
        }) => mcp_reply(app, id, &method, &params),
        (Mode::Mcp, Incoming::Control { id, .. }) => {
            Some(rpc_error(id, -32600, "MCP 通道只认 method 字段"))
        }
        (Mode::Mcp, Incoming::Bad { id, error }) => Some(rpc_error(id, -32700, &error)),
        (_, Incoming::Eof) => None,
    }
}

/// 控制通道的成功应答
fn control_ok(id: Option<Value>, data: Value) -> String {
    let mut v = Value::object();
    v.set("id", id.unwrap_or(Value::Null));
    v.set("ok", Value::from(true));
    v.set("data", data);
    v.to_json()
}

/// 控制通道的失败应答
fn control_error(id: Option<Value>, msg: &str) -> String {
    let mut v = Value::object();
    v.set("id", id.unwrap_or(Value::Null));
    v.set("ok", Value::from(false));
    v.set("error", Value::from(msg));
    v.to_json()
}

/// MCP 的应答
fn mcp_reply(
    app: &mut crate::PlayerApp,
    id: Option<Value>,
    method: &str,
    params: &Value,
) -> Option<String> {
    // 没有 id 的就是通知：不用回
    let Some(id) = id else {
        return None;
    };
    match method {
        "initialize" => Some(rpc_result(id, initialize_result(params))),
        "ping" => Some(rpc_result(id, Value::object())),
        "tools/list" => Some(rpc_result(id, tools_list())),
        "tools/call" => Some(rpc_result(id, tools_call(app, params))),
        other => Some(rpc_error(Some(id), -32601, &format!("不认识的方法：{other}"))),
    }
}

/// `initialize` 的结果
fn initialize_result(params: &Value) -> Value {
    // 客户端要哪个版本就给哪个（我们只认得这几个），不认得就退回最通用的那个
    const KNOWN: [&str; 3] = ["2024-11-05", "2025-03-26", "2025-06-18"];
    let asked = params
        .get("protocolVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("2024-11-05");
    let version = if KNOWN.contains(&asked) {
        asked
    } else {
        "2024-11-05"
    };
    let mut r = Value::object();
    r.set("protocolVersion", Value::from(version));
    let mut caps_obj = Value::object();
    let mut tools = Value::object();
    tools.set("listChanged", Value::from(false));
    caps_obj.set("tools", tools);
    r.set("capabilities", caps_obj);
    let mut info = Value::object();
    info.set("name", Value::from("subtrans-player"));
    info.set("version", Value::from(env!("CARGO_PKG_VERSION")));
    r.set("serverInfo", info);
    r
}

/// `tools/list` 的结果：工具表直接从能力清单来
fn tools_list() -> Value {
    let mut r = Value::object();
    r.set(
        "tools",
        Value::Arr(caps::COMMANDS.iter().map(caps::tool_json).collect()),
    );
    r
}

/// `tools/call` 的结果
fn tools_call(app: &mut crate::PlayerApp, params: &Value) -> Value {
    let name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let arguments = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(Value::object);
    let mut r = Value::object();
    match caps::run(app, name, &arguments) {
        Ok(data) => {
            r.set("content", Value::Arr(vec![text_content(&data.to_json())]));
            r.set("isError", Value::from(false));
        }
        Err(e) => {
            r.set("content", Value::Arr(vec![text_content(&e)]));
            r.set("isError", Value::from(true));
        }
    }
    r
}

/// 一段文本内容
fn text_content(text: &str) -> Value {
    let mut c = Value::object();
    c.set("type", Value::from("text"));
    c.set("text", Value::from(text));
    c
}

/// JSON-RPC 成功应答
fn rpc_result(id: Value, result: Value) -> String {
    let mut v = Value::object();
    v.set("jsonrpc", Value::from("2.0"));
    v.set("id", id);
    v.set("result", result);
    v.to_json()
}

/// JSON-RPC 失败应答
fn rpc_error(id: Option<Value>, code: i64, msg: &str) -> String {
    let mut e = Value::object();
    e.set("code", Value::from(code));
    e.set("message", Value::from(msg));
    let mut v = Value::object();
    v.set("jsonrpc", Value::from("2.0"));
    v.set("id", id.unwrap_or(Value::Null));
    v.set("error", e);
    v.to_json()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_control_request() {
        match parse_incoming(r#"{"id":3,"cmd":"seek","args":{"time":378}}"#) {
            Incoming::Control { id, cmd, args } => {
                assert_eq!(id.and_then(|v| v.as_f64()), Some(3.0));
                assert_eq!(cmd, "seek");
                assert_eq!(args.get("time").unwrap().as_f64(), Some(378.0));
            }
            _ => panic!("没解析成控制通道请求"),
        }
    }

    #[test]
    fn parses_control_request_without_args() {
        match parse_incoming(r#"{"cmd":"play"}"#) {
            Incoming::Control { id, cmd, args } => {
                assert!(id.is_none());
                assert_eq!(cmd, "play");
                assert!(args.is_empty());
            }
            _ => panic!("没解析成控制通道请求"),
        }
    }

    #[test]
    fn parses_mcp_request() {
        match parse_incoming(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#) {
            Incoming::Mcp { id, method, params } => {
                assert_eq!(id.and_then(|v| v.as_f64()), Some(1.0));
                assert_eq!(method, "tools/list");
                assert!(params.is_empty());
            }
            _ => panic!("没解析成 MCP 请求"),
        }
    }

    #[test]
    fn rejects_broken_json() {
        match parse_incoming("这不是 JSON") {
            Incoming::Bad { error, .. } => assert!(error.contains("JSON")),
            _ => panic!("坏输入应该报 Bad"),
        }
    }

    #[test]
    fn initialize_echoes_known_version() {
        let mut params = Value::object();
        params.set("protocolVersion", Value::from("2025-06-18"));
        let r = initialize_result(&params);
        assert_eq!(r.get("protocolVersion").unwrap().as_str(), Some("2025-06-18"));
        assert!(r.get("serverInfo").unwrap().get("name").is_some());
        assert!(r.get("capabilities").unwrap().get("tools").is_some());
    }

    #[test]
    fn initialize_falls_back_on_unknown_version() {
        let mut params = Value::object();
        params.set("protocolVersion", Value::from("1999-01-01"));
        let r = initialize_result(&params);
        assert_eq!(r.get("protocolVersion").unwrap().as_str(), Some("2024-11-05"));
    }

    #[test]
    fn tools_list_covers_every_command() {
        let r = tools_list();
        let tools = r.get("tools").unwrap().as_array().unwrap();
        assert_eq!(tools.len(), caps::COMMANDS.len());
        let seek = tools
            .iter()
            .find(|t| t.get("name").unwrap().as_str() == Some("seek"))
            .unwrap();
        assert!(seek.get("inputSchema").is_some());
        assert!(seek.get("description").is_some());
    }
}
