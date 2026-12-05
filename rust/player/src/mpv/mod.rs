//! libmpv 的动态加载与安全封装。
//!
//! 用 `libloading` 在运行时加载 `libmpv-2.dll`，而不是链接期绑定：
//! mpv.io 的 Windows 构建是 MinGW 编的，链接一个 MinGW 导入库去配 MSVC 的
//! Rust 程序是已知的坑；动态加载只要一个 DLL 文件，绕开了导入库和 CRT 差异。
//!
//! 换来的是要自己写 FFI 声明（见 `ffi.rs`），但用到的接口很少。
//!
//! 封装层刻意多留了几个通用方法（取字符串属性、取事件名…），M1/M2 的界面会用到；
//! 现在还没接上，所以放行 dead_code。
#![allow(dead_code)]

pub mod ffi;
pub mod render;

use anyhow::{anyhow, Context, Result};
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};

use ffi::*;
use render::{
    RenderContextCreateFn, RenderContextFreeFn, RenderContextRenderFn,
    RenderContextSetUpdateCallbackFn, RenderContextUpdateFn,
};

/// 从 DLL 里取出来的全部函数指针。
pub struct MpvApi {
    pub create: CreateFn,
    pub initialize: InitializeFn,
    pub terminate_destroy: TerminateDestroyFn,
    pub set_option_string: SetOptionStringFn,
    pub command: CommandFn,
    pub command_string: CommandStringFn,
    pub get_property: GetPropertyFn,
    pub observe_property: ObservePropertyFn,
    pub set_property: SetPropertyFn,
    pub get_property_string: GetPropertyStringFn,
    pub free: FreeFn,
    pub error_string: ErrorStringFn,
    pub wait_event: WaitEventFn,
    pub event_name: EventNameFn,
    pub client_name: ClientNameFn,
    // render API（画面交给我们自己画）
    pub render_context_create: RenderContextCreateFn,
    pub render_context_set_update_callback: RenderContextSetUpdateCallbackFn,
    pub render_context_update: RenderContextUpdateFn,
    pub render_context_render: RenderContextRenderFn,
    pub render_context_free: RenderContextFreeFn,
    // 库必须最后才被卸载：字段按声明顺序 drop，声明在最后 = 最后 drop
    _lib: Library,
}

impl MpvApi {
    unsafe fn load(dll: &Path) -> Result<MpvApi> {
        let lib = Library::new(dll)
            .with_context(|| format!("加载 libmpv 失败：{}", dll.display()))?;
        Ok(MpvApi {
            create: *lib.get(b"mpv_create\0").context("缺少符号 mpv_create")?,
            initialize: *lib.get(b"mpv_initialize\0").context("缺少符号 mpv_initialize")?,
            terminate_destroy: *lib
                .get(b"mpv_terminate_destroy\0")
                .context("缺少符号 mpv_terminate_destroy")?,
            set_option_string: *lib
                .get(b"mpv_set_option_string\0")
                .context("缺少符号 mpv_set_option_string")?,
            command: *lib.get(b"mpv_command\0").context("缺少符号 mpv_command")?,
            command_string: *lib
                .get(b"mpv_command_string\0")
                .context("缺少符号 mpv_command_string")?,
            get_property: *lib
                .get(b"mpv_get_property\0")
                .context("缺少符号 mpv_get_property")?,
            observe_property: *lib
                .get(b"mpv_observe_property\0")
                .context("缺少符号 mpv_observe_property")?,
            set_property: *lib
                .get(b"mpv_set_property\0")
                .context("缺少符号 mpv_set_property")?,
            get_property_string: *lib
                .get(b"mpv_get_property_string\0")
                .context("缺少符号 mpv_get_property_string")?,
            free: *lib.get(b"mpv_free\0").context("缺少符号 mpv_free")?,
            error_string: *lib
                .get(b"mpv_error_string\0")
                .context("缺少符号 mpv_error_string")?,
            wait_event: *lib
                .get(b"mpv_wait_event\0")
                .context("缺少符号 mpv_wait_event")?,
            event_name: *lib
                .get(b"mpv_event_name\0")
                .context("缺少符号 mpv_event_name")?,
            client_name: *lib
                .get(b"mpv_client_name\0")
                .context("缺少符号 mpv_client_name")?,
            render_context_create: *lib
                .get(b"mpv_render_context_create\0")
                .context("缺少符号 mpv_render_context_create")?,
            render_context_set_update_callback: *lib
                .get(b"mpv_render_context_set_update_callback\0")
                .context("缺少符号 mpv_render_context_set_update_callback")?,
            render_context_update: *lib
                .get(b"mpv_render_context_update\0")
                .context("缺少符号 mpv_render_context_update")?,
            render_context_render: *lib
                .get(b"mpv_render_context_render\0")
                .context("缺少符号 mpv_render_context_render")?,
            render_context_free: *lib
                .get(b"mpv_render_context_free\0")
                .context("缺少符号 mpv_render_context_free")?,
            _lib: lib,
        })
    }
}

