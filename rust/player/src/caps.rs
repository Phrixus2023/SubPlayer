//! 能力表：这个播放器对外承诺的全部命令。
//!
//! 这一张表是**唯一事实源**：三种接入方式都从它派生——
//! - `--describe`        打印 JSON 能力清单（功能声明）
//! - `--control stdio`   NDJSON 一行一条命令（JSON 控制通道）
//! - `--mcp`             MCP 服务器（`tools/list` + `tools/call`）
//!
//! 加一个动作只改这一处，三种接入方式自动同步。
//!
//! 命令的实现全部落在 `Engine` trait 之后：界面按的键、AI 发的命令、
//! 工作台下发的跳句指令，走的是同一条路，不会各走各的。

use std::path::PathBuf;
use std::time::Duration;

use crate::engine::Engine;
use crate::json::Value;
use crate::{http, positions, subs::Subtitles, workbench};

/// 一个命令的参数
pub struct Param {
    /// 参数名
    pub name: &'static str,
    /// 类型：number / boolean / string
    pub ty: &'static str,
    /// 必填吗
    pub required: bool,
    /// 中文说明
    pub desc: &'static str,
}

/// 一个命令
pub struct Command {
    /// 命令名（同时也是 MCP 工具名）
    pub name: &'static str,
    /// 中文说明（同时也是 MCP 工具描述）
    pub summary: &'static str,
    /// 参数
    pub params: &'static [Param],
    /// 会不会改动播放状态（不改的可以随便重试）
    pub mutating: bool,
}

