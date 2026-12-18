//! 统一的本机 Win32 声明（user32 / gdi32 / kernel32）。
//!
//! 以前每个浮窗模块各写一份 `extern "system"` 和结构体，同一个函数在 9 个文件
//! 里各声明一遍，签名还几次对不上（`bool`/`i32` 混用）。现在所有原生窗口代码
//! 都从这里 `use crate::win32::*;`，只此一份。

#![allow(non_snake_case)]

use crate::win_util::{POINT, RECT};
use std::ffi::c_void;

pub type HWND = *mut c_void;
pub type HINSTANCE = *mut c_void;
pub type HCURSOR = *mut c_void;
pub type HBRUSH = *mut c_void;
pub type HFONT = *mut c_void;
pub type HDC = *mut c_void;
pub type HRGN = *mut c_void;
pub type HANDLE = *mut c_void;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type COLORREF = u32;

/// 窗口过程函数指针类型（`WNDCLASSEXW::lpfnWndProc`）。
pub type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<WndProc>,
    pub cb_cls_extra: i32,
    pub cb_wnd_extra: i32,
    pub h_instance: HINSTANCE,
    pub h_icon: HINSTANCE,
    pub h_cursor: *mut c_void,
    pub hbr_background: HBRUSH,
    pub menu_name: *const u16,
    pub class_name: *const u16,
    pub h_icon_sm: HINSTANCE,
}

#[repr(C)]
#[derive(Default)]
pub struct PAINTSTRUCT {
    pub hdc: HDC,
    pub erase: i32,
    pub paint: RECT,
    pub restore: i32,
    pub inc_update: i32,
    /// Windows 的 PAINTSTRUCT 是 72 字节：指针 8 + 4 + RECT 16 + 4 + 4 + 32
    pub reserved: [u8; 32],
}

#[repr(C)]
#[derive(Default)]
pub struct SIZE {
    pub cx: i32,
    pub cy: i32,
}

/// 只用来量行高，字段名按 GDI 的 TEXTMETRICW 顺序排（大小必须一样，
/// 少写一个字段系统就会往后面写脏内存）。
#[repr(C)]
#[derive(Default)]
pub struct TEXTMETRICW {
    pub tm_height: i32,
    pub tm_ascent: i32,
    pub tm_descent: i32,
    pub tm_internal_leading: i32,
    pub tm_external_leading: i32,
    pub tm_ave_char_width: i32,
    pub tm_max_char_width: i32,
    pub tm_weight: i32,
    pub tm_overhang: i32,
    pub tm_digitized_aspect_x: i32,
    pub tm_digitized_aspect_y: i32,
    pub tm_first_char: u16,
    pub tm_last_char: u16,
    pub tm_default_char: u16,
    pub tm_break_char: u16,
    pub tm_italic: u8,
    pub tm_underlined: u8,
    pub tm_struck_out: u8,
    pub tm_pitch_and_family: u8,
    pub tm_char_set: u8,
}

#[repr(C)]
#[derive(Default)]
pub struct MONITORINFO {
    pub cb_size: u32,
    pub rc_monitor: RECT,
    pub rc_work: RECT,
    pub flags: u32,
}

#[repr(C)]
#[derive(Default)]
pub struct SCROLLINFO {
    pub cb_size: u32,
    pub f_mask: u32,
    pub n_min: i32,
    pub n_max: i32,
    pub n_page: u32,
    pub n_pos: i32,
    pub n_track_pos: i32,
}

#[repr(C)]
#[derive(Default)]
pub struct TRACKMOUSEEVENT {
    pub cb_size: u32,
    pub flags: u32,
    pub hwnd: HWND,
    pub hover_time: u32,
}

