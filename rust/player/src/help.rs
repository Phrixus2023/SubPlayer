//! 内置帮助文档。
//!
//! 说明书写在 `docs/help-zh.html` / `docs/help-en.html`，构建时直接嵌进二进制：
//! 运行时把它写到 `%APPDATA%\SubPlayer\help\` 再用系统浏览器打开，
//! 这样发布单个 exe 也能带上完整说明，不依赖仓库路径。

pub const HELP_ZH: &str = include_str!("../../../docs/help-zh.html");
pub const HELP_EN: &str = include_str!("../../../docs/help-en.html");
