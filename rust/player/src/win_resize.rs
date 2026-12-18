//! 无边框窗口自己跟鼠标改大小：不走系统的 `SC_SIZE` 模态循环。
//!
//! 原先拖边交给 egui 的 `ViewportCommand::BeginResize`，winit 在 Windows 上
//! 走的是 `drag_resize_window` → 发一条 `WM_NCLBUTTONDOWN`（HTLEFT / HTBOTTOMRIGHT…）
//! 进系统的模态缩放循环：鼠标不松手就不返回，主事件循环整段停摆。
//! 边框在变，里面的画面（OpenGL 交换缓冲、mpv 子窗口）却停在旧尺寸，
//! 新露出来的那一圈就是黑的；松手之后才一次性重画、跳到位。
//!
//! 这里改成每帧自己算：按下拖边区时记下鼠标起点和窗口矩形，之后每一帧
//! 读一次全局鼠标位置，用 `SetWindowPos` 把窗口摆到鼠标该在的位置。
//! `SetWindowPos` 同步发 `WM_SIZE`，但主循环照常往下跑、同一帧就按新尺寸
//! 重新排版并出帧，窗口真正跟着鼠标走，也就没有黑边可露。
//!
//! 全程按「可见窗口」= 客户区的屏幕矩形来算，外框（可能有不可见的缩放边）
//! 和客户区之间的差值在按下那一刻量一次，之后原样带着走——这样拖的是
//! 肉眼看到的那条边，和鼠标严格 1:1。

#![cfg(windows)]

use crate::win32::*;
use crate::win_util::{mouse_buttons, POINT, RECT};
use std::cell::{Cell, RefCell};

/// SetWindowPos 标志：不改 Z 序、不激活、不惊动 owner。
const SWP_NOZORDER: u32 = 0x0004;
const SWP_NOACTIVATE: u32 = 0x0010;
const SWP_NOOWNERZORDER: u32 = 0x0200;

/// 拖的是哪条边 / 哪个角。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dir {
    North,
    South,
    East,
    West,
    NorthEast,
    NorthWest,
    SouthEast,
    SouthWest,
}

impl Dir {
    /// (左, 右, 上, 下) 四条边里哪几条跟着鼠标走。
    fn sides(self) -> (bool, bool, bool, bool) {
        match self {
            Dir::North => (false, false, true, false),
            Dir::South => (false, false, false, true),
            Dir::East => (false, true, false, false),
            Dir::West => (true, false, false, false),
            Dir::NorthEast => (false, true, true, false),
            Dir::NorthWest => (true, false, true, false),
            Dir::SouthEast => (false, true, false, true),
            Dir::SouthWest => (true, false, false, true),
        }
    }
}

/// 一次拖边会话（按下那一刻定格）。
#[derive(Clone, Copy)]
struct Session {
    dir: Dir,
    /// 按下时的鼠标屏幕坐标
    cursor0: POINT,
    /// 按下时客户区的屏幕矩形
    client0: RECT,
    /// 外框比客户区多出来的边：(左, 上, 右, 下)，物理像素
    frame: (i32, i32, i32, i32),
    /// 客户区最小尺寸（物理像素）
    min: (i32, i32),
    /// 上一次真正下发的客户区矩形，没变就不再 SetWindowPos
    applied: RECT,
}

thread_local! {
    static HWND: Cell<isize> = const { Cell::new(0) };
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    /// 上一帧左键是否按着：用来抓「刚按下」那一瞬间
    static PREV_DOWN: Cell<bool> = const { Cell::new(false) };
}

/// GetAncestor 的 GA_ROOT：从子窗口一路找到顶层窗口
const GA_ROOT: u32 = 2;

/// 主窗口建好后登记 HWND；之后拖边会话靠它定位窗口。
pub fn attach(hwnd: isize) {
    HWND.with(|h| h.set(hwnd));
}

/// 客户区此刻在屏幕上的矩形（物理像素）。
fn client_rect_screen(hwnd: HWND) -> Option<RECT> {
    unsafe {
        let mut cr = RECT::default();
        if !GetClientRect(hwnd, &mut cr) {
            return None;
        }
        let mut origin = POINT::default();
        if !ClientToScreen(hwnd, &mut origin) {
            return None;
        }
        Some(RECT {
            left: origin.x,
            top: origin.y,
            right: origin.x + (cr.right - cr.left),
            bottom: origin.y + (cr.bottom - cr.top),
        })
    }
}