#[link(name = "user32")]
extern "system" {
    pub fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HDC;
    pub fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> bool;
    pub fn CallWindowProcW(
        prev: *const c_void,
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT;
    pub fn ClientToScreen(hwnd: HWND, point: *mut POINT) -> bool;
    pub fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> HRGN;
    pub fn CreateWindowExW(
        ex: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: *mut c_void,
        instance: HINSTANCE,
        param: *const c_void,
    ) -> HWND;
    pub fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    pub fn DestroyWindow(hwnd: HWND) -> bool;
    pub fn EnableWindow(hwnd: HWND, enable: bool) -> bool;
    pub fn GetAncestor(hwnd: HWND, flags: u32) -> HWND;
    pub fn GetAsyncKeyState(vk: i32) -> i16;
    pub fn GetCapture() -> HWND;
    pub fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> bool;
    pub fn GetCursorPos(point: *mut POINT) -> i32;
    pub fn GetDC(hwnd: HWND) -> HDC;
    pub fn GetDlgItem(hwnd: HWND, id: i32) -> HWND;
    pub fn GetDoubleClickTime() -> u32;
    pub fn GetFocus() -> HWND;
    pub fn GetForegroundWindow() -> HWND;
    pub fn GetMonitorInfoW(monitor: *mut c_void, info: *mut MONITORINFO) -> bool;
    pub fn GetParent(hwnd: HWND) -> HWND;
    pub fn GetScrollInfo(hwnd: HWND, bar: i32, info: *mut SCROLLINFO) -> bool;
    pub fn GetSystemMetrics(index: i32) -> i32;
    pub fn GetWindowLongPtrW(hwnd: HWND, index: i32) -> isize;
    pub fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    pub fn GetWindowTextW(hwnd: HWND, text: *mut u16, max: i32) -> i32;
    pub fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: bool) -> bool;
    pub fn IsIconic(hwnd: HWND) -> bool;
    pub fn IsChild(parent: HWND, child: HWND) -> bool;
    pub fn KillTimer(hwnd: HWND, id: usize) -> bool;
    pub fn LoadCursorW(instance: HINSTANCE, name: *const u16) -> HCURSOR;
    pub fn MonitorFromRect(rect: *const RECT, flags: u32) -> *mut c_void;
    pub fn MonitorFromWindow(hwnd: HWND, flags: u32) -> *mut c_void;
    pub fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: bool) -> bool;
    pub fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool;
    pub fn RedrawWindow(
        hwnd: HWND,
        rect: *const RECT,
        rgn: HRGN,
        flags: u32,
    ) -> bool;
    pub fn RegisterClassExW(wc: *const WNDCLASSEXW) -> u16;
    pub fn ReleaseCapture() -> bool;
    pub fn ReleaseDC(hwnd: HWND, hdc: HDC) -> i32;
    pub fn ScreenToClient(hwnd: HWND, point: *mut POINT) -> bool;
    pub fn SendMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    pub fn SetCapture(hwnd: HWND) -> HWND;
    pub fn SetCursor(cursor: HCURSOR) -> HCURSOR;
    pub fn SetFocus(hwnd: HWND) -> HWND;
    pub fn SetForegroundWindow(hwnd: HWND) -> bool;
    pub fn SetLayeredWindowAttributes(hwnd: HWND, key: u32, alpha: u8, flags: u32) -> bool;
    pub fn SetScrollInfo(hwnd: HWND, bar: i32, info: *const SCROLLINFO, redraw: bool) -> i32;
    pub fn SetTimer(hwnd: HWND, id: usize, elapse: u32, func: *const c_void) -> usize;
    pub fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    pub fn SetWindowPos(
        hwnd: HWND,
        after: HWND,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        flags: u32,
    ) -> bool;
    pub fn SetWindowRgn(hwnd: HWND, rgn: *mut c_void, redraw: bool) -> i32;
    pub fn SetWindowTextW(hwnd: HWND, text: *const u16) -> bool;
    pub fn ShowScrollBar(hwnd: HWND, bar: i32, show: bool) -> bool;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    pub fn TrackMouseEvent(tme: *mut TRACKMOUSEEVENT) -> bool;
    pub fn UpdateWindow(hwnd: HWND) -> bool;
    pub fn WindowFromPoint(point: POINT) -> HWND;
    pub fn MessageBoxW(hwnd: HWND, text: *const u16, caption: *const u16, ty: u32) -> i32;
    pub fn SystemParametersInfoW(
        action: u32,
        param: u32,
        data: *mut RECT,
        win_ini: u32,
    ) -> i32;
    pub fn GetDpiForSystem() -> u32;
}

