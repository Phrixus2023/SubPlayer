//! ACE Music v1 Flash：音乐生成界面要的状态、表单和请求。
//!
//! 推理不在播放器里：后端起 `audiocpp_server`（GGUF + Vulkan），这里只跟
//! `/api/music/*` 说话——查状态、提交、轮进度、取成品、删。
//! 和模型设置同一套路：后端是唯一真源，界面不自己判断「装没装」。

use std::time::Duration;

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 查状态要问一下引擎进程和权重目录，给宽一点
const TIMEOUT: Duration = Duration::from_secs(15);

/// 曲库里的一首
#[derive(Debug, Clone, PartialEq)]
pub struct Song {
    pub id: String,
    pub title: String,
    /// 后端原始状态：running / complete / failed / stopped …
    pub status: String,
    /// 已生成（或成品）的秒数
    pub seconds: f64,
    /// 这首歌要生成多长（进度条的分母）
    pub duration: f64,
    /// 落盘后的本地文件；空串 = 还没取回来
    pub file: String,
    /// 生成时给过的参数摘要（"90 BPM · F# minor · 15 步"），空串 = 全默认
    pub params: String,
    /// 这首歌有模型写的 ABC 谱（生成时勾了「先写谱」），界面才给「乐谱」入口
    pub has_score: bool,
    /// 分离出来的分轨（人声 / 鼓 / 贝斯 / 吉他 / 钢琴 / 其他）；空 = 还没分过
    pub stems: Vec<Stem>,
    /// 分轨分离状态：""（没分过）/ running / complete / failed
    pub stem_status: String,
    /// 分离失败的原因
    pub stem_error: String,
}

/// 一条分轨：id 是引擎的轨名，file 是落盘的 mp3
#[derive(Debug, Clone, PartialEq)]
pub struct Stem {
    pub id: String,
    pub file: String,
}

impl Stem {
    /// 界面上显示的中文名
    pub fn label(&self) -> &str {
        match self.id.as_str() {
            "vocals" => "人声",
            "drums" => "鼓",
            "bass" => "贝斯",
            "guitar" => "吉他",
            "piano" => "钢琴",
            "other" => "其他",
            other => other,
        }
    }
}

impl Song {
    #[cfg(test)]
    pub fn done(&self) -> bool {
        self.status == "complete"
    }

    pub fn label(&self) -> String {
        if self.title.is_empty() {
            "未命名".to_string()
        } else {
            self.title.clone()
        }
    }

    /// 列表第二行：状态 + 时长
    pub fn meta(&self) -> String {
        let state = match self.status.as_str() {
            "queued" | "created" => "排队中",
            "running" => "生成中",
            "complete" => "已完成",
            "failed" => "失败",
            "stopped" => "已停止",
            "paused" => "已暂停",
            "" => "未知",
            other => other,
        };
        if self.seconds > 0.5 {
            let tail = if self.params.is_empty() {
                String::new()
            } else {
                format!(" · {}", self.params)
            };
            format!("{state} · {}{tail}", clock(self.seconds))
        } else {
            state.to_string()
        }
    }
}

pub fn clock(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

/// 一份量化包：`ace-music-v1-flash-q4_0.gguf` 之类
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Variant {
    /// 文件名，切换时原样发给后端
    pub file: String,
    /// 占多少 MB（后端给的整数）
    pub mb: u64,
}

impl Variant {
    /// `Q8_0` / `Q4_0` / `F16`，从文件名里抠
    pub fn tag(&self) -> String {
        let low = self.file.to_ascii_lowercase();
        if low.contains("q8_0") {
            "Q8_0".to_string()
        } else if low.contains("q4_0") {
            "Q4_0".to_string()
        } else if low.contains("f16") {
            "F16".to_string()
        } else {
            low.trim_end_matches(".gguf").to_string()
        }
    }

    pub fn size_text(&self) -> String {
        if self.mb == 0 {
            String::new()
        } else if self.mb >= 1024 {
            format!("{:.1} GB", self.mb as f64 / 1024.0)
        } else {
            format!("{} MB", self.mb)
        }
    }
}

/// 旁挂引擎的全貌
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// 找到官方程序了吗
    pub installed: bool,
    /// 服务在跑（能提交）
    pub running: bool,
    /// 权重齐全（服务才起得来）
    pub weights: bool,
    /// warming / ready / cold / failed
    pub readiness: String,
    /// 权重形态：`cpp`（GGUF，无需 torch）或 `pytorch`（safetensors）
    pub backend: String,
    /// 实际跑的设备，例如 `Vulkan0`；服务没起时为空
    pub device: String,
    /// 权重目录占多少字节（当前选中的那份）
    pub size: u64,
    /// 当前选中的量化包文件名
    pub active: String,
    /// 目录里躺着几份量化包（q8_0 / q4_0 / f16）
    pub variants: Vec<Variant>,
    /// 后台「启动中」/ 失败原因
    pub job: String,
    pub error: String,
    pub hint: String,
    pub songs: Vec<Song>,
}

