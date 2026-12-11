//! 画面文字识别（OCR）的客户端部分：抓一帧、发出去、把文本行带回来。
//!
//! 模型和推理都在本机后端（`app/ocr_engine.py` + `POST /api/ocr/frame`），
//! 这里不碰 onnx，也就不会把几百兆的推理依赖塞进播放器。
//!
//! 只有「手动触发」这一种用法：没有抽帧、没有合并连续帧、没有时间轴对齐。
//! 时间点就是用户按下按钮那一刻，由 main 记下来直接插一句。

use std::path::Path;
use std::time::Duration;

use crate::http::{self, Endpoint};
use crate::json::Value;

/// 后端认出来的一行字
#[derive(Clone, Debug)]
pub struct OcrLine {
    pub text: String,
    pub score: f32,
    /// 在原图里的位置（x0, y0, x1, y1），排序和「哪行最靠下」都靠它
    pub box_xy: Option<(f32, f32, f32, f32)>,
}

pub type OcrLines = Vec<OcrLine>;

/// 一次抓帧识别的完整结果：文本行 + 这一帧的像素尺寸。
///
/// 尺寸是给「贴回原位」用的：识别框是帧内像素，画面上的位置得按比例折算成
/// 0~1 再乘当前视频区，窗口缩放才跟着动。
pub struct OcrHit {
    pub lines: OcrLines,
    pub size: (u32, u32),
}

pub type OcrResult = Result<OcrHit, String>;

/// 一条「画面文字」记录：OCR 认出来的字，**独立成一轨**——不进对白字幕、
/// 不写进 ASS、不占对白轨，也不受「显示哪种语言」影响。
///
/// 认出来的原文只是中间产物，要的是译文：`translation` 回来之后图层优先显示
/// 译文，没翻之前先显示原文。位置存的是视频区内的比例（0~1，按文字块中心算），
/// 窗口大小变了也照样贴得住。
#[derive(Clone, Debug, PartialEq)]
pub struct Note {
    pub start: f64,
    pub end: f64,
    pub text: String,
    /// 这一条的译文（自动翻译回来写这里；空着就还没有）
    pub translation: String,
    /// 文字块中心（视频区内比例）
    pub x: f32,
    pub y: f32,
    /// 文字块大小（视频区内比例）：拖动命中区、画框都靠它
    pub w: f32,
    pub h: f32,
}

/// 画面文字记录的落盘位置：跟字幕文件同目录、同名加 `.ocr.tsv`。
pub fn notes_path(subtitle: &Path) -> std::path::PathBuf {
    std::path::PathBuf::from(format!("{}.ocr.tsv", subtitle.display()))
}

pub fn load_notes(path: &Path) -> Vec<Note> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    text.lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let start: f64 = parts.next()?.trim().parse().ok()?;
            let end: f64 = parts.next()?.trim().parse().ok()?;
            let x: f32 = parts.next()?.trim().parse().ok()?;
            let y: f32 = parts.next()?.trim().parse().ok()?;
            let text = parts.next().unwrap_or("").to_string();
            if text.trim().is_empty() {
                return None;
            }
            // 后面两列是文字块宽高；老文件只有五列，给个默认块大小
            let w: f32 = parts.next().and_then(|v| v.trim().parse().ok()).unwrap_or(0.22);
            let h: f32 = parts.next().and_then(|v| v.trim().parse().ok()).unwrap_or(0.09);
            // 第八列是译文；老文件（只有七列）没有这一列，留空
            let translation = parts.next().unwrap_or("").to_string();
            Some(Note { start, end, text, translation, x, y, w, h })
        })
        .collect()
}

/// 写盘；一条都没有就把文件删掉，不留空壳。
pub fn save_notes(path: &Path, notes: &[Note]) -> Result<(), String> {
    if notes.is_empty() {
        let _ = std::fs::remove_file(path);
        return Ok(());
    }
    let mut out = String::new();
    for n in notes {
        // TSV：一行一条，文本里的制表符/换行换成空格
        let text: String = n.text.replace(['\t', '\n', '\r'], " ");
        let translation: String = n.translation.replace(['\t', '\n', '\r'], " ");
        out.push_str(&format!(
            "{:.3}\t{:.3}\t{:.4}\t{:.4}\t{}\t{:.4}\t{:.4}\t{}\n",
            n.start, n.end, n.x, n.y, text, n.w, n.h, translation
        ));
    }
    std::fs::write(path, out).map_err(|e| format!("画面文字保存失败：{e}"))
}

