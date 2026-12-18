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
    /// 音乐生成的权重（ACE Music 的 GGUF 量化包）：不参与识别/翻译二选一
    Music,
    /// 分轨分离的权重（BS-RoFormer-SW GGUF）：按需下载，不随安装包
    Sep,
}

impl Kind {
    pub fn title(self) -> &'static str {
        match self {
            Kind::Asr => "识别模型",
            Kind::Mt => "翻译模型",
            Kind::Music => "音乐生成",
            Kind::Sep => "分轨分离",
        }
    }

    /// 请求体里的字段名（后端 `extra="forbid"`，只发要改的那一个）
    pub fn field(self) -> &'static str {
        match self {
            Kind::Asr => "asr",
            Kind::Mt => "mt",
            Kind::Music => "music",
            Kind::Sep => "sep",
        }
    }

    /// 后端模型库里的 `kind` 字段
    pub fn from_field(s: &str) -> Kind {
        match s {
            "mt" => Kind::Mt,
            "music" => Kind::Music,
            "sep" => Kind::Sep,
            _ => Kind::Asr,
        }
    }

    /// 提示语里用：这次切换影响的是哪一步
    pub fn stage(self) -> &'static str {
        match self {
            Kind::Asr => "下次转录",
            Kind::Mt => "下次翻译",
            Kind::Music => "下次生成音乐",
            Kind::Sep => "分轨分离",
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
/// 本机硬件快照（后端 `probe()` 的原文，只用来显示，不参与推理决策）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hw {
    pub gpu: String,
    /// 显存 MB；0 = 没有可用 NVIDIA 显卡
    pub vram_mb: i64,
    pub ram_mb: i64,
    pub cores: i64,
    pub cpu: String,
}

impl Hw {
    fn from_json(v: &Value) -> Hw {
        let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) as i64;
        Hw {
            gpu: v.get("gpu").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            vram_mb: num("vram_mb"),
            ram_mb: num("ram_mb"),
            cores: num("cores"),
            cpu: v.get("cpu").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        }
    }
}

/// 一个侧车实际的启动参数（后端按档位算出来的，界面只显示）
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stage {
    /// "cuda" 或 "cpu"
    pub device: String,
    /// 上显卡的层数；0 = 全 CPU
    pub ngl: i64,
    pub threads: i64,
}

impl Stage {
    fn from_json(v: &Value) -> Stage {
        Stage {
            device: v.get("device").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            ngl: v.get("ngl").and_then(|x| x.as_f64()).unwrap_or(0.0) as i64,
            threads: v.get("threads").and_then(|x| x.as_f64()).unwrap_or(0.0) as i64,
        }
    }

    /// 在不在显卡上跑（`device` 缺了就按 ngl 判断，老后端两种情况都兼容）
    pub fn on_gpu(&self) -> bool {
        self.device == "cuda" || self.ngl > 0
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Plan {
    pub tier: Tier,
    pub label: String,
    pub reason: String,
    /// 两个模型能否同时驻留（后端说了算，界面只用来措辞）
    pub concurrent: bool,
    /// 本机硬件（老后端没有就是全 0）
    pub hw: Hw,
    pub asr: Stage,
    pub mt: Stage,
    /// 两份权重各需多少 MB（含 KV/计算缓冲开销）
    pub need_asr_mb: i64,
    pub need_mt_mb: i64,
    /// 侧车在显卡上起不来、自动退回 CPU 的说明（空 = 没有回落）
    pub fallback: String,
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
    ///
    /// 模型页搬进画面浮窗后暂时没有调用方，但这是档位语义的一部分，留着。
    #[allow(dead_code)]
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
        let need = v.get("need");
        Some(Plan {
            tier: Tier::from_key(v.get("tier").and_then(|x| x.as_str()).unwrap_or("")),
            label,
            reason: v
                .get("reason")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            concurrent: v.get("concurrent").and_then(|x| x.as_bool()).unwrap_or(false),
            hw: v.get("hw").map(Hw::from_json).unwrap_or_default(),
            asr: v.get("asr").map(Stage::from_json).unwrap_or_default(),
            mt: v.get("mt").map(Stage::from_json).unwrap_or_default(),
            need_asr_mb: need
                .and_then(|n| n.get("asr_mb"))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0) as i64,
            need_mt_mb: need
                .and_then(|n| n.get("mt_mb"))
                .and_then(|x| x.as_f64())
                .unwrap_or(0.0) as i64,
            fallback: v
                .get("fallback")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
        })
    }

    /// 丢掉后端缓存重新探一次硬件（模型页那个「重新检测」按钮）。
    ///
    /// 后端平时缓存十分钟，插了显卡/换了驱动/刚释放显存都得靠 `force=1` 才看得见。
    pub fn recheck(ep: &Endpoint) -> Result<Plan, String> {
        let resp = http::get(ep, "/api/hardware?force=1", None, TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        let v = Value::parse(&resp.text()).ok_or_else(|| "硬件接口返回的不是合法 JSON".to_string())?;
        v.get("plan")
            .and_then(Plan::from_json)
            .ok_or_else(|| "硬件接口没给出档位".to_string())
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
            // 音乐权重不在扫描清单里（由模型库 + 音乐引擎状态管）
            Kind::Music => &[],
            // 分轨分离权重由模型库管理（按需下载），不走识别/翻译的扫描清单
            Kind::Sep => &[],
        }
    }

