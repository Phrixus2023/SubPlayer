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

use std::path::{Path, PathBuf};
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
        summary: "当前播放状态快照（位置、时长、音量、速度、字幕、工作台任务）",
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
        name: "set_speed",
        summary: "设置播放速度（0.5–2.0 倍，1.0 为原速；超出范围自动钳到边界）",
        params: &[Param {
            name: "speed",
            ty: "number",
            required: true,
            desc: "播放速度，0.5–2.0；会记住作为下次启动默认值",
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
        name: "playlist",
        summary: "查询播放队列：顺序、当前项、媒体与字幕路径",
        params: &[],
        mutating: false,
    },
    Command {
        name: "playlist_add",
        summary: "把一个或多个音视频加入播放队列（自动忽略重复路径）",
        params: &[
            Param {
                name: "paths",
                ty: "array",
                required: true,
                desc: "媒体文件路径数组；也接受单个 path 字符串",
            },
            Param {
                name: "play_now",
                ty: "boolean",
                required: false,
                desc: "是否立即播放第一个新加入的文件，默认 false",
            },
        ],
        mutating: true,
    },
    Command {
        name: "playlist_remove",
        summary: "从队列移除一项；只删列表记录，不删除磁盘文件、不停止当前播放",
        params: &[Param {
            name: "index",
            ty: "number",
            required: true,
            desc: "要移除的下标（从 0 开始）",
        }],
        mutating: true,
    },
    Command {
        name: "playlist_move",
        summary: "调整队列顺序；当前播放项会跟随移动",
        params: &[
            Param {
                name: "index",
                ty: "number",
                required: true,
                desc: "要移动的下标（从 0 开始）",
            },
            Param {
                name: "direction",
                ty: "number",
                required: false,
                desc: "-1 上移、+1 下移；与 to 二选一",
            },
            Param {
                name: "to",
                ty: "number",
                required: false,
                desc: "移动到的绝对下标（从 0 开始，超出自动钳到末尾）",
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
        summary: "列出工作台里的转录任务（精简摘要）",
        params: &[],
        mutating: false,
    },
    Command {
        name: "job_info",
        summary: "某个任务的转录/翻译状态",
        params: &[Param {
            name: "job_id",
            ty: "string",
            required: true,
            desc: "任务 id",
        }],
        mutating: false,
    },
    Command {
        name: "job_segments",
        summary: "某个任务的字幕段（原文 + 译文），按序号分段取",
        params: &[
            Param {
                name: "job_id",
                ty: "string",
                required: true,
                desc: "任务 id",
            },
            Param {
                name: "from",
                ty: "number",
                required: false,
                desc: "起始序号（从 0 起）",
            },
            Param {
                name: "count",
                ty: "number",
                required: false,
                desc: "取多少句（默认 20，最多 200）",
            },
        ],
        mutating: false,
    },
    Command {
        name: "job_translate",
        summary: "提交翻译（异步；用 job_info 轮询进度）",
        params: &[
            Param {
                name: "job_id",
                ty: "string",
                required: true,
                desc: "任务 id",
            },
            Param {
                name: "target_lang",
                ty: "string",
                required: false,
                desc: "目标语言（默认 zh）",
            },
            Param {
                name: "auto_save",
                ty: "boolean",
                required: false,
                desc: "翻译完成后自动保存到媒体同目录（默认 true）",
            },
            Param {
                name: "save_kind",
                ty: "string",
                required: false,
                desc: "保存内容：bilingual / target / source（默认 bilingual；也接受 kind）",
            },
            Param {
                name: "save_fmt",
                ty: "string",
                required: false,
                desc: "保存格式：ass / srt / vtt / ttml / json / md（默认 ass；也接受 fmt）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "job_export",
        summary: "导出字幕内容（ass/srt/vtt/ttml/json/md，双语/原文/译文）",
        params: &[
            Param {
                name: "job_id",
                ty: "string",
                required: true,
                desc: "任务 id",
            },
            Param {
                name: "kind",
                ty: "string",
                required: false,
                desc: "source / target / bilingual（默认 bilingual）",
            },
            Param {
                name: "fmt",
                ty: "string",
                required: false,
                desc: "ass / srt / vtt / ttml / json / md（默认 ass）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "job_save",
        summary: "把字幕存到源文件同目录（同名，带 .bak 备份）",
        params: &[
            Param {
                name: "job_id",
                ty: "string",
                required: true,
                desc: "任务 id",
            },
            Param {
                name: "kind",
                ty: "string",
                required: false,
                desc: "bilingual / target / source（默认 bilingual）",
            },
            Param {
                name: "fmt",
                ty: "string",
                required: false,
                desc: "ass / srt / vtt / ttml / json / md（默认 ass）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "job_offset",
        summary: "调整字幕整体偏移（秒，正数往后）",
        params: &[
            Param {
                name: "job_id",
                ty: "string",
                required: true,
                desc: "任务 id",
            },
            Param {
                name: "offset",
                ty: "number",
                required: true,
                desc: "偏移秒数（-10 ~ 10）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "job_cancel",
        summary: "取消正在执行的转录/翻译",
        params: &[Param {
            name: "job_id",
            ty: "string",
            required: true,
            desc: "任务 id",
        }],
        mutating: true,
    },
    Command {
        name: "job_resume",
        summary: "从断点继续转录",
        params: &[Param {
            name: "job_id",
            ty: "string",
            required: true,
            desc: "任务 id",
        }],
        mutating: true,
    },
    Command {
        name: "job_start",
        summary: "从本机文件新建转录任务（直接读原路径，不复制文件）",
        params: &[
            Param {
                name: "path",
                ty: "string",
                required: true,
                desc: "媒体文件的绝对路径",
            },
            Param {
                name: "language",
                ty: "string",
                required: false,
                desc: "源语言；auto 为自动识别",
            },
            Param {
                name: "asr_engine",
                ty: "string",
                required: false,
                desc: "识别引擎，默认 qwen3",
            },
            Param {
                name: "auto_save",
                ty: "boolean",
                required: false,
                desc: "完成后自动保存（默认 true）",
            },
            Param {
                name: "save_kind",
                ty: "string",
                required: false,
                desc: "保存内容：bilingual / target / source（默认 bilingual）",
            },
            Param {
                name: "save_fmt",
                ty: "string",
                required: false,
                desc: "保存格式：ass / srt / vtt / ttml / json / md（默认 ass）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "subtitle_style",
        summary: "字幕样式：不带参数读当前值；带参数则修改并落盘（网页、播放器、导出共用一份）",
        params: &[
            Param {
                name: "fs_main",
                ty: "number",
                required: false,
                desc: "主行（译文）字号，1080p 基准，20~72",
            },
            Param {
                name: "fs_sub",
                ty: "number",
                required: false,
                desc: "副行（原文）字号，16~72",
            },
            Param {
                name: "outline_main",
                ty: "number",
                required: false,
                desc: "主行描边粗细，0~8",
            },
            Param {
                name: "margin_v",
                ty: "number",
                required: false,
                desc: "距画面底边像素，0~200",
            },
            Param {
                name: "reset",
                ty: "boolean",
                required: false,
                desc: "恢复默认（36/30/1.8/30）",
            },
        ],
        mutating: true,
    },
    Command {
        name: "seek_to_cue",
        summary: "跳到某个任务的第 N 句字幕（按序号，不是时间）",
        params: &[
            Param {
                name: "index",
                ty: "number",
                required: true,
                desc: "句子序号（从 0 起）",
            },
            Param {
                name: "job_id",
                ty: "string",
                required: false,
                desc: "任务 id（不给就用当前绑定的任务）",
            },
        ],
        mutating: true,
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
            seek_to(app, target)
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
        "set_speed" => {
            let speed = need_num(args, "speed")?;
            if !speed.is_finite() {
                return Err("speed 必须是有限数字".to_string());
            }
            let speed = app.set_speed(speed, true)?;
            let mut v = ok_value();
            v.set("speed", Value::from(speed));
            Ok(v)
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
            app.open_media(PathBuf::from(path), sub)?;
            Ok(ok_value())
        }
        "playlist" => Ok(playlist_json(app)),
        "playlist_add" => {
            let paths = match args.get("paths") {
                Some(Value::Arr(items)) => items
                    .iter()
                    .map(|v| {
                        v.as_str()
                            .map(PathBuf::from)
                            .ok_or_else(|| "paths 里的每一项都必须是字符串".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?,
                Some(Value::Str(path)) => vec![PathBuf::from(path)],
                _ => {
                    // 文档主参数是 paths；兼容 AI 直接给 path。
                    vec![PathBuf::from(need_str(args, "path")?)]
                }
            };
            if paths.is_empty() {
                return Err("paths 不能为空".to_string());
            }
            for path in &paths {
                match crate::classify_media(path) {
                    crate::MediaKind::Video | crate::MediaKind::Audio => {}
                    _ => return Err(format!("不是受支持的音视频文件：{}", path.display())),
                }
            }
            let first_new = app.playlist.len();
            let added = app.enqueue_media(paths);
            let play_now = args
                .get("play_now")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut played = false;
            if play_now && added > 0 {
                played = app.play_index(first_new);
            }
            let mut v = playlist_json(app);
            v.set("added", Value::from(added as i64));
            v.set("played", Value::from(played));
            Ok(v)
        }
        "playlist_remove" => {
            let index = need_index(args, "index")?;
            if !app.remove_playlist_item(index) {
                return Err(format!("播放列表下标越界：{index}"));
            }
            let mut v = playlist_json(app);
            v.set("removed", Value::from(index as i64));
            Ok(v)
        }
        "playlist_move" => {
            let index = need_index(args, "index")?;
            let new_index = if let Some(to) = args.get("to") {
                let to = value_index(to, "to")?;
                app.playlist.move_to(index, to)
            } else {
                let direction = args
                    .get("direction")
                    .and_then(Value::as_f64)
                    .ok_or_else(|| "要给 direction（-1/+1）或 to（目标下标）".to_string())?;
                if !direction.is_finite() || direction.fract() != 0.0 {
                    return Err("direction 必须是整数 -1 或 +1".to_string());
                }
                let direction = direction as i32;
                if !matches!(direction, -1 | 1) {
                    return Err("direction 只能是 -1 或 +1".to_string());
                }
                app.playlist.move_by(index, direction)
            };
            let Some(new_index) = new_index else {
                return Err(format!("播放列表下标越界：{index}"));
            };
            let mut v = playlist_json(app);
            v.set("moved", Value::from(new_index as i64));
            Ok(v)
        }
        "load_subtitle" => {
            let path = need_str(args, "path")?;
            let count = app.load_external_subtitle(Path::new(&path))?;
            let mut v = ok_value();
            v.set("cues", Value::from(count as i64));
            Ok(v)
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
            let v = wb_get(app, "/api/jobs")?;
            let items = v.as_array().ok_or_else(|| "任务列表格式不对".to_string())?;
            // 精简：原始对象字段太多，对 AI 没用
            let mut out = Vec::new();
            for j in items {
                let mut o = Value::object();
                for key in [
                    "id",
                    "source_name",
                    "status",
                    "stage",
                    "phase",
                    "duration",
                    "target_lang",
                    "language",
                    "saved_path",
                ] {
                    o.set(key, j.get(key).cloned().unwrap_or(Value::Null));
                }
                out.push(o);
            }
            Ok(Value::Arr(out))
        }
        "job_info" => {
            let job_id = need_str(args, "job_id")?;
            let j = wb_get(app, &format!("/api/jobs/{job_id}"))?;
            let mut o = Value::object();
            for key in [
                "id",
                "source_name",
                "source_path",
                "status",
                "stage",
                "phase",
                "progress",
                "duration",
                "target_lang",
                "language",
                "sub_offset",
                "saved_path",
                "error",
                "elapsed",
            ] {
                o.set(key, j.get(key).cloned().unwrap_or(Value::Null));
            }
            let n = j
                .get("segments")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            o.set("segments_count", Value::from(n as i64));
            Ok(o)
        }
        "job_segments" => {
            let job_id = need_str(args, "job_id")?;
            let from = args
                .get("from")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                .max(0.0) as usize;
            let count = args
                .get("count")
                .and_then(|v| v.as_f64())
                .unwrap_or(20.0)
                .clamp(1.0, 200.0) as usize;
            let j = wb_get(app, &format!("/api/jobs/{job_id}"))?;
            let segs = j
                .get("segments")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "这个任务还没有字幕".to_string())?;
            let mut out = Vec::new();
            for (i, s) in segs.iter().enumerate().skip(from).take(count) {
                let mut o = Value::object();
                o.set("index", Value::from(i as i64));
                for key in ["start", "end"] {
                    o.set(key, Value::from(s.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0)));
                }
                o.set("text", s.get("text").cloned().unwrap_or(Value::Null));
                o.set(
                    "translation",
                    s.get("translation").cloned().unwrap_or(Value::Null),
                );
                out.push(o);
            }
            let mut v = Value::object();
            v.set("job_id", Value::from(job_id));
            v.set("total", Value::from(segs.len() as i64));
            v.set(
                "offset",
                Value::from(j.get("sub_offset").and_then(|v| v.as_f64()).unwrap_or(0.0)),
            );
            v.set("from", Value::from(from as i64));
            v.set("segments", Value::Arr(out));
            Ok(v)
        }
        "job_translate" => {
            let job_id = need_str(args, "job_id")?;
            let mut body = Value::object();
            body.set(
                "target_lang",
                Value::from(
                    args.get("target_lang")
                        .and_then(|v| v.as_str())
                        .unwrap_or("zh"),
                ),
            );
            body.set(
                "auto_save",
                Value::Bool(args.get("auto_save").and_then(Value::as_bool).unwrap_or(true)),
            );
            body.set("save_kind", Value::from(save_kind_arg_as(args, "save_kind")?));
            body.set("save_fmt", Value::from(save_fmt_arg_as(args, "save_fmt")?));
            wb_post(app, &format!("/api/jobs/{job_id}/translate"), &body)
        }
        "job_export" => {
            let job_id = need_str(args, "job_id")?;
            let mut body = Value::object();
            body.set("kind", Value::from(save_kind_arg(args)?));
            body.set("fmt", Value::from(save_fmt_arg(args)?));
            let r = wb_post(app, &format!("/api/jobs/{job_id}/export"), &body)?;
            // 导出返回的是字幕文件本身，不是 JSON
            let content = r
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let chars = content.chars().count();
            let mut v = Value::object();
            v.set("job_id", Value::from(job_id));
            v.set("chars", Value::from(chars as i64));
            v.set("content", Value::from(truncate(&content, 4000)));
            v.set("truncated", Value::from(chars > 4000));
            Ok(v)
        }
        "job_save" => {
            let job_id = need_str(args, "job_id")?;
            let mut body = Value::object();
            body.set("kind", Value::from(save_kind_arg(args)?));
            body.set("fmt", Value::from(save_fmt_arg(args)?));
            wb_post(app, &format!("/api/jobs/{job_id}/save"), &body)
        }
        "job_offset" => {
            let job_id = need_str(args, "job_id")?;
            let offset = need_num(args, "offset")?;
            let mut body = Value::object();
            body.set("offset", Value::from(offset));
            wb_post(app, &format!("/api/jobs/{job_id}/offset"), &body)
        }
        "job_cancel" => {
            let job_id = need_str(args, "job_id")?;
            let body = Value::object();
            wb_post(app, &format!("/api/jobs/{job_id}/cancel"), &body)
        }
        "job_resume" => {
            let job_id = need_str(args, "job_id")?;
            let body = Value::object();
            wb_post(app, &format!("/api/jobs/{job_id}/resume"), &body)
        }
        "job_start" => {
            let path = need_str(args, "path")?;
            let mut body = Value::object();
            body.set("path", Value::from(path));
            body.set(
                "language",
                Value::from(
                    args.get("language")
                        .and_then(|v| v.as_str())
                        .unwrap_or("auto"),
                ),
            );
            body.set(
                "asr_engine",
                Value::from(
                    args.get("asr_engine")
                        .and_then(|v| v.as_str())
                        .unwrap_or("qwen3"),
                ),
            );
            // 兼容旧调用：未提供时仍自动保存 ASS；原生新建表单可显式覆盖。
            body.set(
                "auto_save",
                Value::Bool(args.get("auto_save").and_then(Value::as_bool).unwrap_or(true)),
            );
            body.set("save_kind", Value::from(save_kind_arg_as(args, "save_kind")?));
            body.set("save_fmt", Value::from(save_fmt_arg_as(args, "save_fmt")?));
            wb_post(app, "/api/local", &body)
        }
        "subtitle_style" => {
            // 不带参数 = 读；带参数 = 改。改完把后端生效的那份同步到本地缓存，
            // 顶栏面板下次画就是新值（数值可能被后端钳过）。
            let mut body = Value::object();
            let mut any = false;
            for key in ["fs_main", "fs_sub", "outline_main", "margin_v"] {
                if let Some(v) = args.get(key).and_then(|x| x.as_f64()) {
                    body.set(key, Value::from(v));
                    any = true;
                }
            }
            if args
                .get("reset")
                .and_then(|v| v.as_bool())
                .unwrap_or(false)
            {
                body.set("reset", Value::from(true));
                any = true;
            }
            if !any {
                return wb_get(app, "/api/subtitle-style");
            }
            let ep = app.backend.clone();
            let resp = http::put_json(
                &ep,
                "/api/subtitle-style",
                &body.to_json(),
                Duration::from_secs(10),
            )
            .map_err(|e| format!("连工作台失败：{e}"))?;
            if !resp.is_ok() {
                return Err(format!(
                    "工作台返回 HTTP {}：{}",
                    resp.status,
                    detail_of(&resp.text())
                ));
            }
            let text = resp.text();
            let v = Value::parse(&text).ok_or_else(|| "样式接口返回的不是合法 JSON".to_string())?;
            if let Some(s) = crate::style::SubStyle::from_json(&text) {
                app.sub_style = s;
                app.style_loaded = true;
            }
            Ok(v)
        }
        "seek_to_cue" => {
            let index = need_num(args, "index")?.round().max(0.0) as usize;
            let job_id = match args.get("job_id").and_then(|v| v.as_str()) {
                Some(s) => s.to_string(),
                None => app
                    .workbench
                    .as_ref()
                    .map(|w| w.job_id().to_string())
                    .ok_or_else(|| "要指定 job_id（当前也没绑定任务）".to_string())?,
            };
            let j = wb_get(app, &format!("/api/jobs/{job_id}"))?;
            let segs = j
                .get("segments")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "这个任务还没有字幕".to_string())?;
            let s = segs.get(index).ok_or_else(|| {
                format!("没有第 {index} 句（这个任务共 {} 句）", segs.len())
            })?;
            // 字幕整体平移之后才落在媒体时间轴上
            let offset = j.get("sub_offset").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let start = s.get("start").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let target = start + offset;
            let mut v = seek_to(app, target)?;
            v.set("job_id", Value::from(job_id));
            v.set("index", Value::from(index as i64));
            v.set(
                "text",
                s.get("text").cloned().unwrap_or(Value::Null),
            );
            v.set(
                "translation",
                s.get("translation").cloned().unwrap_or(Value::Null),
            );
            Ok(v)
        }
        "set_workbench_job" => {
            let job_id = need_str(args, "job_id")?;
            // 同一个任务重复挂载应当是幂等的：重新 open_url + load_table
            // 会打断播放，并可能用服务端旧内容覆盖还没落盘的编辑。
            if app
                .workbench
                .as_ref()
                .map(|w| w.job_id() == job_id)
                .unwrap_or(false)
            {
                // 表格可能因启动时后端还没起来而缺失；这种情况允许重试，
                // 已有表格则绝不重拉，避免冲掉未落盘编辑。
                if app.table.is_none() && app.table_load_in_flight.is_none() {
                    app.load_table(&job_id);
                }
                return Ok(ok_value());
            }
            // 切到另一个任务前必须先保住当前表里未落盘的修改。
            app.save_pending_table()
                .map_err(|e| format!("当前任务字幕还没保存，已取消切换：{e}"))?;
            let ep = app.backend.clone();
            let wb = workbench::Workbench::new(ep, &job_id);
            let url = wb.media_url();
            let p = app
                .player
                .as_mut()
                .ok_or_else(|| "播放器还没准备好".to_string())?;
            p.open_url(&url)
                .map_err(|e| format!("切换任务失败：{e:#}"))?;
            app.workbench = Some(wb);
            // 双击启动时要回到「最后看的那个任务」，这里也记一笔
            crate::save_last_job(
                &job_id,
                &format!("{}:{}", app.backend.host, app.backend.port),
            );
            app.media = PathBuf::from(url);
            app.position_key = positions::job_key(&job_id);
            app.playlist.clear_current();
            // 新媒体还没加载完：作废旧任务的待挂载字幕、刻度和轨道状态，
            // 等新任务轮询到 SubtitleAdded / FileLoaded 后再挂新字幕。
            app.media_loaded = false;
            app.pending_subtitle = None;
            app.subtitle = None;
            app.subtitles = Subtitles::default();
            app.has_video = true;
            app.audio_misses = 0;
            app.title = format!("subtrans 播放器 — 工作台 {job_id}");
            if let Some(w) = app.window.as_ref() {
                let _ = w.set_title(&app.title);
            }
            // 字幕表跟着任务走：没有表的话原生界面就只能看不能改
            app.load_table(&job_id);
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
    // 即使引擎还没初始化，也报告已设定的目标速度，AI 能确认命令已被接受。
    v.set("speed", Value::from(app.speed));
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
    v.set(
        "playlist_index",
        app.playlist
            .current()
            .map(|i| Value::from(i as i64))
            .unwrap_or(Value::Null),
    );
    v.set("playlist_count", Value::from(app.playlist.len() as i64));
    // 后端地址（AI 接入时用它操作任务）
    v.set(
        "backend",
        Value::from(format!("{}:{}", app.backend.host, app.backend.port)),
    );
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

/// 跳到某个时间（媒体时间轴的秒数）
///
/// 媒体还没加载完时 mpv 会拒绝 seek：那就排个队，文件一好就跳。
fn seek_to(app: &mut crate::PlayerApp, target: f64) -> Result<Value, String> {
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

/// GET 一个后端接口，返回解析后的 JSON
///
/// 路径只给路径部分（`/api/jobs/x`）：请求行用标准的 origin-form，
/// Host 头由 http 模块补上。
fn wb_get(app: &crate::PlayerApp, path: &str) -> Result<Value, String> {
    let ep = &app.backend;
    let resp = http::get(ep, path, None, Duration::from_secs(10))
        .map_err(|e| format!("连工作台失败：{e}"))?;
    if !resp.is_ok() {
        return Err(format!(
            "工作台返回 HTTP {}：{}",
            resp.status,
            detail_of(&resp.text())
        ));
    }
    Value::parse(&resp.text()).ok_or_else(|| "工作台返回的不是 JSON".to_string())
}

/// POST 一个后端接口
///
/// 有些接口返回的是文件内容（导出字幕），不是 JSON——那种就包成 {"content": "..."}
fn wb_post(app: &crate::PlayerApp, path: &str, body: &Value) -> Result<Value, String> {
    let ep = &app.backend;
    let text = body.to_json();
    let resp = http::post_json(ep, path, &text, Duration::from_secs(20))
        .map_err(|e| format!("连工作台失败：{e}"))?;
    if !resp.is_ok() {
        return Err(format!(
            "工作台返回 HTTP {}：{}",
            resp.status,
            detail_of(&resp.text())
        ));
    }
    let t = resp.text();
    match Value::parse(&t) {
        Some(v) => Ok(v),
        None => {
            let mut v = Value::object();
            v.set("content", Value::from(t));
            Ok(v)
        }
    }
}

/// 从错误响应里挖出后端给的说明（FastAPI 的 {"detail": "..."}）
fn detail_of(text: &str) -> String {
    let parsed = Value::parse(text)
        .and_then(|v| {
            v.get("detail")
                .and_then(|d| d.as_str())
                .map(|s| s.to_string())
        });
    match parsed {
        Some(d) => d,
        None => text.chars().take(120).collect(),
    }
}

/// 截断长文本（AI 的上下文有限：字幕文件可能有几百句）
fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str("\n…（已截断）");
    out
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

/// 队列快照。路径原样返回，便于 AI 再用这些路径执行 load_media 等命令。
fn playlist_json(app: &crate::PlayerApp) -> Value {
    let mut items = Vec::new();
    for (i, item) in app.playlist.items().iter().enumerate() {
        let mut o = Value::object();
        o.set("index", Value::from(i as i64));
        o.set("current", Value::from(app.playlist.current() == Some(i)));
        o.set("path", Value::from(item.media.display().to_string()));
        o.set(
            "name",
            Value::from(
                item.media
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_string(),
            ),
        );
        if let Some(sub) = &item.subtitle {
            o.set("subtitle", Value::from(sub.display().to_string()));
        } else {
            o.set("subtitle", Value::Null);
        }
        items.push(o);
    }
    let mut v = ok_value();
    v.set("playlist", Value::Arr(items));
    v.set("count", Value::from(app.playlist.len() as i64));
    v.set(
        "current",
        app.playlist
            .current()
            .map(|i| Value::from(i as i64))
            .unwrap_or(Value::Null),
    );
    v
}

/// 非负整数下标参数（从 0 起）。
fn need_index(args: &Value, key: &str) -> Result<usize, String> {
    value_index(
        args.get(key)
            .ok_or_else(|| format!("要给 {key}（从 0 开始的下标）"))?,
        key,
    )
}

fn value_index(value: &Value, key: &str) -> Result<usize, String> {
    let n = value
        .as_f64()
        .ok_or_else(|| format!("{key} 必须是从 0 开始的整数下标"))?;
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > usize::MAX as f64 {
        return Err(format!("{key} 必须是从 0 开始的整数下标"));
    }
    Ok(n as usize)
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

/// 导出/存盘的内容类型：不给就是双语，给了认不出的值就报错。
///
/// 这里**不复用 table::norm_kind 的回落**：回落只适合读偏好文件（那是用户手改的），
/// 命令参数给错就得说清楚——否则 AI 要 VTT 却拿到 ASS，还看不出哪儿错了。
fn save_kind_arg(args: &Value) -> Result<String, String> {
    save_kind_arg_as(args, "kind")
}

fn save_kind_arg_as(args: &Value, name: &str) -> Result<String, String> {
    let value = args.get(name).or_else(|| {
        if name == "save_kind" {
            args.get("kind")
        } else {
            None
        }
    });
    match value.and_then(|v| v.as_str()) {
        None => Ok(crate::table::SAVE_KIND_DEFAULT.to_string()),
        Some(k) if crate::table::valid_kind(k) => Ok(k.to_string()),
        Some(k) => Err(format!("{name} 只能是 bilingual / target / source，收到 {k}")),
    }
}

/// 导出/存盘的格式：不给就是 ASS，认不出的值报错
fn save_fmt_arg(args: &Value) -> Result<String, String> {
    save_fmt_arg_as(args, "fmt")
}

fn save_fmt_arg_as(args: &Value, name: &str) -> Result<String, String> {
    let value = args.get(name).or_else(|| {
        if name == "save_fmt" {
            args.get("fmt")
        } else {
            None
        }
    });
    match value.and_then(|v| v.as_str()) {
        None => Ok(crate::table::SAVE_FMT_DEFAULT.to_string()),
        Some(f) if crate::table::valid_fmt(f) => Ok(f.to_string()),
        Some(f) => Err(format!(
            "{name} 只能是 ass / srt / vtt / ttml / json / md，收到 {f}"
        )),
    }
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
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// 起一个只会回固定内容的小服务
    fn fake_backend(body: &str) -> (u16, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = body.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = String::new();
            let mut buf = [0u8; 1024];
            // 先读头，再按 Content-Length 把请求体读完
            // （body 没读完就关连接的话，客户端那边会收到 RST）
            let mut want: Option<usize> = None;
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.push_str(&String::from_utf8_lossy(&buf[..n]));
                if want.is_none() {
                    if let Some(pos) = req.find("\r\n\r\n") {
                        let head = &req[..pos];
                        let len = head
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        // 期望收满的字节数：头 + 体
                        want = Some(pos + 4 + len);
                    }
                }
                if let Some(w) = want {
                    if req.len() >= w {
                        break;
                    }
                }
            }
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
            req
        });
        (port, handle)
    }

    fn app_for(port: u16) -> crate::PlayerApp {
        let mut app = crate::PlayerApp::test_app();
        app.backend = http::Endpoint {
            host: "127.0.0.1".to_string(),
            port,
        };
        app
    }

    fn speed_args(value: f64) -> Value {
        let mut args = Value::object();
        args.set("speed", Value::from(value));
        args
    }

    #[test]
    fn speed_command_updates_target_without_engine() {
        let mut app = crate::PlayerApp::test_app();
        // 测试用的 Prefs 指向临时文件，不能把测试速度写进真实用户偏好。
        let pref_path = std::env::temp_dir().join(format!(
            "subtrans_speed_caps_{}.txt",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&pref_path);
        app.prefs = crate::prefs::Prefs::open(pref_path.clone());
        let out = run(&mut app, "set_speed", &speed_args(1.35)).expect("无引擎也应能预设速度");
        assert_eq!(out.get("speed").and_then(Value::as_f64), Some(1.35));
        assert_eq!(app.speed, 1.35);
        assert_eq!(app.prefs.get("speed"), Some("1.35"));
        let reopened = crate::prefs::Prefs::open(pref_path.clone());
        assert_eq!(reopened.get("speed"), Some("1.35"), "选择要落盘");

        let out = run(&mut app, "set_speed", &speed_args(99.0)).unwrap();
        assert_eq!(out.get("speed").and_then(Value::as_f64), Some(2.0));
        assert!(run(&mut app, "set_speed", &speed_args(f64::NAN)).is_err());
        assert!(run(&mut app, "set_speed", &Value::object()).is_err());

        let st = state(&app);
        assert_eq!(st.get("speed").and_then(Value::as_f64), Some(2.0));
        let _ = std::fs::remove_file(&pref_path);
        let _ = std::fs::remove_file(pref_path.with_extension("tmp"));
    }

    fn playlist_add_args(paths: &[&str]) -> Value {
        let mut args = Value::object();
        args.set(
            "paths",
            Value::Arr(paths.iter().map(|p| Value::from(*p)).collect()),
        );
        args
    }

    fn index_args(index: usize) -> Value {
        let mut args = Value::object();
        args.set("index", Value::from(index as i64));
        args
    }

    fn playlist_paths(v: &Value) -> Vec<String> {
        v.get("playlist")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|item| {
                item.get("path")
                    .and_then(Value::as_str)
                    .unwrap()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn playlist_commands_edit_without_engine() {
        let mut app = crate::PlayerApp::test_app();
        let out = run(
            &mut app,
            "playlist_add",
            &playlist_add_args(&["a.mp3", "b.mp4", "c.wav"]),
        )
        .expect("添加不需要引擎");
        assert_eq!(out.get("added").and_then(Value::as_f64), Some(3.0));
        assert_eq!(out.get("count").and_then(Value::as_f64), Some(3.0));
        assert_eq!(app.playlist.current(), None);

        let out = run(
            &mut app,
            "playlist_add",
            &playlist_add_args(&["a.MP3", "d.mkv"]),
        )
        .unwrap();
        // a.MP3 与 a.mp3 在 Windows 上视为同一个；非 Windows 大小写敏感。
        let expected = if cfg!(windows) { 1 } else { 2 };
        assert_eq!(out.get("added").and_then(Value::as_f64), Some(expected as f64));
        assert_eq!(app.playlist.len(), 3 + expected);

        // 选定一个当前项，再验证移动会让当前项跟随。
        app.playlist.set_current(0);
        let mut mv = index_args(0);
        mv.set("direction", Value::from(1));
        let out = run(&mut app, "playlist_move", &mv).unwrap();
        assert_eq!(out.get("moved").and_then(Value::as_f64), Some(1.0));
        assert_eq!(app.playlist.current(), Some(1));
        assert!(playlist_paths(&out)[1].ends_with("a.mp3"));

        // 删除当前项只清除高亮，不清空其它队列。
        let out = run(&mut app, "playlist_remove", &index_args(1)).unwrap();
        assert_eq!(out.get("current"), Some(&Value::Null));
        assert_eq!(app.playlist.current(), None);
        assert_eq!(app.playlist.len(), 2 + expected);

        assert!(run(&mut app, "playlist_remove", &index_args(99)).is_err());
        assert!(run(&mut app, "playlist_remove", &Value::object()).is_err());
        assert!(run(&mut app, "playlist_add", &playlist_add_args(&["a.txt"])).is_err());
        assert!(run(&mut app, "playlist_add", &playlist_add_args(&[])).is_err());
        let mut bad = index_args(0);
        bad.set("direction", Value::from(7));
        assert!(run(&mut app, "playlist_move", &bad).is_err());
        let mut frac = index_args(0);
        frac.set("to", Value::from(1.5));
        assert!(run(&mut app, "playlist_move", &frac).is_err());

        let list = run(&mut app, "playlist", &Value::object()).unwrap();
        assert_eq!(
            list.get("count").and_then(Value::as_f64),
            Some(app.playlist.len() as f64)
        );
    }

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

    #[test]
    fn gets_json_from_the_backend() {
        let (port, handle) = fake_backend("{\"ok\":true,\"segments\":[{\"start\":1.5}]}");
        let app = app_for(port);
        let v = wb_get(&app, "/api/jobs/abc").unwrap();
        assert_eq!(v.get("ok").unwrap().as_bool(), Some(true));
        assert_eq!(
            v.get("segments").unwrap().as_array().unwrap()[0]
                .get("start")
                .unwrap()
                .as_f64(),
            Some(1.5)
        );
        let req = handle.join().unwrap();
        assert!(req.starts_with("GET /api/jobs/abc "));
    }

    #[test]
    fn posts_json_to_the_backend() {
        let (port, handle) = fake_backend("{\"ok\":true}");
        let app = app_for(port);
        let mut body = Value::object();
        body.set("offset", Value::from(0.5));
        let v = wb_post(&app, "/api/jobs/abc/offset", &body).unwrap();
        assert_eq!(v.get("ok").unwrap().as_bool(), Some(true));
        let req = handle.join().unwrap();
        assert!(req.starts_with("POST /api/jobs/abc/offset "));
        assert!(req.contains("\"offset\":0.5"));
    }

    #[test]
    fn translate_save_options_reach_the_backend() {
        let (port, handle) = fake_backend("{\"ok\":true}");
        let mut app = app_for(port);
        let mut args = Value::object();
        args.set("job_id", Value::from("job-1"));
        args.set("target_lang", Value::from("zh"));
        args.set("auto_save", Value::Bool(false));
        args.set("save_kind", Value::from("target"));
        args.set("save_fmt", Value::from("vtt"));
        run(&mut app, "job_translate", &args).unwrap();
        let req = handle.join().unwrap();
        assert!(req.starts_with("POST /api/jobs/job-1/translate "));
        assert!(req.contains("\"auto_save\":false"), "{req}");
        assert!(req.contains("\"save_kind\":\"target\""), "{req}");
        assert!(req.contains("\"save_fmt\":\"vtt\""), "{req}");

        // 旧 AI 调用只给 kind/fmt 时仍能识别；缺省值与后端一致。
        let (port, handle) = fake_backend("{\"ok\":true}");
        let mut app = app_for(port);
        let mut legacy = Value::object();
        legacy.set("job_id", Value::from("j"));
        legacy.set("kind", Value::from("source"));
        legacy.set("fmt", Value::from("srt"));
        run(&mut app, "job_translate", &legacy).unwrap();
        let req = handle.join().unwrap();
        assert!(req.contains("\"save_kind\":\"source\""), "{req}");
        assert!(req.contains("\"save_fmt\":\"srt\""), "{req}");
        assert!(req.contains("\"auto_save\":true"), "{req}");

        let mut bad = Value::object();
        bad.set("job_id", Value::from("j"));
        bad.set("save_kind", Value::from("nope"));
        assert!(run(&mut app, "job_translate", &bad).is_err());
    }

    #[test]
    fn start_forwards_all_new_job_options() {
        let (port, handle) = fake_backend("{\"job_id\":\"j\"}");
        let mut app = app_for(port);
        let mut args = Value::object();
        args.set("path", Value::from("D:\\media\\demo.mkv"));
        args.set("language", Value::from("ja"));
        args.set("asr_engine", Value::from("qwen3"));
        args.set("auto_save", Value::Bool(false));
        args.set("save_kind", Value::from("source"));
        args.set("save_fmt", Value::from("md"));
        run(&mut app, "job_start", &args).unwrap();
        let req = handle.join().unwrap();
        assert!(req.starts_with("POST /api/local "));
        assert!(req.contains("\"path\":\"D:\\\\media\\\\demo.mkv\""), "{req}");
        assert!(req.contains("\"language\":\"ja\""), "{req}");
        assert!(req.contains("\"auto_save\":false"), "{req}");
        assert!(req.contains("\"save_kind\":\"source\""), "{req}");
        assert!(req.contains("\"save_fmt\":\"md\""), "{req}");
    }

    #[test]
    fn backend_errors_carry_the_detail() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf).unwrap();
            let body = "{\"detail\":\"任务不存在\"}";
            let resp = format!(
                "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).unwrap();
            stream.flush().unwrap();
        });
        let app = app_for(port);
        let e = wb_get(&app, "/api/jobs/nope").unwrap_err();
        assert!(e.contains("任务不存在"), "错误信息里没有后端的说明：{e}");
        handle.join().unwrap();
    }

    #[test]
    fn truncates_long_text() {
        let long = "字".repeat(5000);
        let t = truncate(&long, 10);
        assert!(t.starts_with("字字字字字字字字字字"));
        assert!(t.ends_with("（已截断）"));
        assert_eq!(truncate("短", 10), "短");
    }
}