/// PNG 的宽高（读 IHDR）。坏文件返回 (0, 0)，调用方自己兜一个默认位置。
pub fn png_size(bytes: &[u8]) -> (u32, u32) {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" {
        return (0, 0);
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    (w, h)
}


/// 后台结果通道。`Default` 自己建一对，构造 PlayerApp 时不必多写几行。
pub struct Io {
    pub tx: std::sync::mpsc::Sender<OcrResult>,
    pub rx: std::sync::mpsc::Receiver<OcrResult>,
}

impl Default for Io {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Io { tx, rx }
    }
}

const TIMEOUT: Duration = Duration::from_secs(40);

/// 标准 base64（带 padding）。只为把 PNG 塞进 JSON，不值得引一个 crate。
fn b64(data: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len() * 4 / 3 + 4);
    for chunk in data.chunks(3) {
        let n = chunk.len();
        let b0 = chunk[0] as u32;
        let b1 = if n > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if n > 2 { chunk[2] as u32 } else { 0 };
        let v = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(v >> 18) as usize & 63] as char);
        out.push(TABLE[(v >> 12) as usize & 63] as char);
        if n > 1 {
            out.push(TABLE[(v >> 6) as usize & 63] as char);
        } else {
            out.push('=');
        }
        if n > 2 {
            out.push(TABLE[v as usize & 63] as char);
        } else {
            out.push('=');
        }
    }
    out
}

