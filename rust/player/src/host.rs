//! Win32 子窗口容器：给 mpv 的画面当"画布"，让 egui 的 UI 能和它共存于同一个窗口。
//!
//! 为什么不直接用 mpv 的 `wid` 挂到主窗口：
//! `wid` 会让 mpv 在主窗口里自建一个铺满整个客户区的子窗口，
//! 这样 egui 画的控制栏会被 mpv 的窗口整个盖住，什么都点不到。
//!
//! 这里的做法是**自己**建一个 WS_CHILD 容器窗口，把容器句柄交给 mpv 当 wid，
//! mpv 就会在容器里再画它的画面。然后我们按 egui 算出来的视频区
//! 移动/缩放这个容器，画面区归 mpv，其余地方归 egui。
//!
//! 全部手写 FFI（不引 windows crate）：只用到 4 个 Win32 函数。

#![allow(non_snake_case)]

use std::ffi::c_void;

type HWND = *mut c_void;
type HINSTANCE = *mut c_void;
type HBRUSH = *mut c_void;
type HCURSOR = *mut c_void;
type WPARAM = usize;
type LPARAM = isize;
type LRESULT = isize;

const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_CLIPCHILDREN: u32 = 0x0200_0000;
const WS_CLIPSIBLINGS: u32 = 0x0400_0000;

const WM_DESTROY: u32 = 0x0002;
const WM_NCCREATE: u32 = 0x0081;
/// 键盘消息：转给主窗口，见 wndproc 里的注释
const WM_KEYDOWN: u32 = 0x0100;
const WM_KEYUP: u32 = 0x0101;
const WM_SYSKEYDOWN: u32 = 0x0104;
const WM_SYSKEYUP: u32 = 0x0105;
/// 光标要来了：DefWindowProc 默认会把类光标塞上去
const WM_SETCURSOR: u32 = 0x0020;
/// 客户区（WM_SETCURSOR 的 lparam 低 16 位）
const HTCLIENT: u32 = 1;
/// 标准箭头光标（MAKEINTRESOURCE(32512)）
const IDC_ARROW: u32 = 32512;

const SW_HIDE: i32 = 0;
/// 显示但不激活：别每帧把键盘焦点从 egui 那儿抢回来
const SW_SHOWNA: i32 = 8;

