//! 迷你 JSON：解析 + 序列化。
//!
//! 不引 serde_json。需求就这几样：能解析嵌套的对象和数组
//! （MCP 的 `tools/call` 参数、后端的任务列表都要用），能把结构化的值写回去。
//! 手写两百来行，比给二进制添一个依赖省事，体积也不涨。
//!
//! 只支持标准 JSON：字符串转义按 RFC 8259，数字按 f64 解析。
//! 解析失败一律返回 `None`（不返回错误信息：调用方自己知道上下文）。

// 这个模块是通用工具箱，用到哪招哪招；没用上的几招先留着
#![allow(dead_code)]

use std::fmt::Write as _;

/// 一个 JSON 值
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Value>),
    /// 对象：保留插入顺序（写回去时顺序不变，调试时好看）
    Obj(Vec<(String, Value)>),
}

impl Value {
    /// 空对象 `{}`
    pub fn object() -> Value {
        Value::Obj(Vec::new())
    }

    /// 空数组 `[]`
    pub fn array() -> Value {
        Value::Arr(Vec::new())
    }

    /// 往对象里加一个字段（对象才有效，其它类型忽略）
    pub fn set(&mut self, key: &str, value: Value) {
        if let Value::Obj(fields) = self {
            fields.push((key.to_string(), value));
        }
    }

    /// 取对象里的一个字段
    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Obj(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&[(String, Value)]> {
        match self {
            Value::Obj(fields) => Some(fields),
            _ => None,
        }
    }

    /// 是不是空对象/空数组（用来判断「没给参数」）
    pub fn is_empty(&self) -> bool {
        match self {
            Value::Obj(f) => f.is_empty(),
            Value::Arr(a) => a.is_empty(),
            _ => false,
        }
    }

    /// 解析一段 JSON 文本；不合法就返回 None
    pub fn parse(text: &str) -> Option<Value> {
        // 开头的 BOM 剥掉：有些工具（PowerShell 管道、部分编辑器）会带上，
        // 有时还带两个
        let text = text.trim_start_matches('\u{feff}');
        let mut p = Parser {
            b: text.as_bytes(),
            i: 0,
        };
        p.skip_ws();
        let v = p.value()?;
        p.skip_ws();
        // 后面还有东西就不是合法的单个值
        if p.i != p.b.len() {
            return None;
        }
        Some(v)
    }

    /// 序列化成紧凑 JSON（无空格）
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        self.write(&mut out);
        out
    }

    fn write(&self, out: &mut String) {
        match self {
            Value::Null => out.push_str("null"),
            Value::Bool(true) => out.push_str("true"),
            Value::Bool(false) => out.push_str("false"),
            Value::Num(n) => {
                if n.is_finite() {
                    // 整数就写整数，别写成 378.0
                    if n.fract() == 0.0 && n.abs() < 1e15 {
                        let _ = write!(out, "{}", *n as i64);
                    } else {
                        let _ = write!(out, "{n}");
                    }
                } else {
                    // NaN / inf 不是合法 JSON，写成 null
                    out.push_str("null");
                }
            }
            Value::Str(s) => write_string(s, out),
            Value::Arr(items) => {
                out.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write(out);
                }
                out.push(']');
            }
            Value::Obj(fields) => {
                out.push('{');
                for (i, (k, v)) in fields.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write_string(k, out);
                    out.push(':');
                    v.write(out);
                }
                out.push('}');
            }
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Value {
        Value::Str(s.to_string())
    }
}

impl From<String> for Value {
    fn from(s: String) -> Value {
        Value::Str(s)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::Num(n)
    }
}

impl From<i64> for Value {
    fn from(n: i64) -> Value {
        Value::Num(n as f64)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::Bool(b)
    }
}