/// 一个 mpv 客户端实例。
pub struct Mpv {
    api: MpvApi,
    ctx: MpvHandle,
}

impl Mpv {
    pub fn load(dll: &Path) -> Result<Mpv> {
        let api = unsafe { MpvApi::load(dll)? };
        let mut mpv = Mpv { api, ctx: std::ptr::null_mut() };
        let ctx = unsafe { (mpv.api.create)() };
        if ctx.is_null() {
            return Err(anyhow!("mpv_create 返回了空句柄"));
        }
        mpv.ctx = ctx;
        Ok(mpv)
    }

    pub fn error_string(&self, code: c_int) -> String {
        unsafe {
            let p = (self.api.error_string)(code);
            if p.is_null() {
                format!("错误码 {code}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    fn check(&self, rc: c_int, what: &str) -> Result<()> {
        if rc < 0 {
            Err(anyhow!("{what} 失败：{}", self.error_string(rc)))
        } else {
            Ok(())
        }
    }

    /// 只能在 mpv_initialize 之前设置的选项。
    pub fn set_option(&self, name: &str, value: &str) -> Result<()> {
        let n = CString::new(name)?;
        let v = CString::new(value)?;
        let rc = unsafe { (self.api.set_option_string)(self.ctx, n.as_ptr(), v.as_ptr()) };
        self.check(rc, &format!("设置选项 {name}={value}"))
    }

    pub fn initialize(&self) -> Result<()> {
        let rc = unsafe { (self.api.initialize)(self.ctx) };
        self.check(rc, "mpv_initialize")
    }

    pub fn command(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args
            .iter()
            .map(|s| CString::new(*s))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| anyhow!("命令参数含非法字符：{e}"))?;
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|s| s.as_ptr()).collect();
        // mpv_command 要的是 NULL 结尾的数组，漏掉结尾的 NULL 它会越界读
        ptrs.push(std::ptr::null());
        let rc = unsafe { (self.api.command)(self.ctx, ptrs.as_ptr()) };
        self.check(rc, &format!("执行命令 {args:?}"))
    }

    /// 订阅属性变化。之后 `poll_event` 会收到带值的 PROPERTY_CHANGE 事件。
    pub fn observe_double(&self, name: &str) -> Result<()> {
        let n = CString::new(name)?;
        let rc = unsafe { (self.api.observe_property)(self.ctx, 0, n.as_ptr(), MPV_FORMAT_DOUBLE) };
        self.check(rc, &format!("订阅属性 {name}"))
    }

    pub fn observe_flag(&self, name: &str) -> Result<()> {
        let n = CString::new(name)?;
        let rc = unsafe { (self.api.observe_property)(self.ctx, 0, n.as_ptr(), MPV_FORMAT_FLAG) };
        self.check(rc, &format!("订阅属性 {name}"))
    }

    pub fn observe_i64(&self, name: &str) -> Result<()> {
        let n = CString::new(name)?;
        let rc = unsafe { (self.api.observe_property)(self.ctx, 0, n.as_ptr(), MPV_FORMAT_INT64) };
        self.check(rc, &format!("订阅属性 {name}"))
    }

    pub fn get_double(&self, name: &str) -> Result<f64> {
        let n = CString::new(name)?;
        let mut out: f64 = 0.0;
        let rc = unsafe {
            (self.api.get_property)(
                self.ctx,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut out as *mut f64 as *mut c_void,
            )
        };
        self.check(rc, &format!("读取属性 {name}"))?;
        Ok(out)
    }

    pub fn get_flag(&self, name: &str) -> Result<bool> {
        let n = CString::new(name)?;
        let mut out: c_int = 0;
        let rc = unsafe {
            (self.api.get_property)(
                self.ctx,
                n.as_ptr(),
                MPV_FORMAT_FLAG,
                &mut out as *mut c_int as *mut c_void,
            )
        };
        self.check(rc, &format!("读取属性 {name}"))?;
        Ok(out != 0)
    }

    pub fn set_double(&self, name: &str, value: f64) -> Result<()> {
        let n = CString::new(name)?;
        let v = value;
        let rc = unsafe {
            (self.api.set_property)(
                self.ctx,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &v as *const f64 as *const c_void,
            )
        };
        self.check(rc, &format!("设置属性 {name}={value}"))
    }

    pub fn set_flag(&self, name: &str, value: bool) -> Result<()> {
        let n = CString::new(name)?;
        let v: c_int = if value { 1 } else { 0 };
        let rc = unsafe {
            (self.api.set_property)(
                self.ctx,
                n.as_ptr(),
                MPV_FORMAT_FLAG,
                &v as *const c_int as *const c_void,
            )
        };
        self.check(rc, &format!("设置属性 {name}={value}"))
    }

    /// 取一个字符串属性（返回 None 表示没这个属性或出错）。
    pub fn get_string(&self, name: &str) -> Option<String> {
        let n = CString::new(name).ok()?;
        unsafe {
            let p = (self.api.get_property_string)(self.ctx, n.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    /// 非阻塞地取一个事件；没有事件返回 None。
    pub fn poll_event(&self) -> Option<MpvEvent> {
        unsafe {
            let p = (self.api.wait_event)(self.ctx, 0.0);
            if p.is_null() {
                return None;
            }
            let ev = *p;
            if ev.event_id == MPV_EVENT_NONE {
                return None;
            }
            Some(ev)
        }
    }

    pub fn event_name(&self, id: c_int) -> String {
        unsafe {
            let p = (self.api.event_name)(id);
            if p.is_null() {
                format!("event {id}")
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    pub fn client_name(&self) -> String {
        unsafe {
            let p = (self.api.client_name)(self.ctx);
            if p.is_null() {
                String::new()
            } else {
                CStr::from_ptr(p).to_string_lossy().into_owned()
            }
        }
    }

    /// 底层句柄（render API 建上下文时要用）
    pub fn handle(&self) -> MpvHandle {
        self.ctx
    }

    /// render API 的函数表
    pub fn render_api(&self) -> &MpvApi {
        &self.api
    }
}

impl Drop for Mpv {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe { (self.api.terminate_destroy)(self.ctx) };
            self.ctx = std::ptr::null_mut();
        }
    }
}

/// 找 libmpv.dll 的位置：
/// 1. 环境变量 `SUBT_MPV_DLL`
/// 2. exe 同目录 / exe 同目录的 `mpv/` 子目录
/// 3. 从 exe 目录和当前目录往上最多 6 层的 `vendor/mpv/`
pub fn find_dll() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("SUBT_MPV_DLL") {
        let p = PathBuf::from(p);
        if p.exists() {
            return Ok(p);
        }
        return Err(anyhow!("SUBT_MPV_DLL 指向的文件不存在：{}", p.display()));
    }

    let names = ["libmpv-2.dll", "libmpv.dll"];
    let mut dirs: Vec<PathBuf> = Vec::new();

    let mut roots: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            roots.push(dir.to_path_buf());
            dirs.push(dir.to_path_buf());
            dirs.push(dir.join("mpv"));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        roots.push(cwd);
    }

    // 从每个根目录往上找 vendor/mpv（开发态是 <repo>/rust/player/target/debug）
    for root in roots {
        let mut cur: Option<&Path> = Some(root.as_path());
        for _ in 0..6 {
            let c = match cur {
                Some(c) => c,
                None => break,
            };
            dirs.push(c.join("vendor").join("mpv"));
            cur = c.parent();
        }
    }

    for dir in &dirs {
        for name in &names {
            let p = dir.join(name);
            if p.exists() {
                return Ok(p);
            }
        }
    }
    Err(anyhow!(
        "找不到 libmpv（找过：{}）。可用 SUBT_MPV_DLL 环境变量指定路径。",
        dirs.iter()
            .map(|d| d.display().to_string())
            .collect::<Vec<_>>()
            .join("、")
    ))
}
