//! 把 `assets/icon.ico` 嵌进 exe 的资源段。
//!
//! 为什么不用 winres 之类的 crate：整条链路只需要「rc.exe 编个 .res、
//! 让链接器吃进去」两步，自己写比多引一个 build 依赖（还要连它的一串
//! winapi）干净。rc.exe 在 Windows SDK 里，按版本号挑最新的那个。

use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC_EXE") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    // Windows Kits 下按版本号从新到旧找（目录名是 10.0.xxxxx.0 这种）
    let kits = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<PathBuf> = std::fs::read_dir(kits)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for v in versions.iter().rev() {
        let rc = v.join("x64").join("rc.exe");
        if rc.is_file() {
            return Some(rc);
        }
    }
    // 环境变量里带了 SDK 的情况
    let sdk = std::env::var("WindowsSdkDir").ok()?;
    let rc = PathBuf::from(sdk).join("bin").join("x64").join("rc.exe");
    rc.is_file().then_some(rc)
}

fn main() {
    // 版本号 = 编译时刻（年月日时分秒），关于页直接用它。
    // 所以这里**故意不写** `rerun-if-changed`：cargo 就会每次构建都重跑
    // 本脚本，时间戳才会跟着每次编译刷新（代价只是多跑一次 rc）。
    let stamp = Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Date -Format 'yyyy-MM-dd HH:mm:ss'"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "未知时间".to_string());
    println!("cargo:rustc-env=SUBPLAYER_BUILD={stamp}");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=没找到 rc.exe，打出来的 exe 不带图标");
        return;
    };
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let icon = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("assets").join("icon.ico");
    // .rc 里的路径要把反斜杠转义一遍
    let icon_lit = icon.display().to_string().replace('\\', "\\\\");
    let script = out.join("app.rc");
    // 资源 ID 用 1：资源管理器、任务栏取的就是这个「主图标」
    if std::fs::write(&script, format!("1 ICON \"{icon_lit}\"\n")).is_err() {
        println!("cargo:warning=写 app.rc 失败，exe 不带图标");
        return;
    }
    let res = out.join("app.res");
    let ok = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&script)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        println!("cargo:warning=rc.exe 编图资源失败，exe 不带图标");
        return;
    }
    println!("cargo:rustc-link-arg={}", res.display());
}
