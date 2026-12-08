//! 最小 HTTP 客户端：只够连本机的工作台后端。
//!
//! 不引 reqwest/tokio 那一套——我们要的只是「向 127.0.0.1 的某个端口
//! 发一个 GET，把响应体读回来」，几十行就够，还省掉一大堆依赖。
//!
//! 只支持 http（明文）。工作台服务默认跑在 127.0.0.1:8765，不对外开，
//! 所以不上 TLS 是合理的取舍。

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// 一次 HTTP GET 的结果
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
    pub etag: Option<String>,
}

impl Response {
    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
    /// 304：内容没变，调用方不用处理
    pub fn not_modified(&self) -> bool {
        self.status == 304
    }
    pub fn text(&self) -> String {
        // ASS 文件带 UTF-8 BOM，转字符串时要去掉，否则 mpv 可能认不出编码
        let body = if self.body.starts_with(&[0xEF, 0xBB, 0xBF]) {
            &self.body[3..]
        } else {
            &self.body[..]
        };
        String::from_utf8_lossy(body).into_owned()
    }
}

/// 工作台后端的地址
#[derive(Debug, Clone)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
}

impl Default for Endpoint {
    fn default() -> Self {
        Endpoint {
            host: "127.0.0.1".to_string(),
            port: 8765,
        }
    }
}

impl Endpoint {
    /// 解析 "127.0.0.1:8765" 这样的地址
    pub fn parse(s: &str) -> Result<Endpoint, String> {
        let s = s.trim();
        let s = s
            .strip_prefix("http://")
            .or_else(|| s.strip_prefix("https://"))
            .unwrap_or(s);
        // 去掉路径部分
        let s = s.split('/').next().unwrap_or(s);
        let (host, port) = match s.rsplit_once(':') {
            Some((h, p)) => (
                h.to_string(),
                p.parse::<u16>()
                    .map_err(|_| format!("端口不是数字：{p}"))?,
            ),
            None => (s.to_string(), 8765),
        };
        if host.is_empty() {
            return Err("地址里没有主机名".into());
        }
        Ok(Endpoint { host, port })
    }
}

/// 发一个 GET 请求
///
/// `if_none_match` 给了就带上 If-None-Match 头（服务端据此回 304）
pub fn get(
    ep: &Endpoint,
    path: &str,
    if_none_match: Option<&str>,
    timeout: Duration,
) -> Result<Response, String> {
    let mut head = format!(
        "GET {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: subtrans-player\r\nAccept: */*\r\nConnection: close\r\n",
        ep.host, ep.port
    );
    if let Some(tag) = if_none_match {
        head.push_str(&format!("If-None-Match: {tag}\r\n"));
    }
    head.push_str("\r\n");
    send(ep, &head, &[], timeout)
}

/// 发一个 POST 请求，body 是 JSON 文本。
///
/// 工作台↔播放器双向联动要往回传东西（上报播放位置、确认跳句指令），
/// GET 不够用。这里只支持 JSON——反正是我们自己那两三个端点。
pub fn post_json(
    ep: &Endpoint,
    path: &str,
    body: &str,
    timeout: Duration,
) -> Result<Response, String> {
    send_json(ep, "POST", path, body, timeout)
}

/// 发一个 PUT 请求（改字幕样式用：同一个端点读是 GET、写是 PUT）
pub fn put_json(
    ep: &Endpoint,
    path: &str,
    body: &str,
    timeout: Duration,
) -> Result<Response, String> {
    send_json(ep, "PUT", path, body, timeout)
}

/// 发一个 DELETE 请求（删任务用；没有 body，Content-Length 为 0）
pub fn delete(ep: &Endpoint, path: &str, timeout: Duration) -> Result<Response, String> {
    send_json(ep, "DELETE", path, "", timeout)
}

