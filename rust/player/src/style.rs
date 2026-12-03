//! 字幕样式：后端是唯一真源，播放器只做三件事——拉下来、给界面拖、推回去。
//!
//! 为什么不在播放器里另存一份参数：网页、导出的 ASS、这里的画面必须一致。
//! 后端 `app/subtitles.py:STYLE_DEFAULTS` 定义一次，`GET/PUT /api/subtitle-style`
//! 读写，写进 `work/subtitle_style.json`。播放器改完样式后后端会 bump 样式版本，
//! ASS 流的 ETag 跟着变，`sub-reload` 下一轮就把新字号换上——不用自己重挂字幕。
//!
//! 数值范围由后端钳（字号 20~72、描边 0~8、贴底 0~200），这里按界面的
//! 滑块范围发，不做二次校验；后端返回什么就信什么。

use std::time::Duration;

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 样式接口很快，不需要等太久
const TIMEOUT: Duration = Duration::from_secs(5);

/// 一套字幕样式（和后端 STYLE_DEFAULTS 一一对应）
#[derive(Debug, Clone, PartialEq)]
pub struct SubStyle {
    pub font: String,
    /// 主行（译文）字号，1080p 基准
    pub fs_main: f64,
    /// 副行（原文）字号
    pub fs_sub: f64,
    pub outline_main: f64,
    pub outline_sub: f64,
    pub shadow_main: f64,
    pub shadow_sub: f64,
    /// 距底边
    pub margin_v: f64,
    pub margin_lr: f64,
    /// 中文折行宽度（字）
    pub wrap_cjk: f64,
    /// 西文折行宽度（字符）
    pub wrap_latin: f64,
    /// 后端给的样式版本号（本地不发回去）
    pub rev: u64,
}

impl Default for SubStyle {
    fn default() -> SubStyle {
        SubStyle {
            font: "Microsoft YaHei".to_string(),
            fs_main: 36.0,
            fs_sub: 30.0,
            outline_main: 1.8,
            outline_sub: 1.5,
            shadow_main: 0.8,
            shadow_sub: 0.6,
            margin_v: 30.0,
            margin_lr: 80.0,
            wrap_cjk: 30.0,
            wrap_latin: 70.0,
            rev: 0,
        }
    }
}

impl SubStyle {
    /// 解析 `{"style":{…},"style_rev":N}`
    pub fn from_json(text: &str) -> Option<SubStyle> {
        let v = Value::parse(text)?;
        let s = v.get("style")?;
        let d = SubStyle::default();
        let num = |key: &str, fallback: f64| -> f64 {
            s.get(key).and_then(|x| x.as_f64()).unwrap_or(fallback)
        };
        Some(SubStyle {
            font: s
                .get("font")
                .and_then(|x| x.as_str())
                .unwrap_or(&d.font)
                .to_string(),
            fs_main: num("fs_main", d.fs_main),
            fs_sub: num("fs_sub", d.fs_sub),
            outline_main: num("outline_main", d.outline_main),
            outline_sub: num("outline_sub", d.outline_sub),
            shadow_main: num("shadow_main", d.shadow_main),
            shadow_sub: num("shadow_sub", d.shadow_sub),
            margin_v: num("margin_v", d.margin_v),
            margin_lr: num("margin_lr", d.margin_lr),
            wrap_cjk: num("wrap_cjk", d.wrap_cjk),
            wrap_latin: num("wrap_latin", d.wrap_latin),
            rev: v.get("style_rev").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64,
        })
    }

    /// 写回后端的请求体。**不发 rev**：后端 `extra="forbid"`，多一个字段就 422。
    pub fn to_json(&self) -> Value {
        let mut o = Value::object();
        o.set("font", Value::from(self.font.as_str()));
        o.set("fs_main", Value::from(self.fs_main));
        o.set("fs_sub", Value::from(self.fs_sub));
        o.set("outline_main", Value::from(self.outline_main));
        o.set("outline_sub", Value::from(self.outline_sub));
        o.set("shadow_main", Value::from(self.shadow_main));
        o.set("shadow_sub", Value::from(self.shadow_sub));
        o.set("margin_v", Value::from(self.margin_v));
        o.set("margin_lr", Value::from(self.margin_lr));
        o.set("wrap_cjk", Value::from(self.wrap_cjk));
        o.set("wrap_latin", Value::from(self.wrap_latin));
        o
    }

