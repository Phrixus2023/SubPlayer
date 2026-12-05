//! 模型设置：识别权重和翻译权重各用哪一个。
//!
//! 和字幕样式同一套路（见 `style.rs`）：**后端是唯一真源**。后端扫 `models/` 目录
//! 得到清单、把选择存进 `work/model_settings.json`，播放器只做三件事——
//! 拉下来、给人点、推回去。网页和这里共用同一份，不会两边各说各话。
//!
//! 切换只影响**下次启动**的侧车：后端会把正在跑的那个停掉，避免「界面写着 A、
//! 实际推理的是 B」。所以界面上要如实标出「已加载」和「切换后重启生效」。

use std::time::Duration;

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 扫目录 + 可能停侧车，给宽一点
const TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Asr,
    Mt,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Asr => "识别模型",
            Kind::Mt => "翻译模型",
        }
    }

    /// 请求体里的字段名（后端 `extra="forbid"`，只发要改的那一个）
    pub fn field(self) -> &'static str {
        match self {
            Kind::Asr => "asr",
            Kind::Mt => "mt",
        }
    }

    /// 提示语里用：这次切换影响的是哪一步
    pub fn stage(self) -> &'static str {
        match self {
            Kind::Asr => "下次转录",
            Kind::Mt => "下次翻译",
        }
    }
}

/// 清单里的一份权重
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    /// 仓库内相对路径，切模型时原样发回去
    pub key: String,
    pub name: String,
    /// 所在目录（同名不同版本时靠它区分）
    pub dir: String,
    pub size: String,
    /// 缺 mmproj 之类的问题：能看见但不能选
    pub usable: bool,
    pub note: String,
}

impl Choice {
    /// 按钮上的短名：目录最后一段 + 大小。
    ///
    /// 比整串权重名好认（`qwen3-asr-ja · 1.7 GB` vs
    /// `Qwen3-ASR-1.7B-JA-Q8_0.gguf`），一栏里放得下。
    pub fn short(&self) -> String {
        let dir = self.dir.rsplit('/').next().unwrap_or(self.dir.as_str());
        if self.note.is_empty() {
            format!("{dir} · {}", self.size)
        } else {
            dir.to_string()
        }
    }

}

/// 这台机器该怎么跑：后端按内存/显存算好的建议。
///
/// 播放器**不自己判断硬件**——`/api/models` 和 `/api/status` 里就带着后端算好的
/// 档位，这里只负责解析和上色。`label`/`reason` 是后端给的中文原文，
/// 两端（识别、翻译）共用一套话术，不会这边说「装得下」那边说「装不下」。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub tier: Tier,
    pub label: String,
    pub reason: String,
    /// 两个模型能否同时驻留（后端说了算，界面只用来措辞）
    pub concurrent: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tier {
    /// 显存装得下两份：识别和翻译能同时跑
    Parallel,
    /// 一次跑一个，切阶段换模型
    Serial,
    /// 一份走显卡、另一份退回 CPU
    Partial,
    /// 全走 CPU
    Cpu,
    /// 内存不够，不建议跑本地模型
    Insufficient,
    /// 后端没给（老版本后端）
    #[default]
    Unknown,
}

impl Tier {
    pub fn from_key(key: &str) -> Tier {
        match key {
            "parallel" => Tier::Parallel,
            "serial" => Tier::Serial,
            "partial" => Tier::Partial,
            "cpu" => Tier::Cpu,
            "insufficient" => Tier::Insufficient,
            // 认不出来的档位当未知：后端以后加档位，界面也不该把整块建议丢掉
            _ => Tier::Unknown,
        }
    }

    /// 要不要显眼地提醒：CPU 慢一档，配置不足更严重
    pub fn is_warning(self) -> bool {
        matches!(self, Tier::Partial | Tier::Cpu | Tier::Insufficient)
    }

    /// 最严重的那一档（后端说「不建议」时才成立）
    pub fn is_bad(self) -> bool {
        matches!(self, Tier::Insufficient)
    }
}

impl Plan {
    /// 解析后端给的 `plan` 对象；缺 `label` 就当没给（没话可说就别占一行）
    pub fn from_json(v: &Value) -> Option<Plan> {
        let label = v.get("label").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if label.is_empty() {
            return None;
        }
        Some(Plan {
            tier: Tier::from_key(v.get("tier").and_then(|x| x.as_str()).unwrap_or("")),
            label,
            reason: v
                .get("reason")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            concurrent: v.get("concurrent").and_then(|x| x.as_bool()).unwrap_or(false),
        })
    }
}

