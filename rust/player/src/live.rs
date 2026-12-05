//! 抖音直播（播放侧）：只负责解析后端给的那份 JSON 和记状态。
//!
//! 真正的地址解析在后端 `app/live.py`——那边要拿 ttwid、过风控，用 Python 写
//! 比在 Rust 里重新做一遍划算得多；播放器这边只关心「直链 + 标题」两件事。
//!
//! 直链带签名和有效期，所以这里不缓存、不写盘：每次点「观看直播」都重新解析。

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 解析要过抖音的接口，慢一点但别急着断（实测 1–3 秒）
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

/// 一次解析的结果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub room_id: String,
    pub title: String,
    pub anchor: String,
    /// 档位名，例如 原画 / 高清 HLS
    pub quality: String,
    /// CDN 直链（诊断用，玩家不直接放它：见 play）
    pub url: String,
    /// 走本机后端的播放地址 `/api/live/stream/<房间号>`。
    ///
    /// 不直接把 CDN 直链交给 mpv：抖音 CDN 对 mpv 的 HTTP 客户端一律回 403
    /// （同一个地址用 Python 拉是 200，换 UA/Referer 也没用）。由后端中转后，
    /// 出网只有一种客户端，播放器仍然只跟 127.0.0.1 说话。
    pub play: String,
}

impl Resolved {
    /// 解析 `POST /api/live/resolve` 的返回；缺直链就算失败——
    /// 没有 url 的「成功」在播放器里毫无意义，不如当场报错。
    pub fn from_json(text: &str) -> Result<Resolved, String> {
        let v = Value::parse(text).ok_or("后端返回的不是 JSON")?;
        let s = |k: &str| {
            v.get(k)
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let url = s("url");
        let play = s("play_url");
        if play.is_empty() && url.is_empty() {
            return Err("后端没给直播地址".to_string());
        }
        Ok(Resolved {
            room_id: s("room_id"),
            title: s("title"),
            anchor: s("anchor"),
            quality: s("quality"),
            url,
            play,
        })
    }

    /// 真正交给 mpv 的地址：优先走后端中转，老后端没给 play_url 就用直链
    pub fn target(&self) -> &str {
        if self.play.is_empty() {
            &self.url
        } else {
            &self.play
        }
    }

    /// 标题栏上显示的名字：主播名 + 房间标题，避免两个都太长
    pub fn label(&self) -> String {
        match (self.anchor.is_empty(), self.title.is_empty()) {
            (false, true) => self.anchor.clone(),
            (true, false) => self.title.clone(),
            (true, true) => "抖音直播".to_string(),
            // 两个都有：主播名和标题一样时不重复写两遍
            (false, false) if self.anchor == self.title => self.title.clone(),
            (false, false) => format!("{} · {}", self.anchor, self.title),
        }
    }

    /// 请后端把地址解析成直链。
    ///
    /// 只发一个 POST 给本机后端——抖音那套 ttwid/风控在 Python 侧处理，
    /// 播放器不直接碰公网，这样外呼只集中在 `app/live.py` 一处。
    pub fn request(ep: &Endpoint, text: &str) -> Result<Resolved, String> {
        let mut body = Value::object();
        body.set("url", Value::from(text));
        let resp = http::post_json(ep, "/api/live/resolve", &body.to_json(), TIMEOUT)?;
        if !resp.is_ok() {
            return Err(brief(&resp.text()).unwrap_or_else(|| format!("后端返回 HTTP {}", resp.status)));
        }
        Resolved::from_json(&resp.text())
    }
}

/// 错误体里挑一句人话（FastAPI 是 `{"detail":"…"}`）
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
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_payload() {
        let r = Resolved::from_json(
            r#"{"room_id":"348768206786","title":"暗区最蛆之人","anchor":"某主播",
                "quality":"原画","url":"http://cdn/x.flv",
                "play_url":"http://127.0.0.1:8765/api/live/stream/348768206786"}"#,
        )
        .expect("应该能解析");
        assert_eq!(r.room_id, "348768206786");
        assert_eq!(r.quality, "原画");
        assert_eq!(r.url, "http://cdn/x.flv");
        // 有中转地址就放中转地址：直链给 mpv 会被 CDN 403
        assert_eq!(r.target(), r.play);
        assert_eq!(r.label(), "某主播 · 暗区最蛆之人");
    }

    #[test]
    fn rejects_without_url() {
        // 没有任何可播地址的响应不能当成功：加载空地址只会得到黑屏
        assert!(Resolved::from_json(r#"{"title":"x"}"#).is_err());
        assert!(Resolved::from_json(r#"{"url":"   ","play_url":"  "}"#).is_err());
        assert!(Resolved::from_json("not json").is_err());
        // 老后端只有直链：照样能用
        let old = Resolved::from_json(r#"{"url":"http://cdn/x.flv"}"#).unwrap();
        assert_eq!(old.target(), "http://cdn/x.flv");
    }

    #[test]
    fn label_falls_back_to_whatever_exists() {
        let only_title = Resolved {
            title: "标题".into(),
            ..Default::default()
        };
        assert_eq!(only_title.label(), "标题");
        let only_anchor = Resolved {
            anchor: "主播".into(),
            ..Default::default()
        };
        assert_eq!(only_anchor.label(), "主播");
        assert_eq!(Resolved::default().label(), "抖音直播");
        // 主播名和标题一样时别写成「A · A」
        let same = Resolved {
            anchor: "A".into(),
            title: "A".into(),
            ..Default::default()
        };
        assert_eq!(same.label(), "A");
    }
}
