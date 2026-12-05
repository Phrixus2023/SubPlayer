//! 画面上的右键菜单。
//!
//! 为什么不用 egui 的弹层：画面是 mpv 的原生子窗口，egui 画的一切都落在父窗口
//! 的绘制结果里，被子窗口整块盖住（底栏那个倍速下拉就是这么废掉的）。
//! 这里改用系统菜单 `TrackPopupMenu`——它是真正的窗口，能盖住画面；
//! 键盘上下、回车、Esc、点外面关闭、多显示器 DPI 全由 Windows 负责，
//! 我们只负责填项目、认返回值。
//!
//! 触发靠主线程轮询右键（`GetAsyncKeyState`），和双击进编辑是同一套办法：
//! 鼠标消息进了 mpv 的子窗口，winit 根本收不到，只能自己看键状态。

#![allow(non_snake_case)]

use std::ffi::c_void;

type HWND = *mut c_void;
type HMENU = *mut c_void;
type BOOL = i32;
type UINT = u32;

const MF_STRING: UINT = 0x0000;
const MF_SEPARATOR: UINT = 0x0800;
const MF_GRAYED: UINT = 0x0001;

const TPM_RIGHTBUTTON: UINT = 0x0002;
const TPM_NONOTIFY: UINT = 0x0080;
const TPM_RETURNCMD: UINT = 0x0100;

const VK_RBUTTON: i32 = 0x02;
const WM_NULL: UINT = 0x0000;

#[link(name = "user32")]
extern "system" {
    fn CreatePopupMenu() -> HMENU;
    fn AppendMenuW(h: HMENU, flags: UINT, id: usize, text: *const u16) -> BOOL;
    fn DestroyMenu(h: HMENU) -> BOOL;
    fn TrackPopupMenu(
        h: HMENU,
        flags: UINT,
        x: i32,
        y: i32,
        reserved: i32,
        wnd: HWND,
        rect: *const c_void,
    ) -> BOOL;
    fn SetForegroundWindow(h: HWND) -> BOOL;
    fn GetForegroundWindow() -> HWND;
    fn PostMessageW(h: HWND, msg: UINT, w: usize, l: isize) -> BOOL;
    fn GetAsyncKeyState(vk: i32) -> i16;
}

/// 菜单项编号。改这里的数字要同时改 `action_for`，所以两边挨着写。
const ID_OPEN_LIVE: u32 = 1;
const ID_STOP_LIVE: u32 = 2;
const ID_TOGGLE_PLAY: u32 = 3;
const ID_TOGGLE_FULLSCREEN: u32 = 4;
const ID_OPEN_FILE: u32 = 5;

/// 用户选了哪一项
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuAction {
    OpenLive,
    StopLive,
    TogglePlay,
    ToggleFullscreen,
    OpenFile,
}

/// 菜单项编号 → 动作。0（用户点外面关掉）和未知编号都返回 None。
pub fn action_for(id: u32) -> Option<MenuAction> {
    match id {
        ID_OPEN_LIVE => Some(MenuAction::OpenLive),
        ID_STOP_LIVE => Some(MenuAction::StopLive),
        ID_TOGGLE_PLAY => Some(MenuAction::TogglePlay),
        ID_TOGGLE_FULLSCREEN => Some(MenuAction::ToggleFullscreen),
        ID_OPEN_FILE => Some(MenuAction::OpenFile),
        _ => None,
    }
}

/// 画菜单时的播放器状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MenuModel {
    /// 有媒体在播（本地文件或直播）
    pub playing: bool,
    pub paused: bool,
    /// 正在看直播
    pub live: bool,
}

/// 菜单里的一项
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub id: u32,
    pub label: &'static str,
    pub enabled: bool,
    /// 这一项前面画一条分隔线
    pub sep_before: bool,
}