/// 按下拖边区时调用（egui 的拖边区收到 `drag_started` 时走这条）：
/// 记下起点、窗口位置和最小尺寸，开始跟鼠标。
///
/// `min_inner` 是客户区最小尺寸（物理像素），和 `MinInnerSize` 用的是同一个
/// 下限（由 ui.rs 按右侧栏开没开动态下发）。
pub fn begin(dir: Dir, min_inner: (f32, f32)) {
    // 全局兜底（poll_press）已经起了会话就别重开，免得把起点冲掉
    if SESSION.with(|s| s.borrow().is_some()) {
        return;
    }
    let hwnd = HWND.with(|h| h.get()) as HWND;
    if hwnd.is_null() {
        return;
    }
    let mut cursor = POINT::default();
    unsafe {
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
    }
    begin_at(hwnd, dir, cursor, min_inner);
}

/// 以「此刻的鼠标位置 + 窗口矩形」起一次拖边会话。
fn begin_at(hwnd: HWND, dir: Dir, cursor: POINT, min_inner: (f32, f32)) {
    let mut outer = RECT::default();
    unsafe {
        if GetWindowRect(hwnd, &mut outer) == 0 {
            return;
        }
    }
    let Some(client) = client_rect_screen(hwnd) else {
        return;
    };
    let frame = (
        client.left - outer.left,
        client.top - outer.top,
        outer.right - client.right,
        outer.bottom - client.bottom,
    );
    let min = (
        (min_inner.0.ceil() as i32).max(1),
        (min_inner.1.ceil() as i32).max(1),
    );
    SESSION.with(|s| {
        *s.borrow_mut() = Some(Session {
            dir,
            cursor0: cursor,
            client0: client,
            frame,
            min,
            applied: client,
        });
    });
}

/// 每帧调一次（排在 `tick` 之前）：左键「刚按下」的那一刻，如果指针落在
/// 窗口四周 4 点的拖边带里，就自己起一次拖边会话。
///
/// 为什么不能只靠 egui 的 `window_resize_edges`：mpv 的画面是独立的子
/// HWND，压在中央画面区上面，鼠标在它上面的按下不会传进 winit / egui——
/// 视频铺满宽度时，左、右两边中段就按不动。这里用全局键状态 + 窗口命中
/// 测试直接判，不依赖消息落到谁头上。
///
/// 只在「按下的正是我们主窗口（或它的子窗口）」时才算数：别的窗口盖在
/// 上面时鼠标就算几何上落在我们的边带里，也不该动我们的窗口。
pub fn poll_press(min_inner: (f32, f32), ppp: f32, enabled: bool) {
    let down = mouse_buttons().0;
    let was = PREV_DOWN.with(|p| p.replace(down));
    // 全屏 / 最大化时只记账不动作，免得退出那一下拿着旧的「按下」当新按下
    if !enabled || !down || was {
        return;
    }
    if SESSION.with(|s| s.borrow().is_some()) {
        return;
    }
    let hwnd = HWND.with(|h| h.get()) as HWND;
    if hwnd.is_null() {
        return;
    }
    let mut cursor = POINT::default();
    unsafe {
        if GetCursorPos(&mut cursor) == 0 {
            return;
        }
    }
    unsafe {
        let hit = WindowFromPoint(cursor);
        if hit.is_null() || GetAncestor(hit, GA_ROOT) != hwnd {
            return;
        }
    }
    let Some(client) = client_rect_screen(hwnd) else {
        return;
    };
    let w = client.right - client.left;
    let h = client.bottom - client.top;
    if w <= 0 || h <= 0 {
        return;
    }
    let x = cursor.x - client.left;
    let y = cursor.y - client.top;
    // 拖边带 4 点，换成物理像素；下限 3px 免得低 DPI 下太细
    let band = ((4.0 * ppp).round() as i32).max(3);
    let left = x <= band;
    let right = x >= w - band;
    let top = y <= band;
    let bottom = y >= h - band;
    let dir = match (left, right, top, bottom) {
        (true, _, true, _) => Dir::NorthWest,
        (true, _, _, true) => Dir::SouthWest,
        (_, true, true, _) => Dir::NorthEast,
        (_, true, _, true) => Dir::SouthEast,
        (true, _, _, _) => Dir::West,
        (_, true, _, _) => Dir::East,
        (_, _, true, _) => Dir::North,
        (_, _, _, true) => Dir::South,
        _ => return,
    };
    begin_at(hwnd, dir, cursor, min_inner);
}

