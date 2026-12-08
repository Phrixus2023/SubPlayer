//! 播放队列及其当前项索引。
//!
//! 这里只维护列表和选中位置，不碰 mpv，也不碰磁盘文件。
//! 因而删除、排序都可以单独测试；尤其要保证删除当前项前面的条目时，
//! `current` 仍指向正在播放的那一项，而不是错位到下一首。

use std::path::PathBuf;

/// 列表里的一项：媒体 + 可选的外挂字幕。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub media: PathBuf,
    pub subtitle: Option<PathBuf>,
}

impl Item {
    pub fn new(media: PathBuf, subtitle: Option<PathBuf>) -> Self {
        Self { media, subtitle }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Playlist {
    items: Vec<Item>,
    /// 当前播放项；`None` 表示当前媒体是直接打开的、已从列表移除，或工作台任务。
    current: Option<usize>,
}

impl Playlist {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[Item] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn current(&self) -> Option<usize> {
        self.current
    }

    #[cfg(test)]
    pub fn current_item(&self) -> Option<&Item> {
        self.current.and_then(|i| self.items.get(i))
    }

    pub fn set_current(&mut self, index: usize) -> bool {
        if index < self.items.len() {
            self.current = Some(index);
            true
        } else {
            false
        }
    }

    /// 异步切换完成后按媒体身份恢复高亮。等待保存期间列表可能已增删或移动，
    /// 因此不能继续使用排队时的裸下标。目标已删除时清除高亮，不猜测相邻项。
    pub fn set_current_item(&mut self, target: &Item) -> bool {
        if let Some(index) = self.items.iter().position(|item| item == target) {
            self.current = Some(index);
            true
        } else {
            self.current = None;
            false
        }
    }

    /// 当前媒体不在队列里（直接打开文件、切到工作台、当前项被移除）。
    pub fn clear_current(&mut self) {
        self.current = None;
    }

    pub fn push(&mut self, item: Item) -> usize {
        let index = self.items.len();
        self.items.push(item);
        index
    }

    /// 删除一项。返回 `Some(was_current)`；索引无效返回 `None`。
    ///
    /// 删除当前项后把 current 置空，但**不自动停止播放**：
    /// 界面可以继续显示正在播放的媒体，只是不再有列表高亮。
    pub fn remove(&mut self, index: usize) -> Option<bool> {
        if index >= self.items.len() {
            return None;
        }
        self.items.remove(index);
        let was_current = self.current == Some(index);
        self.current = match self.current {
            Some(cur) if cur == index => None,
            Some(cur) if cur > index => Some(cur - 1),
            other => other,
        };
        Some(was_current)
    }

    /// 把 from 移到 to（绝对目标下标，会钳到合法范围）。
    /// 返回实际的新下标；`from` 越界时返回 None。
    /// 已经在目标位置时不做数组改动，但仍返回 `Some(from)`。
    pub fn move_to(&mut self, from: usize, to: usize) -> Option<usize> {
        if from >= self.items.len() {
            return None;
        }
        if self.items.len() < 2 {
            return Some(from);
        }
        let to = to.min(self.items.len() - 1);
        if from == to {
            return Some(from);
        }
        let item = self.items.remove(from);
        self.items.insert(to, item);

        self.current = match self.current {
            Some(cur) if cur == from => Some(to),
            Some(cur) if from < cur && to >= cur => Some(cur - 1),
            Some(cur) if from > cur && to <= cur => Some(cur + 1),
            other => other,
        };
        Some(to)
    }

    /// 相对移动：direction < 0 上移，> 0 下移；到边界就停住。
    pub fn move_by(&mut self, from: usize, direction: i32) -> Option<usize> {
        if direction == 0 {
            return None;
        }
        let to = if direction > 0 {
            from.saturating_add(direction as usize)
        } else {
            from.saturating_sub(direction.unsigned_abs() as usize)
        };
        self.move_to(from, to)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(n: usize) -> Playlist {
        let mut p = Playlist::new();
        for i in 0..n {
            p.push(Item::new(PathBuf::from(format!("{i}.mp4")), None));
        }
        p
    }

    #[test]
    fn remove_before_current_shifts_index() {
        let mut p = list(4);
        p.set_current(2);
        assert_eq!(p.remove(0), Some(false));
        assert_eq!(p.current(), Some(1));
        assert_eq!(p.current_item().unwrap().media, PathBuf::from("2.mp4"));
    }

    #[test]
    fn remove_after_current_keeps_index() {
        let mut p = list(4);
        p.set_current(1);
        assert_eq!(p.remove(3), Some(false));
        assert_eq!(p.current(), Some(1));
        assert_eq!(p.current_item().unwrap().media, PathBuf::from("1.mp4"));
    }

    #[test]
    fn removing_current_clears_highlight_but_keeps_other_items() {
        let mut p = list(3);
        p.set_current(1);
        assert_eq!(p.remove(1), Some(true));
        assert_eq!(p.current(), None);
        assert_eq!(p.len(), 2);
        assert_eq!(p.items()[0].media, PathBuf::from("0.mp4"));
        assert_eq!(p.items()[1].media, PathBuf::from("2.mp4"));
        assert_eq!(p.remove(99), None);
    }

    #[test]
    fn async_selection_follows_item_identity_after_reorder_and_removal() {
        let mut p = list(4);
        let target = p.items()[2].clone();
        // 模拟 pending 保存期间把目标前移；旧下标 2 现在指向另一项。
        p.move_to(2, 0);
        assert!(p.set_current_item(&target));
        assert_eq!(p.current(), Some(0));
        assert_eq!(p.current_item(), Some(&target));

        // 删除目标前面的项后仍按同一项重新定位。
        p.remove(1);
        assert!(p.set_current_item(&target));
        assert_eq!(p.current_item(), Some(&target));

        // 目标在等待期间被删除：不能把高亮落到相邻媒体。
        p.remove(p.items().iter().position(|i| i == &target).unwrap());
        assert!(!p.set_current_item(&target));
        assert_eq!(p.current(), None);
        assert_eq!(p.current_item(), None);
        let remaining = p.items()[0].clone();
        assert!(p.set_current_item(&remaining));
        assert_eq!(p.current_item(), Some(&remaining));
    }

    #[test]
    fn moving_current_follows_it() {
        let mut p = list(3);
        p.set_current(0);
        assert_eq!(p.move_by(0, 1), Some(1));
        assert_eq!(p.current(), Some(1));
        assert_eq!(p.current_item().unwrap().media, PathBuf::from("0.mp4"));
        assert_eq!(p.move_by(1, -1), Some(0));
        assert_eq!(p.current(), Some(0));
    }

    #[test]
    fn moving_other_item_across_current_keeps_current_identity() {
        // 当前是 B（index 1），把 A 移到末尾后 B 变成 index 0。
        let mut p = list(3);
        p.set_current(1);
        p.move_to(0, 2);
        assert_eq!(p.current(), Some(0));
        assert_eq!(p.current_item().unwrap().media, PathBuf::from("1.mp4"));

        // 恢复初始顺序后，把 C 移到最前；当前 B 从 1 变成 2。
        let mut p = list(3);
        p.set_current(1);
        p.move_to(2, 0);
        assert_eq!(p.current(), Some(2));
        assert_eq!(p.current_item().unwrap().media, PathBuf::from("1.mp4"));
    }

    #[test]
    fn move_is_clamped_and_invalid_indices_fail() {
        let mut p = list(3);
        p.set_current(1);
        assert_eq!(p.move_by(2, 1), Some(2), "已经在底部时位置不变");
        assert_eq!(p.move_by(0, -1), Some(0), "已经在顶部时位置不变");
        assert_eq!(p.move_to(1, 99), Some(2));
        assert_eq!(p.move_to(99, 0), None);
        assert_eq!(p.items().len(), 3);
    }

    #[test]
    fn external_open_clears_current() {
        let mut p = list(2);
        p.set_current(1);
        p.clear_current();
        assert_eq!(p.current(), None);
        assert_eq!(p.len(), 2);
    }
}