/// 按当前状态列出菜单项。
///
/// 拆成纯函数是为了能单测：Windows 的菜单只有真跑起来才看得见，
/// 但「什么时候该灰、文案是暂停还是播放」这些逻辑必须能断言。
pub fn entries(m: MenuModel) -> Vec<Entry> {
    vec![
        Entry {
            id: ID_OPEN_LIVE,
            label: "观看直播…",
            enabled: true,
            sep_before: false,
        },
        Entry {
            id: ID_STOP_LIVE,
            label: "停止直播",
            enabled: m.live,
            sep_before: false,
        },
        Entry {
            id: ID_TOGGLE_PLAY,
            // 没在播的时候写「播放」比「暂停」合理：一项点不动的「暂停」很怪
            label: if m.paused || !m.playing { "播放" } else { "暂停" },
            enabled: m.playing,
            sep_before: true,
        },
        Entry {
            id: ID_TOGGLE_FULLSCREEN,
            label: "全屏",
            enabled: true,
            sep_before: false,
        },
        Entry {
            id: ID_OPEN_FILE,
            label: "打开文件…",
            enabled: true,
            sep_before: true,
        },
    ]
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在屏幕坐标 `at` 处弹菜单，返回用户选的项（点外面关掉返回 None）。
///
/// 这是阻塞调用：菜单开着的时候我们的主循环停在这里，视频照常播（mpv 在自己的
/// 线程上）。和「新建转录…」用的文件对话框是同一类东西，那个也一直没事。
pub fn show(owner: HWND, at: (i32, i32), m: MenuModel) -> Option<MenuAction> {
    if owner.is_null() {
        return None;
    }
    unsafe {
        let h = CreatePopupMenu();
        if h.is_null() {
            return None;
        }
        for it in entries(m) {
            if it.sep_before {
                let _ = AppendMenuW(h, MF_SEPARATOR, 0, std::ptr::null());
            }
            let flags = MF_STRING | if it.enabled { 0 } else { MF_GRAYED };
            let text = wide(it.label);
            let _ = AppendMenuW(h, flags, it.id as usize, text.as_ptr());
        }
        // 不先抢前台的话，菜单不会在点别处时自动关掉（Win32 老毛病）
        let _ = SetForegroundWindow(owner);
        let picked = TrackPopupMenu(
            h,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            at.0,
            at.1,
            0,
            owner,
            std::ptr::null(),
        );
        let _ = DestroyMenu(h);
        // 文档要求配套的一次空消息，否则菜单可能「粘」在屏幕上
        let _ = PostMessageW(owner, WM_NULL, 0, 0);
        action_for(picked as u32)
    }
}

/// 轮询右键：这一帧刚按下就返回客户区坐标（`down` 由调用方跨帧保存）。
///
/// 低位是「上次调用之后按下过」，所以两次轮询之间完成的一下轻点也不会漏。
pub fn poll_right_click(owner: HWND, down: &mut bool) -> Option<(i32, i32)> {
    if owner.is_null() {
        return None;
    }
    unsafe {
        // 只有自己的窗口在前台才管：否则在别的程序里点右键也会弹我们的菜单
        if GetForegroundWindow() != owner {
            *down = false;
            return None;
        }
        let state = GetAsyncKeyState(VK_RBUTTON);
        let is_down = state < 0;
        let pressed_since = (state as u16) & 0x0001 != 0;
        let edge = pressed_since || (is_down && !*down);
        *down = is_down;
        if !edge {
            return None;
        }
        let screen = crate::caption_edit::cursor_screen()?;
        crate::caption_edit::screen_to_client(owner, screen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_offers_live_first() {
        let e = entries(MenuModel::default());
        assert_eq!(e[0].label, "观看直播…");
        assert!(e[0].enabled, "没在播也要能点开直播");
    }

    #[test]
    fn stop_live_only_when_live() {
        let off = entries(MenuModel::default());
        let stop = off.iter().find(|e| e.id == ID_STOP_LIVE).unwrap();
        assert!(!stop.enabled, "没看直播时「停止直播」应该灰掉");

        let on = entries(MenuModel {
            playing: true,
            paused: false,
            live: true,
        });
        let stop = on.iter().find(|e| e.id == ID_STOP_LIVE).unwrap();
        assert!(stop.enabled);
    }

    #[test]
    fn play_item_follows_pause_state_and_needs_media() {
        // 没媒体：暂停/播放灰掉
        let empty = entries(MenuModel::default());
        let play = empty.iter().find(|e| e.id == ID_TOGGLE_PLAY).unwrap();
        assert!(!play.enabled && play.label == "播放");

        let playing = entries(MenuModel {
            playing: true,
            paused: false,
            live: false,
        });
        let pause = playing.iter().find(|e| e.id == ID_TOGGLE_PLAY).unwrap();
        assert!(pause.enabled && pause.label == "暂停");

        let paused = entries(MenuModel {
            playing: true,
            paused: true,
            live: false,
        });
        let play = paused.iter().find(|e| e.id == ID_TOGGLE_PLAY).unwrap();
        assert!(play.enabled && play.label == "播放");
    }

    #[test]
    fn group_separators_are_where_they_should_be() {
        let e = entries(MenuModel::default());
        // 第一项头顶不该有横线
        assert!(!e[0].sep_before);
        // 播放和打开文件各自起一组
        assert!(e.iter().find(|x| x.id == ID_TOGGLE_PLAY).unwrap().sep_before);
        assert!(e.iter().find(|x| x.id == ID_OPEN_FILE).unwrap().sep_before);
    }

    #[test]
    fn ids_map_back_to_actions() {
        assert_eq!(action_for(1), Some(MenuAction::OpenLive));
        assert_eq!(action_for(2), Some(MenuAction::StopLive));
        assert_eq!(action_for(5), Some(MenuAction::OpenFile));
        // 点外面关掉时返回 0
        assert_eq!(action_for(0), None);
        assert_eq!(action_for(99), None);
    }

    #[test]
    fn ids_are_unique() {
        let e = entries(MenuModel::default());
        let mut ids: Vec<u32> = e.iter().map(|x| x.id).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), e.len(), "菜单项编号重复会让点击映射错位");
    }
}