#[link(name = "gdi32")]
extern "system" {
    pub fn BitBlt(
        hdc: HDC,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        src: HDC,
        sx: i32,
        sy: i32,
        rop: u32,
    ) -> bool;
    pub fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> *mut c_void;
    pub fn CreateCompatibleDC(hdc: HDC) -> HDC;
    pub fn CreateFontW(
        height: i32,
        width: i32,
        esc: i32,
        orient: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike: u32,
        charset: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch: u32,
        face: *const u16,
    ) -> HFONT;
    pub fn CreatePen(style: i32, width: i32, color: COLORREF) -> *mut c_void;
    pub fn CreateSolidBrush(color: COLORREF) -> HBRUSH;
    pub fn DeleteDC(hdc: HDC) -> bool;
    pub fn DeleteObject(obj: *mut c_void) -> bool;
    pub fn Ellipse(hdc: HDC, l: i32, t: i32, r: i32, b: i32) -> bool;
    pub fn FillRect(hdc: HDC, rect: *const RECT, brush: HBRUSH) -> i32;
    pub fn GetStockObject(kind: i32) -> *mut c_void;
    pub fn GetTextExtentPoint32W(hdc: HDC, s: *const u16, len: i32, size: *mut SIZE) -> bool;
    pub fn GetTextMetricsW(hdc: HDC, tm: *mut TEXTMETRICW) -> bool;
    pub fn RoundRect(
        hdc: HDC,
        l: i32,
        t: i32,
        r: i32,
        b: i32,
        ew: i32,
        eh: i32,
    ) -> bool;
    pub fn SelectObject(hdc: HDC, obj: *mut c_void) -> *mut c_void;
    pub fn SetBkColor(hdc: HDC, color: COLORREF) -> COLORREF;
    pub fn SetBkMode(hdc: HDC, mode: i32) -> i32;
    pub fn SetTextColor(hdc: HDC, color: COLORREF) -> COLORREF;
    pub fn TextOutW(hdc: HDC, x: i32, y: i32, s: *const u16, len: i32) -> bool;
    pub fn StretchDIBits(
        hdc: HDC,
        x_dest: i32,
        y_dest: i32,
        w_dest: i32,
        h_dest: i32,
        x_src: i32,
        y_src: i32,
        w_src: i32,
        h_src: i32,
        bits: *const c_void,
        bmi: *const BITMAPINFOHEADER,
        usage: u32,
        rop: u32,
    ) -> i32;
}

/// `BITMAPINFOHEADER`（DIB 头）。`StretchDIBits` 只收这一个头，后面不跟调色板。
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct BITMAPINFOHEADER {
    pub bi_size: u32,
    pub bi_width: i32,
    pub bi_height: i32,
    pub bi_planes: u16,
    pub bi_bit_count: u16,
    pub bi_compression: u32,
    pub bi_size_image: u32,
    pub bi_x_pels_per_meter: i32,
    pub bi_y_pels_per_meter: i32,
    pub bi_clr_used: u32,
    pub bi_clr_important: u32,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SYSTEMTIME {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetLastError() -> u32;
    pub fn GetModuleHandleW(name: *const u16) -> HINSTANCE;
    pub fn GetTickCount() -> u32;
    #[allow(dead_code)] // 只在 release 的 attach_console_if_cli 里用到
    pub fn AttachConsole(process_id: u32) -> i32;
    #[allow(dead_code)]
    pub fn CreateFileW(
        name: *const u16,
        access: u32,
        share: u32,
        sec: *mut c_void,
        disp: u32,
        flags: u32,
        template: *mut c_void,
    ) -> *mut c_void;
    #[allow(dead_code)]
    pub fn GetStdHandle(kind: i32) -> *mut c_void;
    #[allow(dead_code)]
    pub fn SetStdHandle(kind: i32, handle: *mut c_void) -> i32;
    pub fn GetConsoleProcessList(list: *mut u32, count: u32) -> u32;
    pub fn GetConsoleWindow() -> HWND;
    pub fn GetUserDefaultUILanguage() -> u16;
    pub fn FileTimeToLocalFileTime(lp_file_time: *const u64, lp_local_file_time: *mut u64) -> i32;
    pub fn FileTimeToSystemTime(lp_file_time: *const u64, lp_system_time: *mut SYSTEMTIME) -> i32;
    pub fn MultiByteToWideChar(
        code_page: u32,
        flags: u32,
        bytes: *const u8,
        byte_count: i32,
        wide: *mut u16,
        wide_count: i32,
    ) -> i32;
    pub fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> HANDLE;
    pub fn SetInformationJobObject(
        job: HANDLE,
        class: u32,
        info: *const c_void,
        len: u32,
    ) -> i32;
    pub fn AssignProcessToJobObject(job: HANDLE, process: HANDLE) -> i32;
    pub fn OpenProcess(access: u32, inherit: i32, pid: u32) -> HANDLE;
    pub fn CloseHandle(h: HANDLE) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    pub fn DwmSetWindowAttribute(
        hwnd: HWND,
        attr: u32,
        value: *const c_void,
        size: u32,
    ) -> i32;
}