/// 全部命令
pub const COMMANDS: &[Command] = &[
    Command {
        name: "describe",
        summary: "本播放器的完整能力清单（功能声明）",
        params: &[],
        mutating: false,
    },
    Command {
        name: "state",
        summary: "当前播放状态快照（位置、时长、音量、字幕、工作台任务）",
        params: &[],
        mutating: false,
    },
    Command {
        name: "play",
        summary: "开始播放",
        params: &[],
        mutating: true,
    },
    Command {
        name: "pause",
        summary: "暂停",
        params: &[],
        mutating: true,
    },
    Command {
        name: "toggle",
        summary: "播放 / 暂停 切换",
        params: &[],
        mutating: true,
    },
    Command {
        name: "seek",
        summary: "跳转：给 time（绝对秒）或 relative（相对当前时间的偏移秒）",
        params: &[
            Param {
                name: "time",
                ty: "number",
                required: false,
                desc: "绝对时间（媒体时间轴，秒）",
            },
            Param {
                name: "relative",
                ty: "number",
                required: false,
                desc: "相对当前位置的偏移（秒，正数往后）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "set_volume",
        summary: "设置音量（0–130）",
        params: &[Param {
            name: "volume",
            ty: "number",
            required: true,
            desc: "音量大小（0–130）",
        }],
        mutating: true,
    },
    Command {
        name: "set_mute",
        summary: "静音开关",
        params: &[Param {
            name: "muted",
            ty: "boolean",
            required: true,
            desc: "true 静音，false 取消静音",
        }],
        mutating: true,
    },
    Command {
        name: "load_media",
        summary: "打开媒体文件（并挂上外挂字幕）",
        params: &[
            Param {
                name: "path",
                ty: "string",
                required: true,
                desc: "媒体文件路径",
            },
            Param {
                name: "sub",
                ty: "string",
                required: false,
                desc: "字幕文件路径（不给就找同目录同名的）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "load_subtitle",
        summary: "给当前媒体挂一份外挂字幕",
        params: &[Param {
            name: "path",
            ty: "string",
            required: true,
            desc: "字幕文件路径（ASS 或 SRT）",
        }],
        mutating: true,
    },
    Command {
        name: "reload_subtitle",
        summary: "热重载字幕：内容变了就地替换，不打断播放",
        params: &[Param {
            name: "path",
            ty: "string",
            required: false,
            desc: "字幕路径（不给就重载当前那份）",
        }],
        mutating: true,
    },
    Command {
        name: "list_jobs",
        summary: "列出工作台里的转录任务",
        params: &[],
        mutating: false,
    },
    Command {
        name: "set_workbench_job",
        summary: "切到另一个工作台任务（视频和字幕都跟着换）",
        params: &[Param {
            name: "job_id",
            ty: "string",
            required: true,
            desc: "任务 id",
        }],
        mutating: true,
    },
    Command {
        name: "fullscreen",
        summary: "切换全屏",
        params: &[],
        mutating: true,
    },
    Command {
        name: "quit",
        summary: "退出播放器",
        params: &[],
        mutating: true,
    },
];

/// 找命令
pub fn lookup(name: &str) -> Option<&'static Command> {
    COMMANDS.iter().find(|c| c.name == name)
}

/// 能力清单（功能声明）：一份机器可读的自述
pub fn manifest(engine: &str) -> Value {
    let mut v = Value::object();
    v.set("name", Value::from("subtrans-player"));
    v.set("version", Value::from(env!("CARGO_PKG_VERSION")));
    v.set("protocol", Value::from("subtrans-control/1"));
    v.set("engine", Value::from(engine));
    v.set(
        "commands",
        Value::Arr(COMMANDS.iter().map(command_json).collect()),
    );
    v
}

/// 单个命令的声明
fn command_json(cmd: &Command) -> Value {
    let mut c = Value::object();
    c.set("name", Value::from(cmd.name));
    c.set("summary", Value::from(cmd.summary));
    c.set("mutating", Value::from(cmd.mutating));
    c.set(
        "params",
        Value::Arr(
            cmd.params
                .iter()
                .map(|p| {
                    let mut pv = Value::object();
                    pv.set("name", Value::from(p.name));
                    pv.set("type", Value::from(p.ty));
                    pv.set("required", Value::from(p.required));
                    pv.set("desc", Value::from(p.desc));
                    pv
                })
                .collect(),
        ),
    );
    c
}

/// MCP 的工具描述（`tools/list` 用）
pub fn tool_json(cmd: &Command) -> Value {
    let mut t = Value::object();
    t.set("name", Value::from(cmd.name));
    t.set("description", Value::from(cmd.summary));
    let mut props = Value::object();
    let mut required = Vec::new();
    for p in cmd.params {
        let mut pv = Value::object();
        pv.set("type", Value::from(p.ty));
        pv.set("description", Value::from(p.desc));
        props.set(p.name, pv);
        if p.required {
            required.push(Value::from(p.name));
        }
    }
    let mut schema = Value::object();
    schema.set("type", Value::from("object"));
    schema.set("properties", props);
    schema.set("required", Value::Arr(required));
    t.set("inputSchema", schema);
    t
}

/// 执行一条命令
pub fn run(app: &mut crate::PlayerApp, name: &str, args: &Value) -> Result<Value, String> {
    // 先查表：不在表里的命令直接报错，别落到下面的分支里
    if lookup(name).is_none() {
        return Err(format!("没有这个命令：{name}"));
    }
    match name {
        "describe" => Ok(manifest(&app.engine_desc)),
        "state" => Ok(state(app)),
        "play" => {
            set_pause(app, false)?;
            Ok(ok_value())
        }
        "pause" => {
            set_pause(app, true)?;
            Ok(ok_value())
        }
        "toggle" => {
            let paused = app
                .player
                .as_ref()
                .map(|p| p.is_paused())
                .unwrap_or(true);
            set_pause(app, !paused)?;
            Ok(ok_value())
        }
        "seek" => {
            let target = match (args.get("time").and_then(|v| v.as_f64()), args.get("relative").and_then(|v| v.as_f64())) {
                (Some(t), _) => t,
                (None, Some(r)) => {
                    let now = app.player.as_ref().map(|p| p.position()).unwrap_or(0.0);
                    now + r
                }
                _ => return Err("要给 time（绝对秒）或 relative（相对秒）".to_string()),
            };
            // 媒体还没加载完：mpv 会拒绝 seek。排个队，文件一好就跳
            if !app.media_loaded {
                app.pending_seek = Some(target);
                let mut v = ok_value();
                v.set("queued", Value::from(true));
                v.set("position", Value::from(target));
                return Ok(v);
            }
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.seek(target).map_err(|e| format!("跳转失败：{e:#}"))?;
            let mut v = ok_value();
            v.set("position", Value::from(target));
            Ok(v)
        }
        "set_volume" => {
            let vol = need_num(args, "volume")?;
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.set_volume(vol.clamp(0.0, 130.0))
                .map_err(|e| format!("设音量失败：{e:#}"))?;
            Ok(ok_value())
        }
        "set_mute" => {
            let muted = args
                .get("muted")
                .and_then(|v| v.as_bool())
                .ok_or_else(|| "要给 muted（true/false）".to_string())?;
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.set_mute(muted)
                .map_err(|e| format!("静音开关失败：{e:#}"))?;
            Ok(ok_value())
        }
        "load_media" => {
            let path = need_str(args, "path")?;
            let sub = args.get("sub").and_then(|v| v.as_str()).map(PathBuf::from);
            app.open_media(PathBuf::from(path), sub);
            Ok(ok_value())
        }
        "load_subtitle" => {
            let path = need_str(args, "path")?;
            app.attach_subtitle(&PathBuf::from(path));
            Ok(ok_value())
        }
        "reload_subtitle" => {
            let path = match args.get("path").and_then(|v| v.as_str()) {
                Some(p) => PathBuf::from(p),
                None => app
                    .subtitle
                    .clone()
                    .ok_or_else(|| "当前没有字幕可重载".to_string())?,
            };
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.reload_subtitle(&path)
                .map_err(|e| format!("重载字幕失败：{e:#}"))?;
            app.subtitles = Subtitles::load(&path);
            Ok(ok_value())
        }
        "list_jobs" => {
            let ep = app
                .workbench
                .as_ref()
                .ok_or_else(|| "当前不是工作台模式，没有任务列表".to_string())?
                .endpoint()
                .clone();
            let url = format!("http://{}:{}/api/jobs", ep.host, ep.port);
            let resp = http::get(&ep, &url, None, Duration::from_secs(5))
                .map_err(|e| format!("连工作台失败：{e}"))?;
            if !resp.is_ok() {
                return Err(format!("工作台返回 HTTP {}", resp.status));
            }
            Value::parse(&resp.text()).ok_or_else(|| "工作台返回的不是 JSON".to_string())
        }
        "set_workbench_job" => {
            let job_id = need_str(args, "job_id")?;
            let ep = app
                .workbench
                .as_ref()
                .ok_or_else(|| "当前不是工作台模式".to_string())?
                .endpoint()
                .clone();
            let wb = workbench::Workbench::new(ep, &job_id);
            let url = wb.media_url();
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.open_url(&url)
                .map_err(|e| format!("切换任务失败：{e:#}"))?;
            app.workbench = Some(wb);
            app.media = PathBuf::from(url);
            app.position_key = positions::job_key(&job_id);
            app.title = format!("subtrans 播放器 — 工作台 {job_id}");
            if let Some(w) = app.window.as_ref() {
                let _ = w.set_title(&app.title);
            }
            Ok(ok_value())
        }
        "fullscreen" => {
            app.toggle_fullscreen();
            Ok(ok_value())
        }
        "quit" => {
            app.exit_requested = true;
            Ok(ok_value())
        }
        other => Err(format!("没有这个命令：{other}")),
    }
}

/// 当前状态快照
fn state(app: &crate::PlayerApp) -> Value {
    let mut v = Value::object();
    if let Some(p) = app.player.as_ref() {
        v.set("position", Value::from(p.position()));
        v.set("duration", Value::from(p.duration()));
        v.set("paused", Value::from(p.is_paused()));
        v.set("volume", Value::from(p.volume()));
        v.set("muted", Value::from(p.is_muted()));
    } else {
        v.set("position", Value::from(0.0));
        v.set("duration", Value::from(0.0));
        v.set("paused", Value::from(true));
    }
    v.set(
        "media",
        Value::from(app.media.display().to_string()),
    );
    v.set(
        "subtitle",
        match &app.subtitle {
            Some(p) => Value::from(p.display().to_string()),
            None => Value::Null,
        },
    );
    v.set("loaded", Value::from(app.media_loaded));
    // 排队中的跳转（媒体还没加载好时）
    v.set(
        "pending_seek",
        match app.pending_seek {
            Some(t) => Value::from(t),
            None => Value::Null,
        },
    );
    v.set("engine", Value::from(app.engine_desc.clone()));
    v.set("title", Value::from(app.title.clone()));

    // 当前正在显示的字幕句
    let pos = app.player.as_ref().map(|p| p.position()).unwrap_or(0.0);
    let mut cue = Value::object();
    match app.subtitles.cue_index_at(pos) {
        Some(i) => {
            let c = &app.subtitles.cues[i];
            cue.set("index", Value::from(i as i64));
            cue.set("text", Value::from(c.text.clone()));
            cue.set("start", Value::from(c.start));
            cue.set("end", Value::from(c.end));
        }
        None => {
            cue.set("index", Value::Null);
        }
    }
    v.set("cue", cue);

    // 工作台
    if let Some(wb) = app.workbench.as_ref() {
        let mut w = Value::object();
        w.set("job_id", Value::from(wb.job_id()));
        if let Some(st) = wb.state() {
            w.set("status", Value::from(st.status.clone()));
            w.set("segments", Value::from(st.segments as i64));
            w.set("has_translation", Value::from(st.has_translation));
            w.set("source_name", Value::from(st.source_name.clone()));
        }
        v.set("workbench", w);
    } else {
        v.set("workbench", Value::Null);
    }
    v
}

/// 播放 / 暂停
fn set_pause(app: &mut crate::PlayerApp, paused: bool) -> Result<(), String> {
    let p = app
        .player
        .as_mut()
        .ok_or_else(|| "播放器还没准备好".to_string())?;
    p.set_pause(paused)
        .map_err(|e| format!("切换播放状态失败：{e:#}"))
}

/// 必填的数字参数
fn need_num(args: &Value, key: &str) -> Result<f64, String> {
    args.get(key)
        .and_then(|v| v.as_f64())
        .ok_or_else(|| format!("要给 {key}（数字）"))
}

/// 必填的字符串参数
fn need_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("要给 {key}（字符串）"))
}

/// 成功时的返回值
fn ok_value() -> Value {
    let mut v = Value::object();
    v.set("ok", Value::from(true));
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_are_unique() {
        for (i, a) in COMMANDS.iter().enumerate() {
            for b in COMMANDS.iter().skip(i + 1) {
                assert_ne!(a.name, b.name, "命令名重复：{}", a.name);
            }
        }
    }

    #[test]
    fn every_command_is_findable() {
        for c in COMMANDS {
            assert!(lookup(c.name).is_some(), "查不到命令 {}", c.name);
        }
        assert!(lookup("nope").is_none());
    }

    #[test]
    fn manifest_lists_all_commands() {
        let m = manifest("libmpv 0.40");
        let cmds = m.get("commands").unwrap().as_array().unwrap();
        assert_eq!(cmds.len(), COMMANDS.len());
        assert_eq!(m.get("engine").unwrap().as_str(), Some("libmpv 0.40"));
        // 第一个命令的参数要带上类型和说明
        let seek = cmds.iter().find(|c| c.get("name").unwrap().as_str() == Some("seek")).unwrap();
        let params = seek.get("params").unwrap().as_array().unwrap();
        assert_eq!(params.len(), 2);
        assert_eq!(params[0].get("type").unwrap().as_str(), Some("number"));
        assert_eq!(params[0].get("required").unwrap().as_bool(), Some(false));
    }

    #[test]
    fn tool_schema_marks_required_params() {
        let t = tool_json(lookup("seek").unwrap());
        let schema = t.get("inputSchema").unwrap();
        assert_eq!(schema.get("type").unwrap().as_str(), Some("object"));
        let props = schema.get("properties").unwrap();
        assert!(props.get("time").is_some());
        assert!(props.get("relative").is_some());
        // seek 两个参数都不是必填
        assert_eq!(schema.get("required").unwrap().as_array().unwrap().len(), 0);

        let t = tool_json(lookup("set_volume").unwrap());
        let req = t.get("inputSchema").unwrap().get("required").unwrap();
        assert_eq!(req.as_array().unwrap()[0].as_str(), Some("volume"));
    }
}