/// 窗口过程：只处理销毁消息，其余交回 DefWindowProc
extern "system" fn container_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match msg {
            WM_NCCREATE => {
                // CREATESTRUCT 的第一个字段是 lpCreateParams
                let cs = lparam as *mut CREATESTRUCTW;
                if !cs.is_null() {
                    (*cs).lpCreateParams = hwnd;
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_DESTROY => {
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            // 画面窗口在自己的光标上从来不需要别的形状：鼠标从字幕表那条
            // 「双箭头」拖边滑进画面时，必须马上恢复箭头。否则 egui 那边还在
            // 认为指针停在拖边上（子窗口把鼠标消息吞了，它收不到移动事件），
            // 光标就一直挂着双箭头。这里直接钉死箭头，最省事也最可靠。
            WM_SETCURSOR => {
                // lparam 低 16 位是命中测试码
                if (lparam as u32) & 0xFFFF == HTCLIENT {
                    SetCursor(LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16));
                    1
                } else {
                    DefWindowProcW(hwnd, msg, wparam, lparam)
                }
            }
            // 键盘消息原样转给主窗口。画面是个子窗口，焦点落在它上面时
            // 消息不进主窗口的 wndproc，winit 就收不到——表现就是全屏里
            // 按 F / Esc 没反应（全屏时界面按钮又都藏起来了，人只能干着急）。
            // mpv 本身不靠这个窗口收键（快捷键走 input section），转发不会抢它什么。
            WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP => {
                let parent = GetParent(hwnd);
                if !parent.is_null() {
                    PostMessageW(parent, msg, wparam, lparam);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

#[link(name = "user32")]
extern "system" {
    fn DefWindowProcW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT;
    fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
    fn CreateWindowExW(
        dwExStyle: u32,
        lpClassName: *const u16,
        lpWindowName: *const u16,
        dwStyle: u32,
        x: i32,
        y: i32,
        nWidth: i32,
        nHeight: i32,
        hWndParent: HWND,
        hMenu: *mut c_void,
        hInstance: HINSTANCE,
        lpParam: *const c_void,
    ) -> HWND;
    fn SetWindowPos(
        hwnd: HWND,
        hwndInsertAfter: HWND,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        uFlags: u32,
    ) -> bool;
    fn DestroyWindow(hwnd: HWND) -> bool;
    fn ShowWindow(hwnd: HWND, nCmdShow: i32) -> i32;
    fn GetModuleHandleW(lpModuleName: *const u16) -> HINSTANCE;
    fn LoadCursorW(hinstance: HINSTANCE, name: *const u16) -> HCURSOR;
    fn SetCursor(cursor: HCURSOR) -> HCURSOR;
    fn GetParent(hwnd: HWND) -> HWND;
    fn PostMessageW(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> bool;
}
#[repr(C)]
#[derive(Clone, Copy)]
struct CREATESTRUCTW {
    lpCreateParams: HWND,
    hInstance: HINSTANCE,
    hMenu: *mut c_void,
    hwndParent: HWND,
    cy: i32,
    cx: i32,
    y: i32,
    x: i32,
    style: u32,
    lpszName: *const u16,
    lpszClass: *const u16,
    dwExStyle: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct WNDCLASSEXW {
    cbSize: u32,
    style: u32,
    lpfnWndProc: Option<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT>,
    cbClsExtra: i32,
    cbWndExtra: i32,
    hInstance: HINSTANCE,
    hIcon: HINSTANCE,
    hCursor: HCURSOR,
    hbrBackground: HBRUSH,
    lpszMenuName: *const u16,
    lpszClassName: *const u16,
    hIconSm: HINSTANCE,
}

/// 一个 Win32 子窗口容器。Drop 时自动销毁。
pub struct VideoHost {
    hwnd: HWND,
    visible: bool,
}

/// 容器在父窗口客户区里的位置和大小（物理像素）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl VideoHost {
    /// 在 `parent` 下面建一个容器窗口。
    pub fn new(parent: HWND) -> Option<VideoHost> {
        unsafe {
            let hinstance = GetModuleHandleW(std::ptr::null());

            // 类名注册一次就够：同名重复注册会失败，忽略即可
            let class_name: Vec<u16> = "SubPlayerVideoHost\0".encode_utf16().collect();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(container_wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinstance,
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW as *const u16),
                // 背景刷 null = 不擦背景，省一次重绘
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: class_name.as_ptr(),
                hIconSm: std::ptr::null_mut(),
            };
            RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                std::ptr::null(),
                WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN | WS_CLIPSIBLINGS,
                0,
                0,
                16,
                16,
                parent,
                std::ptr::null_mut(),
                hinstance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            Some(VideoHost { hwnd, visible: true })
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    /// 移动/缩放到父窗口客户区里的指定位置（物理像素）
    pub fn set_rect(&self, r: HostRect) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                std::ptr::null_mut(),
                r.x,
                r.y,
                r.w,
                r.h,
                0x0004 | 0x0010, // NOZORDER | NOACTIVATE
            );
        }
    }

    /// 显示 / 隐藏容器。
    ///
    /// 纯音频时用得上：mpv 在这个子窗口里画不出任何东西，但它照样盖着
    /// 主窗口的一块——egui 想让字幕占那块地方，就得把它藏起来。
    /// 显示用 SW_SHOWNA（不激活），免得每帧把焦点抢回来。
    pub fn show(&mut self, visible: bool) {
        if self.visible == visible {
            return;
        }
        unsafe {
            ShowWindow(self.hwnd, if visible { SW_SHOWNA } else { SW_HIDE });
        }
        self.visible = visible;
    }
}

impl Drop for VideoHost {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
