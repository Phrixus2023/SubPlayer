//! 命令行转录：把「整片转出字幕」这件事从窗口里拿出来。
//!
//! 用法（其余 GUI 参数照旧）：
//!
//! ```text
//! subplayer --transcribe 片子.mkv [--lang ja] [--engine whisper]
//!           [--save-kind bilingual|source|target] [--save-fmt ass|srt|...]
//!           [--no-save] [--backend-url 127.0.0.1:8765]
//! ```
//!
//! 设计上只做三件事：拉起本机后端、提交一次 /api/local、轮询到终态。
//! 进度写 stderr（脚本里不污染管道），成功时把字幕路径打到 stdout。
//! 不加载 mpv——转录不需要画面，headless 服务器上也能跑。

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{anyhow, Result};

use crate::{backend, http, json};

#[derive(Clone, Debug)]
pub struct Transcribe {
    pub path: PathBuf,
    /// 源语言；auto = 自动检测
    pub language: String,
    /// qwen3 | whisper
    pub engine: String,
    /// bilingual | source | target
    pub save_kind: String,
    /// ass | srt | vtt | ttml | json | md
    pub save_fmt: String,
    pub auto_save: bool,
    pub backend_url: String,
}

impl Default for Transcribe {
    fn default() -> Self {
        Self {
            path: PathBuf::new(),
            language: "auto".to_string(),
            engine: "qwen3".to_string(),
            save_kind: "bilingual".to_string(),
            save_fmt: "ass".to_string(),
            auto_save: true,
            backend_url: "127.0.0.1:8765".to_string(),
        }
    }
}

/// 提交体。字段名必须和 `app/main.py` 的 `LocalReq` 一致。
pub fn body(t: &Transcribe) -> String {
    let mut b = json::Value::object();
    b.set("path", json::Value::from(t.path.to_string_lossy().into_owned()));
    b.set("language", json::Value::from(t.language.clone()));
    b.set("asr_engine", json::Value::from(t.engine.clone()));
    b.set("save_kind", json::Value::from(t.save_kind.clone()));
    b.set("save_fmt", json::Value::from(t.save_fmt.clone()));
    b.set("auto_save", json::Value::from(t.auto_save));
    b.to_json()
}

/// 参数合法性：错在本地就报，不要提交上去才 422。
pub fn validate(t: &Transcribe) -> Result<()> {
    if t.path.as_os_str().is_empty() {
        return Err(anyhow!("--transcribe 后面要跟一个媒体文件"));
    }
    if !t.path.exists() {
        return Err(anyhow!("文件不存在：{}", t.path.display()));
    }
    if !t.path.is_file() {
        return Err(anyhow!("这不是文件（CLI 只转单个文件）：{}", t.path.display()));
    }
    if !matches!(t.engine.as_str(), "qwen3" | "whisper") {
        return Err(anyhow!("--engine 只有 qwen3 / whisper（收到 {}）", t.engine));
    }
    if !matches!(t.save_kind.as_str(), "bilingual" | "source" | "target") {
        return Err(anyhow!(
            "--save-kind 只有 bilingual / source / target（收到 {}）",
            t.save_kind
        ));
    }
    if !matches!(t.save_fmt.as_str(), "ass" | "srt" | "vtt" | "ttml" | "json" | "md") {
        return Err(anyhow!(
            "--save-fmt 只有 ass / srt / vtt / ttml / json / md（收到 {}）",
            t.save_fmt
        ));
    }
    Ok(())
}