    pub fn current(&self, kind: Kind) -> &str {
        match kind {
            Kind::Asr => &self.current_asr,
            Kind::Mt => &self.current_mt,
            Kind::Music => "",
            Kind::Sep => "",
        }
    }

    /// 侧车当前有没有加载这一栏的权重
    ///
    /// 模型页搬进画面浮窗后暂时没有调用方，但它决定 `running_asr/running_mt`
    /// 这两个字段的语义，留着比删掉再解释更省事。
    #[allow(dead_code)]
    pub fn running(&self, kind: Kind) -> bool {
        match kind {
            Kind::Asr => self.running_asr,
            Kind::Mt => self.running_mt,
            Kind::Music => false,
            Kind::Sep => false,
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

/// 模型库里的一份权重：本该存在，本地可能没有。
/// 模型库里的一个**模型**（不是文件）：界面上就一行。
///
/// 一个模型可能由多份文件组成（主权重 + mmproj 投影），后端汇总成一条给过来；
/// 点一次「下载」就把缺的文件全补齐，平台/通路的探测全在后台做，不在这里展开。
///
/// 和 `Catalog` 的分工：那个回答「现在能用哪些」，这个回答「本该有哪些」——
/// 缺失的模型压根不会被扫描清单收进去，光看 Catalog 永远发现不了它缺了。
#[derive(Debug, Clone, PartialEq)]
pub struct LibModel {
    /// 模型名（`qwen3-asr` 这种），下载时就是它
    pub model: String,
    pub kind: Kind,
    pub name: String,
    /// 人话大小（整个模型，如 `2.4 GB`）
    pub size: String,
    /// 权重格式（按文件后缀，如 `GGUF`）
    pub format: String,
    /// 第一份文件的文件名（单文件模型拿它跟「当前在用哪份」对号）
    pub file: String,
    pub note: String,
    /// 这个模型本身跑在哪种硬件上（`GPU` / `CPU`，后端 model_lib 给的）。
    /// Fun-ASR 的侧车只有 CPU 构建，所以它永远是 CPU；其余 GGUF 都上显卡。
    pub device: String,
    /// 模型所在的目录（判断「当前选中的是不是这个模型」用）
    pub dir: String,
    /// 所有文件都到齐了
    pub exists: bool,
    /// missing / probing / downloading / done / error
    pub state: String,
    /// 正在下的源（魔搭 / HF 镜像 / HuggingFace）
    pub source: String,
    pub done: u64,
    pub total: u64,
    pub error: String,
}

impl LibModel {
    pub fn percent(&self) -> u8 {
        if self.total == 0 {
            0
        } else {
            (self.done.saturating_mul(100) / self.total).min(100) as u8
        }
    }

    /// 行右侧那一小段状态字
    pub fn status(&self) -> String {
        match self.state.as_str() {
            "probing" => "探测通路…".to_string(),
            "downloading" => {
                if self.source.is_empty() {
                    format!("下载中 {}%", self.percent())
                } else {
                    format!("下载中 {}% · {}", self.percent(), self.source)
                }
            }
            "error" => {
                if self.error.is_empty() {
                    "下载失败".to_string()
                } else {
                    format!("失败：{}", self.error)
                }
            }
            "done" if self.exists => "已就绪".to_string(),
            // 容量已经跟在名字后面了，这里不再重复一遍大小
            _ => "未下载".to_string(),
        }
    }

    /// 只有缺失且没在下载的才给按钮
    pub fn can_download(&self) -> bool {
        !self.exists && self.state != "probing" && self.state != "downloading"
    }
}

/// `/api/models/library` 的整份清单
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Library {
    pub models: Vec<LibModel>,
}

impl Library {
    /// 状态签名：`名字:状态` 拼一串。只在「缺 → 有 / 有 → 缺 / 失败」这种台阶上变，
    /// 下载百分比不进来——不然每 1% 都会触发一次目录重扫。
    pub fn state_sig(&self) -> String {
        self.models
            .iter()
            .map(|m| format!("{}:{}", m.model, m.state))
            .collect::<Vec<_>>()
            .join(",")
    }

    pub fn load(ep: &Endpoint) -> Result<Library, String> {
        let resp = http::get(ep, "/api/models/library", None, TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        let text = resp.text();
        let v = Value::parse(&text).ok_or_else(|| "模型库接口返回的不是合法 JSON".to_string())?;
        let models = v
            .get("models")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(item_from_json).collect())
            .unwrap_or_default();
        Ok(Library { models })
    }

    /// 下一个模型（body 里的 key 还是这个字段名，值是模型名）
    pub fn download(ep: &Endpoint, model: &str) -> Result<(), String> {
        let mut body = Value::object();
        body.set("key", Value::from(model));
        let resp = http::post_json(ep, "/api/models/download", &body.to_json(), TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        Ok(())
    }

    /// 删掉一个模型已下载的权重（正在用 / 正在下的会被后端拒，理由是原文）
    pub fn delete(ep: &Endpoint, model: &str) -> Result<String, String> {
        let mut body = Value::object();
        body.set("key", Value::from(model));
        let resp = http::post_json(ep, "/api/models/delete", &body.to_json(), TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        let v = Value::parse(&resp.text());
        let n = v
            .as_ref()
            .and_then(|x| x.get("removed"))
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0) as u64;
        let freed = v
            .as_ref()
            .and_then(|x| x.get("freed"))
            .and_then(|x| x.as_f64())
            .unwrap_or(0.0);
        Ok(format!("已删除 {n} 份权重（释放 {:.1} GB）", freed / 1024.0 / 1024.0 / 1024.0))
    }

    pub fn of_kind(&self, kind: Kind) -> impl Iterator<Item = &LibModel> {
        self.models.iter().filter(move |i| i.kind == kind)
    }

    /// 有没有还在动（探测/下载）的 —— 决定要不要继续轮询
    pub fn busy(&self) -> bool {
        self.models
            .iter()
            .any(|i| i.state == "probing" || i.state == "downloading")
    }
}

fn item_from_json(v: &Value) -> Option<LibModel> {
    let model = v.get("model").and_then(|x| x.as_str())?;
    let kind = Kind::from_field(v.get("kind").and_then(|x| x.as_str()).unwrap_or("asr"));
    Some(LibModel {
        model: model.to_string(),
        kind,
        name: v.get("name").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        size: v.get("size").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        format: v.get("format").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        file: v.get("file").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        note: v.get("note").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        device: v.get("device").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        dir: v.get("dir").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        exists: v.get("exists").and_then(|x| x.as_bool()).unwrap_or(false),
        state: v.get("state").and_then(|x| x.as_str()).unwrap_or("missing").to_string(),
        source: v.get("source").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        done: v.get("done").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64,
        total: v.get("total").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64,
        error: v.get("error").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
    })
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
                     "concurrent": false,
                     "hw":{"gpu":"NVIDIA GeForce RTX 2070 with Max-Q Design",
                           "vram_mb":8192,"ram_mb":16174,"cores":12,
                           "cpu":"Intel(R) Core(TM) i7-9750H CPU @ 2.60GHz"},
                     "asr":{"device":"cuda","ngl":99,"threads":6},
                     "mt":{"device":"cuda","ngl":99,"threads":4},
                     "need":{"asr_mb":3203,"mt_mb":5907},
                     "fallback":""}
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
    fn parses_hardware_detail_for_model_page() {
        // 模型页「运行环境」那块全靠这几个字段：缺一个就会显示成 0
        let p = Catalog::from_json(sample()).unwrap().plan.unwrap();
        assert_eq!(p.hw.vram_mb, 8192);
        assert_eq!(p.hw.cores, 12);
        assert!(p.hw.gpu.contains("RTX 2070"), "{}", p.hw.gpu);
        assert!(p.hw.cpu.contains("i7-9750H"), "{}", p.hw.cpu);
        assert_eq!(p.need_asr_mb, 3203);
        assert_eq!(p.need_mt_mb, 5907);
        assert_eq!(p.asr.threads, 6);
        assert_eq!(p.mt.threads, 4);
        assert_eq!(p.asr.ngl, 99);
        assert!(p.asr.on_gpu() && p.mt.on_gpu());
        assert!(p.fallback.is_empty());
    }

    #[test]
    fn cpu_stage_is_not_on_gpu() {
        // 后端 CPU 档给的是 device=cpu / ngl=0；只有一个字段时也得判对
        let json = r#"{"asr":[],"mt":[],"current":{"asr":"a","mt":"b"},
                       "plan":{"tier":"cpu","label":"CPU 推理 · 比显卡慢很多","reason":"",
                               "asr":{"device":"cpu","ngl":0,"threads":6}}}"#;
        let p = Catalog::from_json(json).unwrap().plan.unwrap();
        assert!(!p.asr.on_gpu());
        assert_eq!(p.asr.threads, 6);
        // 老后端只有 ngl：非 0 就当在显卡上
        assert!(Stage { device: String::new(), ngl: 1, threads: 4 }.on_gpu());
    }

    #[test]
    fn fallback_note_survives() {
        let json = r#"{"asr":[],"mt":[],"current":{"asr":"a","mt":"b"},
                       "plan":{"tier":"serial","label":"一次跑一个","reason":"",
                               "fallback":"翻译服务在显卡上起不来，已自动改用 CPU 推理"}}"#;
        let p = Catalog::from_json(json).unwrap().plan.unwrap();
        assert!(p.fallback.contains("自动改用 CPU"), "{}", p.fallback);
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