    /// 拉当前样式
    pub fn load(ep: &Endpoint) -> Result<SubStyle, String> {
        let resp = http::get(ep, "/api/subtitle-style", None, TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}", resp.status));
        }
        SubStyle::from_json(&resp.text()).ok_or_else(|| "样式接口返回的不是合法 JSON".to_string())
    }

    /// 推一套样式上去，返回后端生效后的那份（可能被钳过）
    pub fn save(ep: &Endpoint, s: &SubStyle) -> Result<SubStyle, String> {
        let resp = http::put_json(ep, "/api/subtitle-style", &s.to_json().to_json(), TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        SubStyle::from_json(&resp.text()).ok_or_else(|| "样式接口返回的不是合法 JSON".to_string())
    }
}

/// 错误体里挑一句人话（FastAPI 是 `{"detail":"…"}`）
fn brief(text: &str) -> String {
    if let Some(v) = Value::parse(text) {
        if let Some(d) = v.get("detail").and_then(|x| x.as_str()) {
            return d.to_string();
        }
    }
    text.trim().chars().take(120).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_style_payload() {
        let json = r#"{"style":{"font":"Microsoft YaHei","fs_main":48,"fs_sub":40,
            "outline_main":2.2,"outline_sub":1.5,"shadow_main":0.8,"shadow_sub":0.6,
            "margin_v":60,"margin_lr":80,"wrap_cjk":28,"wrap_latin":70},"style_rev":7}"#;
        let s = SubStyle::from_json(json).unwrap();
        assert_eq!(s.fs_main, 48.0);
        assert_eq!(s.fs_sub, 40.0);
        assert_eq!(s.margin_v, 60.0);
        assert_eq!(s.wrap_cjk, 28.0);
        assert_eq!(s.rev, 7);
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        // 老后端没有新字段：不能解析失败，缺什么用默认值
        let s = SubStyle::from_json(r#"{"style":{"fs_main":44},"style_rev":2}"#).unwrap();
        assert_eq!(s.fs_main, 44.0);
        assert_eq!(s.margin_v, 30.0);
        assert_eq!(s.font, "Microsoft YaHei");
    }

    #[test]
    fn payload_has_no_rev_field() {
        let mut s = SubStyle::default();
        s.rev = 9;
        let body = s.to_json().to_json();
        assert!(!body.contains("rev"), "{body}");
        assert!(body.contains("\"fs_main\":36"), "{body}");
    }

    #[test]
    fn rejects_non_style_json() {
        assert!(SubStyle::from_json("{}").is_none());
        assert!(SubStyle::from_json("not json").is_none());
    }

    /// 真连后端跑一遍：读 → 改 → 再读 → 恢复原样。
    /// 默认忽略（需要本机 8765 起着）：
    /// `cargo test style_roundtrip_live -- --ignored --nocapture`
    #[test]
    #[ignore = "需要本机后端在 127.0.0.1:8765"]
    fn style_roundtrip_live() {
        let ep = Endpoint::default();
        let orig = SubStyle::load(&ep).expect("后端没起，或 /api/subtitle-style 不可用");
        let mut want = orig.clone();
        want.fs_main = if orig.fs_main >= 44.0 { 36.0 } else { 44.0 };
        let got = SubStyle::save(&ep, &want).expect("写入样式失败");
        assert_eq!(got.fs_main, want.fs_main);
        assert!(got.rev > orig.rev, "改完版本号应该变大");
        // 干净收尾：把原来的还回去
        let back = SubStyle::save(&ep, &orig).expect("恢复样式失败");
        assert_eq!(back.fs_main, orig.fs_main);
    }
}