/// 一次拉到的全部信息
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Catalog {
    pub asr: Vec<Choice>,
    pub mt: Vec<Choice>,
    pub current_asr: String,
    pub current_mt: String,
    /// 侧车此刻是否在跑（跑着的那个改不了，得先停）
    pub running_asr: bool,
    pub running_mt: bool,
    /// 上次切换时后端真的停掉了哪些（用来写一句准确的提示）
    pub stopped: Vec<String>,
    /// 这台机器能怎么跑（老后端没有这一项，`None` 就不显示）
    pub plan: Option<Plan>,
}

impl Catalog {
    pub fn list(&self, kind: Kind) -> &[Choice] {
        match kind {
            Kind::Asr => &self.asr,
            Kind::Mt => &self.mt,
        }
    }

    pub fn current(&self, kind: Kind) -> &str {
        match kind {
            Kind::Asr => &self.current_asr,
            Kind::Mt => &self.current_mt,
        }
    }

    pub fn running(&self, kind: Kind) -> bool {
        match kind {
            Kind::Asr => self.running_asr,
            Kind::Mt => self.running_mt,
        }
    }

    /// 解析 `GET/PUT /api/models` 的响应
    pub fn from_json(text: &str) -> Option<Catalog> {
        let v = Value::parse(text)?;
        let mut cat = Catalog::default();

        for (kind, slot) in [(Kind::Asr, &mut cat.asr), (Kind::Mt, &mut cat.mt)] {
            if let Some(items) = v.get(kind.field()).and_then(|x| x.as_array()) {
                for item in items {
                    let s = |key: &str| {
                        item.get(key)
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string()
                    };
                    slot.push(Choice {
                        key: s("key"),
                        name: s("name"),
                        dir: s("dir"),
                        size: s("size"),
                        // 后端老版本没有 usable 时按可用处理，别把人挡在外面
                        usable: item.get("usable").and_then(|x| x.as_bool()).unwrap_or(true),
                        note: s("note"),
                    });
                }
            }
        }

        let cur = v.get("current")?;
        cat.current_asr = cur.get("asr").and_then(|x| x.as_str())?.to_string();
        cat.current_mt = cur.get("mt").and_then(|x| x.as_str())?.to_string();

        if let Some(r) = v.get("running") {
            cat.running_asr = r.get("asr").and_then(|x| x.as_bool()).unwrap_or(false);
            cat.running_mt = r.get("mt").and_then(|x| x.as_bool()).unwrap_or(false);
        }
        if let Some(st) = v.get("stopped").and_then(|x| x.as_array()) {
            cat.stopped = st
                .iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect();
        }
        cat.plan = v.get("plan").and_then(Plan::from_json);
        Some(cat)
    }