/// 等 mpv 把截图写出来再读。
///
/// `screenshot-to-file` 在 mpv 的播放线程里落盘，命令返回时文件不一定已经
/// 写完；这里按 10ms 一轮最多等 1.2 秒，看到完整文件就走。
pub fn read_png(path: &Path) -> Result<Vec<u8>, String> {
    for _ in 0..120 {
        if let Ok(meta) = std::fs::metadata(path) {
            if meta.len() > 16 {
                if let Ok(bytes) = std::fs::read(path) {
                    if bytes.len() > 16 {
                        return Ok(bytes);
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err("抓帧超时：截图没写出来".to_string())
}

/// 把一帧 PNG 发过去，拿回文本行（他们自己的后台线程里跑，UI 不等）。
pub fn request(ep: &Endpoint, png: &[u8]) -> OcrResult {
    let size = png_size(png);
    let mut body = Value::object();
    body.set("png", Value::Str(b64(png)));
    let resp = http::post_json(ep, "/api/ocr/frame", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        // starlette 的错误体是 {"detail": "..."}，没有就用状态码
        let text = resp.text();
        let detail = Value::parse(&text)
            .and_then(|v| v.get("detail").and_then(|d| d.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| format!("HTTP {}", resp.status));
        return Err(detail);
    }
    let v = Value::parse(&resp.text()).ok_or_else(|| "识别结果不是合法 JSON".to_string())?;
    Ok(OcrHit {
        lines: parse_lines(&v),
        size,
    })
}

/// 全片识图的一格：让后端从片源里解出第 `t` 秒那帧再认，省掉截图 + PNG 往返。
///
/// 返回 (文本行, 帧尺寸, 是否到片尾)。到片尾不算错：那一格就是没画面。
pub fn at(
    ep: &Endpoint,
    path: &str,
    t: f64,
    max_side: u32,
) -> Result<(OcrLines, (u32, u32), bool), String> {
    let mut body = Value::object();
    body.set("path", Value::Str(path.to_string()));
    body.set("t", Value::Num(t));
    body.set("max_side", Value::Num(max_side as f64));
    let resp = http::post_json(ep, "/api/ocr/at", &body.to_json(), TIMEOUT)?;
    if !resp.is_ok() {
        let text = resp.text();
        let detail = Value::parse(&text)
            .and_then(|v| v.get("detail").and_then(|d| d.as_str()).map(|s| s.to_string()))
            .unwrap_or_else(|| format!("HTTP {}", resp.status));
        return Err(detail);
    }
    let v = Value::parse(&resp.text()).ok_or_else(|| "识别结果不是合法 JSON".to_string())?;
    let size = v
        .get("size")
        .and_then(|a| a.as_array())
        .filter(|a| a.len() >= 2)
        .map(|a| {
            (
                a[0].as_f64().unwrap_or(0.0) as u32,
                a[1].as_f64().unwrap_or(0.0) as u32,
            )
        })
        .unwrap_or((0, 0));
    let eof = v.get("eof").and_then(|b| b.as_bool()).unwrap_or(false);
    Ok((parse_lines(&v), size, eof))
}

/// 后端返回体里的 `lines` 数组 → 文本行
fn parse_lines(v: &Value) -> OcrLines {
    let mut lines = Vec::new();
    if let Some(arr) = v.get("lines").and_then(|a| a.as_array()) {
        for item in arr {
            let Some(text) = item.get("text").and_then(|t| t.as_str()) else {
                continue;
            };
            let text = text.trim();
            if text.is_empty() {
                continue;
            }
            let score = item.get("score").and_then(|s| s.as_f64()).unwrap_or(0.0) as f32;
            let box_xy = item.get("box").and_then(|b| b.as_array()).and_then(|b| {
                if b.len() < 4 {
                    return None;
                }
                Some((
                    b[0].as_f64()? as f32,
                    b[1].as_f64()? as f32,
                    b[2].as_f64()? as f32,
                    b[3].as_f64()? as f32,
                ))
            });
            lines.push(OcrLine {
                text: text.to_string(),
                score,
                box_xy,
            });
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(b64(b""), "");
        assert_eq!(b64(b"f"), "Zg==");
        assert_eq!(b64(b"fo"), "Zm8=");
        assert_eq!(b64(b"foo"), "Zm9v");
        assert_eq!(b64(b"foob"), "Zm9vYg==");
        assert_eq!(b64(b"hello world"), "aGVsbG8gd29ybGQ=");
    }

    #[test]
    fn reads_png_size_from_header() {
        let mut png = vec![0u8; 32];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        // IHDR：8 字节签名 + 4 字节长度 + 4 字节类型，宽高在 [16..24]
        png[18] = 0x07;
        png[19] = 0x80; // 1920
        png[22] = 0x04;
        png[23] = 0x38; // 1080
        assert_eq!(png_size(&png), (1920, 1080));
        assert_eq!(png_size(b"not a png"), (0, 0));
    }

    #[test]
    fn notes_round_trip_and_shrink_to_nothing() {
        let path = std::env::temp_dir().join(format!("subplayer_ocr_notes_{}.tsv", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let notes = vec![
            Note {
                start: 1.0,
                end: 2.5,
                text: "画面上的字".into(),
                translation: "画面上的字（译文）".into(),
                x: 0.5,
                y: 0.8,
                w: 0.22,
                h: 0.09,
            },
            Note {
                start: 3.0,
                end: 4.0,
                text: "第二行\t带制表符".into(),
                translation: String::new(),
                x: 0.2,
                y: 0.1,
                w: 0.3,
                h: 0.12,
            },
        ];
        save_notes(&path, &notes).unwrap();
        let back = load_notes(&path);
        assert_eq!(back.len(), 2);
        assert_eq!(back[0].text, "画面上的字");
        assert_eq!(back[0].translation, "画面上的字（译文）");
        assert_eq!(back[1].translation, "", "没译文就留空");
        assert_eq!(back[0].start, 1.0);
        assert!((back[0].x - 0.5).abs() < 1e-4);
        // 制表符会把 TSV 切错，落盘前必须换成空格
        assert_eq!(back[1].text, "第二行 带制表符");
        save_notes(&path, &[]).unwrap();
        assert!(!path.exists(), "空表应该把文件删掉");
    }

    #[test]
    fn old_seven_column_notes_still_load() {
        // 老文件只有七列（没有译文列），必须照读不误
        let path = std::env::temp_dir().join(format!("subplayer_ocr_old_{}.tsv", std::process::id()));
        std::fs::write(&path, "158.080\t160.600\t0.4974\t0.8653\t木曽アキラ\t0.2400\t0.0400\n").unwrap();
        let back = load_notes(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].text, "木曽アキラ");
        assert!(back[0].translation.is_empty());
        assert!((back[0].y - 0.8653).abs() < 1e-4);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn reads_file_once_it_appears() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("subplayer_ocr_read_{}.png", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let p = path.clone();
        let writer = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            std::fs::write(&p, vec![0x89u8; 32]).unwrap();
        });
        let bytes = read_png(&path).unwrap();
        assert_eq!(bytes.len(), 32);
        writer.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }
}