/// 字符串写进 JSON：转义引号、反斜杠和控制字符
fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 递归下降解析器
struct Parser<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Parser<'a> {
    fn skip_ws(&mut self) {
        while self.i < self.b.len() && matches!(self.b[self.i], b' ' | b'\t' | b'\r' | b'\n') {
            self.i += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn value(&mut self) -> Option<Value> {
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string().map(Value::Str),
            b't' => self.literal("true", Value::Bool(true)),
            b'f' => self.literal("false", Value::Bool(false)),
            b'n' => self.literal("null", Value::Null),
            _ => self.number(),
        }
    }

    fn literal(&mut self, word: &str, v: Value) -> Option<Value> {
        if self.b[self.i..].starts_with(word.as_bytes()) {
            self.i += word.len();
            Some(v)
        } else {
            None
        }
    }

    fn object(&mut self) -> Option<Value> {
        self.i += 1; // {
        let mut fields = Vec::new();
        self.skip_ws();
        if self.peek()? == b'}' {
            self.i += 1;
            return Some(Value::Obj(fields));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            if self.peek()? != b':' {
                return None;
            }
            self.i += 1;
            self.skip_ws();
            let val = self.value()?;
            fields.push((key, val));
            self.skip_ws();
            match self.peek()? {
                b',' => self.i += 1,
                b'}' => {
                    self.i += 1;
                    return Some(Value::Obj(fields));
                }
                _ => return None,
            }
        }
    }

    fn array(&mut self) -> Option<Value> {
        self.i += 1; // [
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek()? == b']' {
            self.i += 1;
            return Some(Value::Arr(items));
        }
        loop {
            self.skip_ws();
            items.push(self.value()?);
            self.skip_ws();
            match self.peek()? {
                b',' => self.i += 1,
                b']' => {
                    self.i += 1;
                    return Some(Value::Arr(items));
                }
                _ => return None,
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if self.peek()? != b'"' {
            return None;
        }
        self.i += 1;
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.i += 1;
            match c {
                b'"' => return Some(out),
                b'\\' => {
                    let e = self.peek()?;
                    self.i += 1;
                    match e {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{08}'),
                        b'f' => out.push('\u{0c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let cp = self.hex4()?;
                            // 高低代理对：拼成真正的字符
                            let ch = if (0xD800..0xDC00).contains(&cp) {
                                // 低代理必须在后面跟着 \uDC00-\uDFFF
                                if self.peek()? == b'\\' && self.b.get(self.i + 1) == Some(&b'u') {
                                    self.i += 2;
                                    let lo = self.hex4()?;
                                    if (0xDC00..0xE000).contains(&lo) {
                                        let c = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
                                        char::from_u32(c).unwrap_or('\u{fffd}')
                                    } else {
                                        '\u{fffd}'
                                    }
                                } else {
                                    '\u{fffd}'
                                }
                            } else {
                                char::from_u32(cp).unwrap_or('\u{fffd}')
                            };
                            out.push(ch);
                        }
                        _ => return None,
                    }
                }
                _ => {
                    // 普通字符：按 UTF-8 原样搬过去
                    let start = self.i - 1;
                    let len = utf8_len(c);
                    if len == 0 || start + len > self.b.len() {
                        return None;
                    }
                    let s = std::str::from_utf8(&self.b[start..start + len]).ok()?;
                    out.push_str(s);
                    self.i += len - 1;
                }
            }
        }
    }

    /// \uXXXX 的四位十六进制
    fn hex4(&mut self) -> Option<u32> {
        if self.i + 4 > self.b.len() {
            return None;
        }
        let s = std::str::from_utf8(&self.b[self.i..self.i + 4]).ok()?;
        let v = u32::from_str_radix(s, 16).ok()?;
        self.i += 4;
        Some(v)
    }

    fn number(&mut self) -> Option<Value> {
        let start = self.i;
        if self.peek() == Some(b'-') || self.peek() == Some(b'+') {
            self.i += 1;
        }
        while let Some(c) = self.peek() {
            match c {
                b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-' => self.i += 1,
                _ => break,
            }
        }
        if start == self.i {
            return None;
        }
        let s = std::str::from_utf8(&self.b[start..self.i]).ok()?;
        s.parse::<f64>().ok().map(Value::Num)
    }
}

/// UTF-8 首字节的续字节数（0 表示不合法）
fn utf8_len(first: u8) -> usize {
    match first {
        0x00..=0x7F => 1,
        0xC2..=0xDF => 2,
        0xE0..=0xEF => 3,
        0xF0..=0xF4 => 4,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_flat_object() {
        let v = Value::parse(r#"{"id":1,"cmd":"seek","args":{"time":378}}"#).unwrap();
        assert_eq!(v.get("id").unwrap().as_f64(), Some(1.0));
        assert_eq!(v.get("cmd").unwrap().as_str(), Some("seek"));
        let args = v.get("args").unwrap();
        assert_eq!(args.get("time").unwrap().as_f64(), Some(378.0));
    }

    #[test]
    fn parses_arrays_and_nesting() {
        let v = Value::parse(r#"[{"a":[1,2,3]},{"b":null},true]"#).unwrap();
        let items = v.as_array().unwrap();
        assert_eq!(items.len(), 3);
        let first = items[0].get("a").unwrap().as_array().unwrap();
        assert_eq!(first[2].as_f64(), Some(3.0));
        assert!(items[1].get("b").unwrap() == &Value::Null);
        assert_eq!(items[2].as_bool(), Some(true));
    }

    #[test]
    fn parses_escapes_and_unicode() {
        let v = Value::parse(r#""a\"b\\c\nd中e""#).unwrap();
        assert_eq!(v.as_str(), Some("a\"b\\c\nd中e"));
        // 代理对：😀
        let v = Value::parse(r#""😀""#).unwrap();
        assert_eq!(v.as_str(), Some("😀"));
    }

    #[test]
    fn rejects_garbage() {
        assert!(Value::parse("not json").is_none());
        assert!(Value::parse("{\"a\":1,}").is_none());
        assert!(Value::parse("{} trailing").is_none());
        assert!(Value::parse("").is_none());
    }

    #[test]
    fn writes_compact_json() {
        let mut v = Value::object();
        v.set("name", Value::from("seek"));
        v.set("time", Value::from(378.0));
        v.set("muted", Value::from(true));
        assert_eq!(v.to_json(), r#"{"name":"seek","time":378,"muted":true}"#);
    }

    #[test]
    fn round_trips() {
        let text = r#"{"a":[1,2.5,"x"],"b":{"c":false},"d":null}"#;
        let v = Value::parse(text).unwrap();
        assert_eq!(v.to_json(), text);
    }

    #[test]
    fn escapes_control_chars() {
        let v = Value::Str("a\u{1}b".to_string());
        assert_eq!(v.to_json(), "\"a\\u0001b\"");
    }
}
