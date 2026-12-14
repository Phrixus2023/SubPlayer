//! 直播列表的后台接口：开播检测 + 后台录制。
//!
//! 播放器只跟本机后端说话（`127.0.0.1:8765`），抖音那套解析/风控仍在
//! `app/live.py`、录制在 `app/live_rec.py`。这一层只负责把 JSON 拆成结构。
//!
//! 两个接口都是「批量」语义：列表一次问一批，回来按 URL 对上号，
//! 前端不必为每一行单独起线程。

use std::time::Duration;

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 批量探测：后端并行 4 路、单条最长 25 秒，这里给足余量
const STATUS_TIMEOUT: Duration = Duration::from_secs(35);
/// 开始录制要先解析再连上 CDN，比单纯探测慢
const RECORD_TIMEOUT: Duration = Duration::from_secs(45);

/// 一个地址的探测状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LiveState {
    /// 还没探过（刚加进列表、或者探测还没回来）
    #[default]
    Unknown,
    Live,
    Offline,
    /// 探测本身出错（网络、解析失败），不是「没开播」
    Error,
}

/// 单个地址的探测结果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Status {
    pub url: String,
    pub state: LiveState,
    /// 房间标题
    pub title: String,
    /// 主播名
    pub anchor: String,
    /// 失败原因（`state == Error/Offline` 时后端会给一句中文）
    pub note: String,
}

impl Status {
    /// 列表上显示的名字：主播名优先，其次标题
    pub fn label(&self) -> String {
        if !self.anchor.is_empty() {
            self.anchor.clone()
        } else {
            self.title.clone()
        }
    }
}

/// 录制任务的一条状态
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecJob {
    pub url: String,
    /// 落盘位置（后端的绝对路径）
    pub path: String,
    /// 主播名（后端从直播标题拿的）
    pub title: String,
    pub recording: bool,
    /// 停止后正在转封装（还没真正收尾）
    pub finalizing: bool,
    pub bytes: u64,
    /// 开始录的时间（Unix 秒；0 = 不知道）
    pub started: f64,
    pub error: String,
}

impl RecJob {
    pub fn from_json(v: &Value) -> RecJob {
        RecJob {
            url: text(v, "url"),
            path: text(v, "path"),
            title: text(v, "title"),
            recording: v.get("recording").and_then(Value::as_bool).unwrap_or(false),
            finalizing: v.get("finalizing").and_then(Value::as_bool).unwrap_or(false),
            bytes: v.get("bytes").and_then(Value::as_f64).unwrap_or(0.0) as u64,
            started: v.get("started").and_then(Value::as_f64).unwrap_or(0.0),
            error: text(v, "error"),
        }
    }
}

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string()
}

/// 错误体里挑一句人话（后端是 `{"detail":"…"}`）
fn brief(text: &str) -> Option<String> {
    if let Some(v) = Value::parse(text) {
        if let Some(d) = v.get("detail").and_then(|x| x.as_str()) {
            let d = d.trim();
            if !d.is_empty() {
                return Some(d.to_string());
            }
        }
    }
    let t: String = text.trim().chars().take(120).collect();
    if t.is_empty() { None } else { Some(t) }
}

/// 批量探测「在不在播」。空列表直接返回，不发请求。
pub fn statuses(ep: &Endpoint, urls: &[String]) -> Result<Vec<Status>, String> {
    if urls.is_empty() {
        return Ok(Vec::new());
    }
    let mut body = Value::object();
    body.set(
        "urls",
        Value::Arr(urls.iter().map(|u| Value::from(u.as_str())).collect()),
    );
    let resp = http::post_json(ep, "/api/live/status", &body.to_json(), STATUS_TIMEOUT)?;
    if !resp.is_ok() {
        return Err(brief(&resp.text())
            .unwrap_or_else(|| format!("后端返回 HTTP {}", resp.status)));
    }
    let v = Value::parse(&resp.text()).ok_or("后端返回的不是 JSON")?;
    let items = v
        .get("items")
        .and_then(Value::as_array)
        .ok_or("直播状态缺 items")?;
    Ok(items
        .iter()
        .map(|it| {
            let state = match text(it, "state").as_str() {
                "live" => LiveState::Live,
                "offline" => LiveState::Offline,
                "error" => LiveState::Error,
                _ => LiveState::Unknown,
            };
            Status {
                url: text(it, "url"),
                state,
                title: text(it, "title"),
                anchor: text(it, "anchor"),
                note: text(it, "error"),
            }
        })
        .collect())
}

