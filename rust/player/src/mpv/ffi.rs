//! libmpv 的 C 接口声明。
//!
//! 刻意只声明用得到的一小部分，而且只用 `const char *` 这类纯 C 接口——
//! mpv.io 的 Windows 构建是 MinGW 编的，和 MSVC 的 Rust 之间不传任何带 CRT 的
//! 结构体，跨边界只有裸指针和整数，天然不会踩 CRT 不一致的坑。
//!
//! 签名以 `vendor/mpv/include/mpv/client.h` 为准（随 DLL 一起下载）。
#![allow(non_camel_case_types)]
// 这里刻意保留 client.h 的完整常量/枚举面，方便和官方文档对照；
// 暂时没用到的常量不构成问题。
#![allow(dead_code)]

use std::ffi::{c_char, c_int, c_void};

pub type MpvHandle = *mut c_void;

// mpv_format
pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

// mpv_event_id（client.h 里的真实取值，别凭记忆写）
pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_GET_PROPERTY_REPLY: c_int = 3;
pub const MPV_EVENT_SET_PROPERTY_REPLY: c_int = 4;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_IDLE: c_int = 11;
pub const MPV_EVENT_TICK: c_int = 14;
pub const MPV_EVENT_VIDEO_RECONFIG: c_int = 17;
pub const MPV_EVENT_AUDIO_RECONFIG: c_int = 18;
pub const MPV_EVENT_SEEK: c_int = 20;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

// mpv_end_file_reason：END_FILE 事件里带的原因码
pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_STOP: c_int = 2;
pub const MPV_END_FILE_REASON_QUIT: c_int = 3;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;
pub const MPV_END_FILE_REASON_REDIRECT: c_int = 5;

/// `mpv_event`：字段顺序与 client.h 一致（i32, i32, u64, 指针）。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

/// `mpv_event_end_file`：END_FILE 事件的附加数据，同样只在处理期间有效。
///
/// `reason` 是区分「片子放完了」和「我们自己换了片」的唯一依据：
/// `loadfile ... replace` 会让**旧文件**发一条 reason=REDIRECT/STOP 的
/// END_FILE。不看 reason 就当成播放结束，会把刚打开的新流一起停掉。
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MpvEventEndFile {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

/// `mpv_event_property`：只在处理事件期间有效。
#[repr(C)]
pub struct MpvEventProperty {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

// 函数指针类型：签名必须与 client.h 完全一致
pub type CreateFn = unsafe extern "C" fn() -> MpvHandle;
pub type InitializeFn = unsafe extern "C" fn(MpvHandle) -> c_int;
pub type TerminateDestroyFn = unsafe extern "C" fn(MpvHandle);
pub type SetOptionStringFn = unsafe extern "C" fn(MpvHandle, *const c_char, *const c_char) -> c_int;
pub type CommandFn = unsafe extern "C" fn(MpvHandle, *const *const c_char) -> c_int;
pub type CommandStringFn = unsafe extern "C" fn(MpvHandle, *const c_char) -> c_int;
pub type GetPropertyFn = unsafe extern "C" fn(MpvHandle, *const c_char, c_int, *mut c_void) -> c_int;
pub type ObservePropertyFn =
    unsafe extern "C" fn(MpvHandle, u64, *const c_char, c_int) -> c_int;
pub type SetPropertyFn = unsafe extern "C" fn(MpvHandle, *const c_char, c_int, *const c_void) -> c_int;
pub type GetPropertyStringFn = unsafe extern "C" fn(MpvHandle, *const c_char) -> *mut c_char;
pub type FreeFn = unsafe extern "C" fn(*mut c_void);
pub type ErrorStringFn = unsafe extern "C" fn(c_int) -> *const c_char;
pub type WaitEventFn = unsafe extern "C" fn(MpvHandle, f64) -> *const MpvEvent;
pub type EventNameFn = unsafe extern "C" fn(c_int) -> *const c_char;
pub type ClientNameFn = unsafe extern "C" fn(MpvHandle) -> *const c_char;
