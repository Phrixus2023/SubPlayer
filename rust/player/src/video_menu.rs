//! 画面上的鼠标轮询。
//!
//! 画面是 mpv 的原生子窗口（`WS_CHILD`），鼠标消息进不了 winit 的事件队列，
//! 所以左键单击（播放/暂停）和右键（弹设置卡片）都靠 `GetAsyncKeyState`
//! 跨帧判边沿——和双击进字幕编辑是同一套办法。
//!
//! 右键菜单本身已经并进设置卡片（`settings_float.rs`），这里只剩轮询。

#![allow(non_snake_case)]

use std::ffi::c_void;

type HWND = *mut c_void;

#[link(name = "user32")]
unsafe extern "system" {
    fn GetForegroundWindow() -> HWND;
    fn GetAsyncKeyState(vkey: i32) -> i16;
}

const VK_LBUTTON: i32 = 0x01;
const VK_RBUTTON: i32 = 0x02;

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

/// 左键单击的跨帧状态：按下位置与时刻，抬起时判断「算不算一次单击」。
#[derive(Debug, Default)]
pub struct LeftClick {
    down: bool,
    at: (i32, i32),
    since: Option<std::time::Instant>,
}

impl LeftClick {
    fn reset(&mut self) {
        self.down = false;
        self.since = None;
    }
}

/// 轮询左键单击：按下与抬起的位置差不超过 6px、按住不超过 350ms 才算。
///
/// 拖选字幕、拉窗口边框这类带位移的按压会被这里过滤掉，不会误触发暂停。
pub fn poll_left_click(owner: HWND, st: &mut LeftClick) -> Option<(i32, i32)> {
    if owner.is_null() {
        st.reset();
        return None;
    }
    unsafe {
        // 别的程序在前台时不动：否则在别处点一下也会切我们的播放状态
        if GetForegroundWindow() != owner {
            st.reset();
            return None;
        }
        let is_down = GetAsyncKeyState(VK_LBUTTON) < 0;
        if is_down && !st.down {
            st.since = crate::caption_edit::cursor_screen()
                .and_then(|s| crate::caption_edit::screen_to_client(owner, s))
                .map(|at| {
                    st.at = at;
                    std::time::Instant::now()
                });
        }
        let released = !is_down && st.down;
        st.down = is_down;
        if !released {
            return None;
        }
        let held = st.since.take()?;
        if held.elapsed() > std::time::Duration::from_millis(350) {
            return None;
        }
        let up = crate::caption_edit::screen_to_client(owner, crate::caption_edit::cursor_screen()?)?;
        if (up.0 - st.at.0).abs() > 6 || (up.1 - st.at.1).abs() > 6 {
            return None;
        }
        Some(up)
    }
}