impl State {
    pub fn load(ep: &Endpoint) -> Result<State, String> {
        let resp = http::get(ep, "/api/music/state", None, TIMEOUT)?;
        if !resp.is_ok() {
            return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
        }
        let v = Value::parse(&resp.text()).ok_or_else(|| "音乐状态不是合法 JSON".to_string())?;
        let flag = |k: &str| v.get(k).and_then(|x| x.as_bool()).unwrap_or(false);
        let text = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string()
        };
        let songs = v
            .get("songs")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(song_from_json).collect())
            .unwrap_or_default();
        let job = v
            .get("job")
            .map(|j| {
                let state = j.get("state").and_then(|x| x.as_str()).unwrap_or("idle");
                if state == "failed" {
                    j.get("error").and_then(|x| x.as_str()).unwrap_or("启动失败").to_string()
                } else {
                    state.to_string()
                }
            })
            .unwrap_or_else(|| "idle".to_string());
        Ok(State {
            installed: flag("installed"),
            running: flag("running"),
            weights: flag("weights"),
            readiness: text("readiness"),
            backend: text("backend"),
            device: text("audio_device"),
            size: v.get("size").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64,
            active: text("active"),
            variants: v
                .get("variants")
                .and_then(|x| x.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|o| {
                            let file = o.get("file").and_then(|x| x.as_str())?.to_string();
                            let mb = o.get("mb").and_then(|x| x.as_f64()).unwrap_or(0.0) as u64;
                            Some(Variant { file, mb })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            job,
            error: String::new(),
            hint: text("install_hint"),
            songs,
        })
    }

    /// 引擎能不能接活
    #[cfg(test)]
    pub fn usable(&self) -> bool {
        self.running && self.readiness == "ready"
    }

    /// 一句人话，画在生成视图顶上
    pub fn line(&self) -> String {
        if !self.installed {
            return "未安装官方引擎".to_string();
        }
        if !self.weights {
            return "权重没下载（约 6.3 GB）".to_string();
        }
        if !self.running {
            if self.job == "starting" {
                return "服务启动中…（加载约 6.3 GB 权重，要等一会儿）".to_string();
            }
            if self.job == "failed" {
                return format!("启动失败：{}", self.error_or_job());
            }
            return "服务未启动".to_string();
        }
        match self.readiness.as_str() {
            "ready" => format!("就绪 · {} 已生成", self.songs.len()),
            "warming" => "模型加载中…".to_string(),
            "failed" => "加载失败，看服务日志".to_string(),
            "" => "服务在跑".to_string(),
            other => other.to_string(),
        }
    }

    fn error_or_job(&self) -> String {
        if self.error.is_empty() {
            self.job.clone()
        } else {
            self.error.clone()
        }
    }

    pub fn size_text(&self) -> String {
        if self.size == 0 {
            String::new()
        } else {
            format!("{:.1} GB", self.size as f64 / 1024.0 / 1024.0 / 1024.0)
        }
    }

}