pub fn run(t: &Transcribe) -> Result<()> {
    validate(t)?;
    let mut ep = http::Endpoint::parse(&t.backend_url)
        .map_err(|e| anyhow!("后端地址不对：{e}"))?;
    // 自己拉起的后端要活到任务结束：OwnedBackend 一 drop 就会 kill 整棵树
    let _owned = backend::ensure(&mut ep).map_err(|e| anyhow!("本机后端起不来：{e}"))?;

    let resp = http::post_json(&ep, "/api/local", &body(t), Duration::from_secs(60))
        .map_err(|e| anyhow!("连不上后端：{e}"))?;
    if !resp.is_ok() {
        return Err(anyhow!(
            "后端拒绝了这个文件（HTTP {}）：{}",
            resp.status,
            resp.text().trim()
        ));
    }
    let v = json::Value::parse(&resp.text()).ok_or_else(|| anyhow!("后端返回的不是 JSON"))?;
    let job_id = v
        .get("job_id")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    if job_id.is_empty() {
        return Err(anyhow!("后端没给任务 id：{}", resp.text().trim()));
    }
    eprintln!("任务已提交：{job_id}");

    // 轮询到终态。前几秒密一点，让启动/加载模型那一步也有反馈
    let mut last = String::new();
    let mut tick = 0u64;
    loop {
        tick += 1;
        std::thread::sleep(Duration::from_millis(if tick <= 6 { 300 } else { 1000 }));
        let r = match http::get(
            &ep,
            &format!("/api/jobs/{job_id}"),
            None,
            Duration::from_secs(20),
        ) {
            Ok(r) if r.is_ok() => r,
            // 后端短暂不可用（模型重启、端口抖动）不算任务失败，继续等
            _ => continue,
        };
        let Some(v) = json::Value::parse(&r.text()) else {
            continue;
        };
        let status = v.get("status").and_then(|x| x.as_str()).unwrap_or("");
        let stage = v.get("stage").and_then(|x| x.as_str()).unwrap_or("");
        let progress = v.get("progress").and_then(|x| x.as_f64()).unwrap_or(0.0);
        let line = format!("{stage} {:.0}%", progress * 100.0);
        if line != last {
            eprint!("\r{line}        ");
            last = line;
        }
        match status {
            // transcribed：只转录不翻译时的终态（CLI 不提交翻译阶段），
            // 它已经落盘，和 done 一样算成功
            "done" | "transcribed" => {
                eprintln!();
                let saved = v
                    .get("saved_path")
                    .and_then(|x| x.as_str())
                    .unwrap_or_default()
                    .to_string();
                if saved.is_empty() {
                    eprintln!("转录完成（没写文件：--no-save 或保存失败）");
                } else {
                    // stdout 只留路径这一行，脚本可以直接接走
                    println!("{saved}");
                }
                return Ok(());
            }
            "error" => {
                eprintln!();
                let err = v.get("error").and_then(|x| x.as_str()).unwrap_or("未知错误");
                return Err(anyhow!("转录失败：{err}"));
            }
            "cancelled" => {
                eprintln!();
                return Err(anyhow!("任务被取消"));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_backend_field_names() {
        let t = Transcribe::default();
        let b = body(&t);
        for key in ["\"path\"", "\"language\"", "\"asr_engine\"", "\"save_kind\"", "\"save_fmt\"", "\"auto_save\""] {
            assert!(b.contains(key), "提交体缺字段 {key}：{b}");
        }
        assert!(b.contains("\"qwen3\""), "默认引擎应为 qwen3");
        assert!(b.contains("\"auto\""), "默认应为自动检测（不锚定语种）");
    }

    #[test]
    fn validate_rejects_bad_options_before_network() {
        let mut t = Transcribe::default();
        t.path = std::env::temp_dir(); // 目录不是文件
        assert!(validate(&t).is_err());

        let mut t = Transcribe {
            path: std::env::current_exe().unwrap(),
            ..Transcribe::default()
        };
        t.engine = "parakeet".into();
        assert!(validate(&t).is_err(), "不认识的引擎要早报");
        t.engine = "whisper".into();
        t.save_fmt = "docx".into();
        assert!(validate(&t).is_err(), "不认识的格式要早报");
        t.save_fmt = "srt".into();
        t.save_kind = "both".into();
        assert!(validate(&t).is_err(), "不认识的保存内容要早报");
        t.save_kind = "source".into();
        assert!(validate(&t).is_ok(), "合法组合应通过：{}", t.path.display());
    }
}