/// 这一帧窗口该在的客户区矩形：按鼠标位移挪对应边，再兜住最小尺寸。
fn target_rect(s: &Session, cursor: POINT) -> RECT {
    let dx = cursor.x - s.cursor0.x;
    let dy = cursor.y - s.cursor0.y;
    let (left, right, top, bottom) = s.dir.sides();
    let mut r = s.client0;
    if left {
        r.left += dx;
    }
    if right {
        r.right += dx;
    }
    if top {
        r.top += dy;
    }
    if bottom {
        r.bottom += dy;
    }
    // 缩到下限就钉住：拖左边/上边时钉的是右边/下边，窗口不会跟着飘
    if r.right - r.left < s.min.0 {
        if left {
            r.left = r.right - s.min.0;
        } else {
            r.right = r.left + s.min.0;
        }
    }
    if r.bottom - r.top < s.min.1 {
        if top {
            r.top = r.bottom - s.min.1;
        } else {
            r.bottom = r.top + s.min.1;
        }
    }
    r
}

/// 主循环每帧调一次：按当前鼠标位置摆窗口。
///
/// 返回 true 表示这一帧真的动过窗口（尺寸或位置变了），调用方要同步
/// 客户区尺寸相关的状态；拖边进行中但鼠标没动时返回 false。
pub fn tick() -> bool {
    SESSION.with(|cell| {
        let Some(s) = *cell.borrow() else {
            return false;
        };
        // 左键松开 = 这次拖边结束（全局键状态，指针滑出窗口也照样判得准）
        if !mouse_buttons().0 {
            *cell.borrow_mut() = None;
            return false;
        }
        let hwnd = HWND.with(|h| h.get()) as HWND;
        if hwnd.is_null() {
            *cell.borrow_mut() = None;
            return false;
        }
        let mut cursor = POINT::default();
        unsafe {
            if GetCursorPos(&mut cursor) == 0 {
                return false;
            }
        }
        let next = target_rect(&s, cursor);
        if next == s.applied {
            return false;
        }
        let (fl, ft, fr, fb) = s.frame;
        let outer_w = (next.right - next.left) + fl + fr;
        let outer_h = (next.bottom - next.top) + ft + fb;
        unsafe {
            SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                next.left - fl,
                next.top - ft,
                outer_w.max(1),
                outer_h.max(1),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
        }
        if let Some(s) = cell.borrow_mut().as_mut() {
            s.applied = next;
        }
        true
    })
}

/// 正在拖哪条边（没在拖就是 None）。拖边期间 UI 靠它一直挂着缩放光标。
pub fn active_dir() -> Option<Dir> {
    SESSION.with(|s| s.borrow().as_ref().map(|x| x.dir))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(dir: Dir, client0: RECT, min: (i32, i32)) -> Session {
        Session {
            dir,
            cursor0: POINT { x: 100, y: 100 },
            client0,
            frame: (0, 0, 0, 0),
            min,
            applied: client0,
        }
    }

    fn base() -> RECT {
        RECT { left: 100, top: 100, right: 500, bottom: 400 }
    }

    #[test]
    fn east_edge_follows_cursor_x_only() {
        let s = session(Dir::East, base(), (200, 100));
        let r = target_rect(&s, POINT { x: 160, y: 130 });
        assert_eq!(r, RECT { left: 100, top: 100, right: 560, bottom: 400 });
    }

    #[test]
    fn north_west_moves_origin_and_keeps_far_corner() {
        let s = session(Dir::NorthWest, base(), (200, 100));
        let r = target_rect(&s, POINT { x: 80, y: 70 });
        assert_eq!(r, RECT { left: 80, top: 70, right: 500, bottom: 400 });
    }

    #[test]
    fn min_size_clamps_towards_anchor_edge() {
        // 从右边往左拖过头：右边钉在 left + min
        let s = session(Dir::East, base(), (200, 100));
        let r = target_rect(&s, POINT { x: -500, y: 100 });
        assert_eq!(r, RECT { left: 100, top: 100, right: 300, bottom: 400 });

        // 从左边往右拖过头：左边钉在 right - min
        let s = session(Dir::West, base(), (200, 100));
        let r = target_rect(&s, POINT { x: 900, y: 100 });
        assert_eq!(r, RECT { left: 300, top: 100, right: 500, bottom: 400 });

        // 从下边往上拖过头：下边钉在 top + min_h
        let s = session(Dir::South, base(), (200, 100));
        let r = target_rect(&s, POINT { x: 100, y: -900 });
        assert_eq!(r, RECT { left: 100, top: 100, right: 500, bottom: 200 });
    }

    #[test]
    fn no_movement_keeps_rect() {
        let s = session(Dir::SouthEast, base(), (200, 100));
        let r = target_rect(&s, POINT { x: 100, y: 100 });
        assert_eq!(r, base());
    }
}