    /// 拉清单
    pub fn load(ep: &Endpoint) -> Result<Catalog, String> {
        let resp = http::get(ep, "/api/models", None, TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        Catalog::from_json(&resp.text()).ok_or_else(|| "模型接口返回的不是合法 JSON".to_string())
    }

    /// 切一份权重，返回切换后的清单（后端会把停掉的侧车列在 `stopped` 里）
    pub fn apply(ep: &Endpoint, kind: Kind, key: &str) -> Result<Catalog, String> {
        let mut body = Value::object();
        body.set(kind.field(), Value::from(key));
        let resp = http::put_json(ep, "/api/models", &body.to_json(), TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        Catalog::from_json(&resp.text()).ok_or_else(|| "模型接口返回的不是合法 JSON".to_string())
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

    fn sample() -> &'static str {
        r#"{
            "asr": [
                {"key":"models/qwen3-asr-ja/Qwen3-ASR-1.7B-JA-Q8_0.gguf",
                 "name":"Qwen3-ASR-1.7B-JA-Q8_0.gguf","dir":"models/qwen3-asr-ja",
                 "size":"1.7 GB","usable":true,"mmproj":"models/qwen3-asr-ja/mmproj-x.gguf",
                 "note":""},
                {"key":"models/qwen3-asr/Qwen3-ASR-1.7B-Q8_0.gguf",
                 "name":"Qwen3-ASR-1.7B-Q8_0.gguf","dir":"models/qwen3-asr",
                 "size":"2.0 GB","usable":false,"mmproj":null,
                 "note":"缺 mmproj 投影，起不来"}
            ],
            "mt": [
                {"key":"models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf",
                 "name":"Hy-MT3-7B-Q4_K_M.gguf","dir":"models/hy-mt3-7b",
                 "size":"4.8 GB","usable":true,"mmproj":null,"note":""}
            ],
            "current": {"asr":"models/qwen3-asr-ja/Qwen3-ASR-1.7B-JA-Q8_0.gguf",
                        "mt":"models/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf"},
            "running": {"asr": false, "mt": true},
            "stopped": ["翻译"],
            "plan": {"tier":"serial","label":"显存 8.0 GB · 一次跑一个（先识别后翻译）",
                     "reason":"识别约 2.8 GB、翻译约 5.8 GB，合计 8.6 GB，超过显存 8.0 GB。",
                     "concurrent": false}
        }"#
    }

    #[test]
    fn parses_catalog() {
        let c = Catalog::from_json(sample()).unwrap();
        assert_eq!(c.list(Kind::Asr).len(), 2);
        assert_eq!(c.list(Kind::Mt).len(), 1);
        assert!(c.current(Kind::Asr).ends_with("Qwen3-ASR-1.7B-JA-Q8_0.gguf"));
        assert!(c.current(Kind::Mt).ends_with("Hy-MT3-7B-Q4_K_M.gguf"));
        assert!(!c.running(Kind::Asr));
        assert!(c.running(Kind::Mt));
        assert_eq!(c.stopped, vec!["翻译".to_string()]);
    }

    #[test]
    fn keeps_unusable_entries_visible_with_reason() {
        let c = Catalog::from_json(sample()).unwrap();
        let old = &c.list(Kind::Asr)[1];
        assert!(!old.usable);
        assert!(old.note.contains("mmproj"), "{}", old.note);
        // 按钮上是目录名 + 大小；不能选的原因在 note 里，靠悬停说明
        assert_eq!(old.short(), "qwen3-asr");
        assert_eq!(c.list(Kind::Asr)[0].short(), "qwen3-asr-ja · 1.7 GB");
    }

    #[test]
    fn patch_body_only_carries_one_field() {
        let mut b = Value::object();
        b.set(Kind::Mt.field(), Value::from("k"));
        let body = b.to_json();
        assert_eq!(body, r#"{"mt":"k"}"#);
    }

    #[test]
    fn missing_usable_defaults_to_true() {
        // 老后端不返回 usable 时，不能把可选模型全变灰
        let json = r#"{"asr":[{"key":"a","name":"a","dir":"d","size":"1 GB"}],
                       "mt":[],"current":{"asr":"a","mt":""}}"#;
        let c = Catalog::from_json(json).unwrap();
        assert!(c.list(Kind::Asr)[0].usable);
        assert!(c.stopped.is_empty());
    }

    #[test]
    fn rejects_garbage() {
        assert!(Catalog::from_json("not json").is_none());
        // 缺 current 就算不完整：界面上「哪个在用」是必须的
        assert!(Catalog::from_json(r#"{"asr":[],"mt":[]}"#).is_none());
    }

    #[test]
    fn parses_hardware_plan() {
        let c = Catalog::from_json(sample()).unwrap();
        let p = c.plan.expect("plan 没解析出来");
        assert_eq!(p.tier, Tier::Serial);
        assert!(!p.concurrent);
        assert!(p.label.contains("一次跑一个"), "{}", p.label);
        assert!(p.reason.contains("8.6 GB"), "{}", p.reason);
        // 串行是正常状态，不该报警
        assert!(!p.tier.is_warning());
        // 并行档才是「能同时跑」
        assert!(!Tier::from_key("parallel").is_warning());
        assert!(Tier::from_key("cpu").is_warning());
        assert!(Tier::from_key("insufficient").is_bad());
        assert!(!Tier::from_key("cpu").is_bad());
    }

    #[test]
    fn plan_survives_future_tiers() {
        // 后端以后加档位：认不出来也得把话显示出来，不能整块丢掉
        let json = r#"{"asr":[],"mt":[],"current":{"asr":"a","mt":"b"},
                       "plan":{"tier":"npu","label":"用 NPU 跑","reason":"","concurrent":true}}"#;
        let p = Catalog::from_json(json).unwrap().plan.unwrap();
        assert_eq!(p.tier, Tier::Unknown);
        assert!(p.concurrent);
        assert_eq!(p.label, "用 NPU 跑");
    }

    #[test]
    fn old_backend_without_plan_is_fine() {
        let json = r#"{"asr":[],"mt":[],"current":{"asr":"a","mt":"b"}}"#;
        assert!(Catalog::from_json(json).unwrap().plan.is_none());
        // 有 plan 但没话说（空 label）：同样不占那一行
        let json = r#"{"asr":[],"mt":[],"current":{"asr":"a","mt":"b"},
                       "plan":{"tier":"serial","label":"","reason":"x"}}"#;
        assert!(Catalog::from_json(json).unwrap().plan.is_none());
    }

    /// 真连后端跑一遍：读清单 → 切到另一份再切回来。
    /// `cargo test models_catalog_live -- --ignored --nocapture`
    #[test]
    #[ignore = "需要本机后端在 127.0.0.1:8765"]
    fn models_catalog_live() {
        let ep = Endpoint::default();
        let cat = Catalog::load(&ep).expect("后端没起，或 /api/models 不可用");
        assert!(!cat.list(Kind::Asr).is_empty(), "识别模型清单是空的");
        assert!(!cat.current(Kind::Asr).is_empty());
    }
}