/// 开始 / 停止一个地址的后台录制。
///
/// `start` 失败会带后端的原话（例如「这个直播间当前没在播」），调用方直接 toast。
/// `dir` 空 = 后端默认目录；`fmt` 是 flv / mp4 / mkv / ts（非 flv 收尾转封装）。
pub fn record(
    ep: &Endpoint,
    url: &str,
    start: bool,
    name: &str,
    dir: &str,
    fmt: &str,
) -> Result<RecJob, String> {
    let mut body = Value::object();
    body.set("url", Value::from(url));
    body.set("action", Value::from(if start { "start" } else { "stop" }));
    body.set("name", Value::from(name));
    body.set("dir", Value::from(dir));
    body.set("fmt", Value::from(fmt));
    let resp = http::post_json(ep, "/api/live/record", &body.to_json(), RECORD_TIMEOUT)?;
    if !resp.is_ok() {
        return Err(brief(&resp.text())
            .unwrap_or_else(|| format!("后端返回 HTTP {}", resp.status)));
    }
    let v = Value::parse(&resp.text()).ok_or("后端返回的不是 JSON")?;
    Ok(RecJob::from_json(&v))
}

/// 当前所有录制任务（含已经结束的）
pub fn records(ep: &Endpoint) -> Result<Vec<RecJob>, String> {
    let resp = http::get(ep, "/api/live/records", None, STATUS_TIMEOUT)?;
    if !resp.is_ok() {
        return Err(brief(&resp.text())
            .unwrap_or_else(|| format!("后端返回 HTTP {}", resp.status)));
    }
    let v = Value::parse(&resp.text()).ok_or("后端返回的不是 JSON")?;
    Ok(v.get("items")
        .and_then(Value::as_array)
        .unwrap_or(&[])
        .iter()
        .map(RecJob::from_json)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_status_items() {
        let items: Vec<Status> = {
            let v = Value::parse(
                r#"{"items":[
                    {"url":"u1","state":"live","title":"标题","anchor":"主播","error":""},
                    {"url":"u2","state":"offline","error":"这个直播间当前没在播"},
                    {"url":"u3","state":"error","error":"网络断了"}
                ]}"#,
            )
            .unwrap();
            v.get("items")
                .and_then(Value::as_array)
                .unwrap()
                .iter()
                .map(|it| Status {
                    url: text(it, "url"),
                    state: match text(it, "state").as_str() {
                        "live" => LiveState::Live,
                        "offline" => LiveState::Offline,
                        "error" => LiveState::Error,
                        _ => LiveState::Unknown,
                    },
                    title: text(it, "title"),
                    anchor: text(it, "anchor"),
                    note: text(it, "error"),
                })
                .collect()
        };
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].state, LiveState::Live);
        assert_eq!(items[0].label(), "主播");
        assert_eq!(items[1].state, LiveState::Offline);
        assert_eq!(items[1].label(), "");
        assert_eq!(items[2].state, LiveState::Error);
    }

    #[test]
    fn parses_rec_job() {
        let v = Value::parse(
            r#"{"url":"u","path":"D:/x/a.flv","recording":true,"bytes":1024.0,"error":""}"#,
        )
        .unwrap();
        let j = RecJob::from_json(&v);
        assert!(j.recording);
        assert_eq!(j.bytes, 1024);
        assert_eq!(j.path, "D:/x/a.flv");
    }

    #[test]
    fn brief_reads_detail() {
        assert_eq!(
            brief(r#"{"detail":"这个直播间当前没在播"}"#).unwrap(),
            "这个直播间当前没在播"
        );
        assert_eq!(brief("").is_none(), true);
    }
}