fn send_json(
    ep: &Endpoint,
    method: &str,
    path: &str,
    body: &str,
    timeout: Duration,
) -> Result<Response, String> {
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: subtrans-player\r\nAccept: */*\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        ep.host,
        ep.port,
        body.len()
    );
    send(ep, &head, body.as_bytes(), timeout)
}

/// 连上、发出、读完响应
fn send(
    ep: &Endpoint,
    head: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<Response, String> {
    let addr = (ep.host.as_str(), ep.port)
        .to_socket_addrs()
        .map_err(|e| format!("解析 {host}:{port} 失败：{e}", host = ep.host, port = ep.port))?
        .next()
        .ok_or_else(|| "没有解析到地址".to_string())?;

    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("连接 {addr} 失败：{e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();

    stream
        .write_all(head.as_bytes())
        .map_err(|e| format!("发送请求失败：{e}"))?;
    if !body.is_empty() {
        stream
            .write_all(body)
            .map_err(|e| format!("发送请求体失败：{e}"))?;
    }
    stream.flush().ok();

    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("读取响应失败：{e}"))?;

    parse_response(&raw)
}

/// 解析 HTTP 响应：状态行 + 头 + 体
fn parse_response(raw: &[u8]) -> Result<Response, String> {
    // 头和体之间是 \r\n\r\n
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "响应格式不对（找不到头尾分隔）".to_string())?;
    let head = String::from_utf8_lossy(&raw[..sep]);
    let body = raw[sep + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines.next().ok_or("空响应")?;
    // "HTTP/1.1 200 OK"
    let mut parts = status_line.split_whitespace();
    let _version = parts.next();
    let status: u16 = parts
        .next()
        .ok_or("没有状态码")?
        .parse()
        .map_err(|_| "状态码不是数字".to_string())?;

    let mut etag = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("etag") {
                etag = Some(v.trim().to_string());
            }
        }
    }

    Ok(Response {
        status,
        body,
        etag,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_endpoint() {
        let e = Endpoint::parse("127.0.0.1:8765").unwrap();
        assert_eq!(e.host, "127.0.0.1");
        assert_eq!(e.port, 8765);

        let e = Endpoint::parse("http://localhost:9000/api").unwrap();
        assert_eq!(e.host, "localhost");
        assert_eq!(e.port, 9000);

        let e = Endpoint::parse("192.168.1.5").unwrap();
        assert_eq!(e.port, 8765);
    }

    #[test]
    fn parses_response() {
        let raw = b"HTTP/1.1 200 OK\r\nETag: W/\"abc\"\r\nContent-Type: text/plain\r\n\r\nhello";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"hello");
        assert_eq!(r.etag.as_deref(), Some("W/\"abc\""));
        assert!(r.is_ok());
    }

    #[test]
    fn parses_304() {
        let raw = b"HTTP/1.1 304 Not Modified\r\nETag: W/\"x\"\r\n\r\n";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.status, 304);
        assert!(r.not_modified());
        assert!(!r.is_ok());
    }

    #[test]
    fn strips_bom() {
        let r = Response {
            status: 200,
            body: vec![0xEF, 0xBB, 0xBF, b'h', b'i'],
            etag: None,
        };
        assert_eq!(r.text(), "hi");
    }

    #[test]
    fn posts_json_body() {
        // 起一个临时服务，把收到的请求读回来验证
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let body = "{\"position\":1.5}";
        let expect = body.to_string();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = String::new();
            let mut buf = [0u8; 1024];
            loop {
                let n = stream.read(&mut buf).unwrap();
                if n == 0 {
                    break;
                }
                req.push_str(&String::from_utf8_lossy(&buf[..n]));
                if req.ends_with(&expect) {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            stream.flush().unwrap();
            req
        });

        let ep = Endpoint {
            host: "127.0.0.1".to_string(),
            port,
        };
        let resp = post_json(&ep, "/api/jobs/x/playback", body, Duration::from_secs(5)).unwrap();
        assert!(resp.is_ok());
        assert_eq!(resp.text(), "ok");

        let req = handle.join().unwrap();
        assert!(
            req.starts_with("POST /api/jobs/x/playback HTTP/1.1\r\n"),
            "请求行不对：{req}"
        );
        assert!(req.contains("Content-Type: application/json"), "{req}");
        assert!(req.contains(&format!("Content-Length: {}", body.len())), "{req}");
        assert!(req.ends_with(body), "{req}");
    }
}