fn song_from_json(v: &Value) -> Option<Song> {
    // 后端把生成时真正给过的参数存成 params，这里折成一行短摘要
    let mut bits: Vec<String> = Vec::new();
    if let Some(p) = v.get("params") {
        if let Some(bpm) = p.get("bpm").and_then(|x| x.as_f64()) {
            bits.push(format!("{bpm:.0} BPM"));
        }
        if let Some(key) = p.get("keyscale").and_then(|x| x.as_str()) {
            if !key.is_empty() {
                bits.push(key.to_string());
            }
        }
        if let Some(meter) = p.get("timesignature").and_then(|x| x.as_str()) {
            if !meter.is_empty() {
                bits.push(format!("{meter}/4"));
            }
        }
        if let Some(steps) = p.get("steps").and_then(|x| x.as_f64()) {
            bits.push(format!("{steps:.0} 步"));
        }
        if let Some(redo) = p.get("redo").and_then(|x| x.as_f64()) {
            bits.push(format!("重绘 {redo:.0}"));
        }
        if p.get("score").and_then(|x| x.as_str()).is_some_and(|s| !s.is_empty()) {
            bits.push("按谱".to_string());
        }
    }
    Some(Song {
        id: v.get("id").and_then(|x| x.as_str())?.to_string(),
        title: v.get("title").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        status: v.get("status").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        seconds: v.get("seconds").and_then(|x| x.as_f64()).unwrap_or(0.0),
        duration: v.get("duration").and_then(|x| x.as_f64()).unwrap_or(0.0),
        file: v.get("file").and_then(|x| x.as_str()).unwrap_or_default().to_string(),
        params: bits.join(" · "),
        has_score: v.get("has_score").and_then(|x| x.as_bool()).unwrap_or(false),
        stems: v
            .get("stems")
            .and_then(|x| x.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|o| {
                        let id = o.get("id").and_then(|x| x.as_str())?.to_string();
                        let file = o.get("file").and_then(|x| x.as_str()).unwrap_or_default().to_string();
                        if id.is_empty() || file.is_empty() {
                            None
                        } else {
                            Some(Stem { id, file })
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
        stem_status: v
            .get("stem_status")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        stem_error: v
            .get("stem_error")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

/// 生成表单：界面上打的东西，跨帧留住
#[derive(Debug, Clone, PartialEq)]
pub struct Form {
    pub caption: String,
    pub lyrics: String,
    pub duration: f64,
    pub seed: i64,
    /// 先写 ABC 谱再出音乐（慢一点，但能改谱）
    pub abc: bool,
    /// 手写/粘贴的 ABC 谱：填了就是「按谱出歌」，K/M/Q 会被当成调性/拍号/BPM
    pub score: String,
    // ---- 高级参数：0 / 空 = 用官方默认，不往请求里塞 ----
    /// 每分钟拍数
    pub bpm: f64,
    /// 调性，例如 "F# minor"
    pub keyscale: String,
    /// 拍号分子，例如 "4"
    pub timesignature: String,
    /// 时长上限（秒），和 duration 取小
    pub max_duration: f64,
    /// DiT 步数
    pub steps: i64,
    /// ab3 / euler / euler50 / euler16
    pub sampler: String,
    /// 引导强度
    pub cfg_scale: f64,
    /// 相邻窗重绘幅度：12 / 16 / 32
    pub redo: i64,
    /// 边写边渲染；关掉就是整首写完再渲染
    pub streaming: bool,
    /// 同时生成几首（1–4）
    pub concurrency: i64,
}

impl Default for Form {
    fn default() -> Self {
        Self {
            caption: String::new(),
            lyrics: String::new(),
            // 3 分钟：前奏-主歌-副歌-间奏-副歌-尾奏那套结构刚装得下。
            // 短于此写出来的常常是「一段旋律反复」，到点还容易戛然而止。
            duration: 180.0,
            seed: -1,
            abc: false,
            score: String::new(),
            bpm: 0.0,
            keyscale: String::new(),
            timesignature: String::new(),
            max_duration: 0.0,
            steps: 0,
            sampler: String::new(),
            cfg_scale: 0.0,
            redo: 0,
            streaming: true,
            concurrency: 1,
        }
    }
}

impl Form {
    pub fn ready(&self) -> bool {
        !self.caption.trim().is_empty()
    }
}

/// 提交一首，返回它的 id
pub fn create(ep: &Endpoint, form: &Form) -> Result<String, String> {
    let mut body = Value::object();
    body.set("caption", Value::from(form.caption.trim()));
    body.set("lyrics", Value::from(form.lyrics.as_str()));
    body.set("duration", Value::from(form.duration));
    body.set("seed", Value::from(form.seed));
    body.set("abc", Value::from(form.abc));
    // 高级参数：只有真的填了才发，空着保持官方默认
    if form.bpm > 0.0 {
        body.set("bpm", Value::from(form.bpm));
    }
    if !form.keyscale.trim().is_empty() {
        body.set("keyscale", Value::from(form.keyscale.trim()));
    }
    if !form.timesignature.trim().is_empty() {
        body.set("timesignature", Value::from(form.timesignature.trim()));
    }
    if form.max_duration > 0.0 {
        body.set("max_duration", Value::from(form.max_duration));
    }
    if form.steps > 0 {
        body.set("steps", Value::from(form.steps));
    }
    if !form.sampler.trim().is_empty() {
        body.set("sampler", Value::from(form.sampler.trim()));
    }
    if form.cfg_scale > 0.0 {
        body.set("cfg_scale", Value::from(form.cfg_scale));
    }
    if form.redo > 0 {
        body.set("redo", Value::from(form.redo));
    }
    if !form.streaming {
        body.set("streaming", Value::from(false));
    }
    if !form.score.trim().is_empty() {
        body.set("score", Value::from(form.score.as_str()));
    }
    if form.concurrency > 1 {
        body.set("concurrency", Value::from(form.concurrency));
    }
    let resp = http::post_json(ep, "/api/music/create", &body.to_json(), Duration::from_secs(40))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Value::parse(&resp.text())
        .and_then(|v| v.get("id").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .ok_or_else(|| "提交后没拿到歌曲 id".to_string())
}

/// 封面 PNG 字节（服务端画的）
pub fn cover(ep: &Endpoint, id: &str) -> Result<Vec<u8>, String> {
    let path = format!("/api/music/cover?id={}", urlencode(id));
    let resp = http::get(ep, &path, None, Duration::from_secs(30))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    if resp.body.is_empty() {
        return Err("空封面".to_string());
    }
    Ok(resp.body)
}

/// 把已取回的音频转一份 wav/flac，返回新文件路径
pub fn export(ep: &Endpoint, id: &str, format: &str) -> Result<String, String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    body.set("format", Value::from(format));
    let resp = http::post_json(ep, "/api/music/export", &body.to_json(), Duration::from_secs(600))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Value::parse(&resp.text())
        .and_then(|v| v.get("file").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "后端没返回导出路径".to_string())
}

/// 把一首歌拆成 6 条分轨（BS-RoFormer-SW，后台跑，立刻返回；进度看 State 里那首歌的 stem_status）
pub fn separate(ep: &Endpoint, id: &str) -> Result<(), String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    let resp = http::post_json(ep, "/api/music/separate", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Ok(())
}

/// 把选中的几条分轨叠成一条混音（多选独奏时播放用），返回本地文件路径。
/// 一条分轨时后端直接返回原文件；两条以上 amix 后缓存，第二次秒回。
pub fn mix(ep: &Endpoint, id: &str, stems: &[String]) -> Result<String, String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    let arr: Vec<Value> = stems.iter().map(|s| Value::from(s.as_str())).collect();
    body.set("stems", Value::Arr(arr));
    let resp = http::post_json(ep, "/api/music/mix", &body.to_json(), Duration::from_secs(120))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Value::parse(&resp.text())
        .and_then(|v| v.get("file").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "后端没返回混音路径".to_string())
}

/// 改曲库里的显示名
pub fn rename(ep: &Endpoint, id: &str, title: &str) -> Result<(), String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    body.set("title", Value::from(title.trim()));
    let resp = http::post_json(ep, "/api/music/rename", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Ok(())
}

/// 进度：(状态, 已生成秒数, 阶段文案)
pub fn progress(ep: &Endpoint, id: &str) -> Result<(String, f64, String), String> {
    let path = format!("/api/music/progress?id={}", urlencode(id));
    let resp = http::get(ep, &path, None, Duration::from_secs(10))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    let v = Value::parse(&resp.text()).unwrap_or_else(Value::object);
    Ok((
        v.get("status").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        v.get("seconds").and_then(|x| x.as_f64()).unwrap_or(0.0),
        v.get("stage").and_then(|x| x.as_str()).unwrap_or("").to_string(),
    ))
}

/// 这首歌的 ABC 谱文本；没谱就是空串（生成时没勾「先写谱」）
pub fn score(ep: &Endpoint, id: &str) -> Result<String, String> {
    let path = format!("/api/music/score?id={}", urlencode(id));
    let resp = http::get(ep, &path, None, Duration::from_secs(20))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Ok(Value::parse(&resp.text())
        .and_then(|v| v.get("abc").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .unwrap_or_default())
}

/// 把谱另存成 .abc，返回文件路径
pub fn save_score(ep: &Endpoint, id: &str) -> Result<String, String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    let resp = http::post_json(ep, "/api/music/score/save", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Value::parse(&resp.text())
        .and_then(|v| v.get("file").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "后端没返回谱文件路径".to_string())
}

/// 把成品取回本地，返回文件路径
pub fn save(ep: &Endpoint, id: &str) -> Result<String, String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    let resp = http::post_json(ep, "/api/music/save", &body.to_json(), Duration::from_secs(240))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Value::parse(&resp.text())
        .and_then(|v| v.get("file").and_then(|x| x.as_str()).map(|s| s.to_string()))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "后端没返回音频路径".to_string())
}

/// 从本地曲库删一首
pub fn remove(ep: &Endpoint, id: &str) -> Result<(), String> {
    let mut body = Value::object();
    body.set("id", Value::from(id));
    let resp = http::post_json(ep, "/api/music/delete", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Ok(())
}

/// 起 / 停旁挂服务
pub fn service(ep: &Endpoint, start: bool) -> Result<(), String> {
    let mut body = Value::object();
    body.set("action", Value::from(if start { "start" } else { "stop" }));
    let resp = http::post_json(ep, "/api/music/service", &body.to_json(), Duration::from_secs(20))?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    Ok(())
}

/// 切到另一份量化包（q8_0 / q4_0 / f16）。后端会把服务停掉，下次启动加载新的。
pub fn set_weight(ep: &Endpoint, file: &str) -> Result<String, String> {
    let mut body = Value::object();
    body.set("file", Value::from(file));
    let resp = http::post_json(
        ep,
        "/api/music/weights/active",
        &body.to_json(),
        Duration::from_secs(30),
    )?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    let v = Value::parse(&resp.text()).unwrap_or_else(Value::object);
    let active = v
        .get("active")
        .and_then(|x| x.as_str())
        .unwrap_or(file)
        .to_string();
    Ok(format!("ACE Music 权重已切到 {active}（点「启动」后生效）"))
}

/// 删掉单份量化包（当前在用的那份后端会拒）
pub fn remove_weight_file(ep: &Endpoint, file: &str) -> Result<String, String> {
    let mut body = Value::object();
    body.set("file", Value::from(file));
    let resp = http::post_json(
        ep,
        "/api/music/weights/file",
        &body.to_json(),
        Duration::from_secs(30),
    )?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    let v = Value::parse(&resp.text()).unwrap_or_else(Value::object);
    let freed = v.get("freed").and_then(|x| x.as_f64()).unwrap_or(0.0);
    Ok(format!("已删除 {}（释放 {:.1} GB）", file, freed / 1024.0 / 1024.0 / 1024.0))
}

/// 删掉权重目录（服务在跑时后端会拒）
pub fn remove_weights(ep: &Endpoint) -> Result<String, String> {
    let resp = http::post_json(ep, "/api/music/weights/delete", "{}", TIMEOUT)?;
    if !resp.is_ok() {
        return Err(format!("HTTP {}：{}", resp.status, brief(&resp.text())));
    }
    let v = Value::parse(&resp.text()).unwrap_or_else(Value::object);
    let freed = v.get("freed").and_then(|x| x.as_f64()).unwrap_or(0.0);
    Ok(format!("已删除 ACE Music 权重（释放 {:.1} GB）", freed / 1024.0 / 1024.0 / 1024.0))
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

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
    fn clock_formats_minutes() {
        assert_eq!(clock(0.0), "0:00");
        assert_eq!(clock(65.4), "1:05");
        assert_eq!(clock(600.0), "10:00");
    }

    #[test]
    fn state_line_walks_the_states() {
        let mut s = State::default();
        assert_eq!(s.line(), "未安装官方引擎");
        s.installed = true;
        assert!(s.line().contains("权重没下载"));
        s.weights = true;
        s.job = "starting".to_string();
        assert!(s.line().contains("启动中"));
        s.job = "idle".to_string();
        s.running = true;
        s.readiness = "ready".to_string();
        assert!(s.line().starts_with("就绪"));
        assert!(s.usable());
    }

    #[test]
    fn song_meta_marks_done_and_clock() {
        let s = Song {
            id: "a".into(),
            title: "t".into(),
            status: "complete".into(),
            seconds: 95.0,
            duration: 95.0,
            file: String::new(),
            params: String::new(),
            has_score: false,
            stems: Vec::new(),
            stem_status: String::new(),
            stem_error: String::new(),
        };
        assert_eq!(s.meta(), "已完成 · 1:35");
        assert!(s.done());
        let running = Song { status: "running".into(), seconds: 3.0, ..s.clone() };        assert_eq!(running.meta(), "生成中 · 0:03");
    }
}
