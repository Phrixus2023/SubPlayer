//! 音频峰值：时间轴下方那条波形带的数据。
//!
//! 数据来自后端 `GET /api/jobs/{id}/waveform`（见 `app/waveform.py`），
//! 是「每 20ms 一个 (min, max) i8」的紧凑数组，不是图片——
//! 时间轴放大到 1 秒窗口时要能重新采样，贴一张静态图会糊。
//!
//! 文件格式（小端）：
//! ```text
//! magic  4B  "SPWV"
//! ver    1B  1
//! win_ms 2B  u16
//! count  4B  u32
//! data   count*2B  每点 min(i8) + max(i8)
//! ```

/// 一条波形：窗口宽度 + 峰值数组
#[derive(Debug, Clone)]
pub struct Waveform {
    /// 每个点覆盖多少毫秒（后端固定 20）
    pub window_ms: u16,
    /// (min, max)，已经是 i8（-127..127）
    pub peaks: Vec<(i8, i8)>,
}

impl Waveform {
    pub fn parse(bytes: &[u8]) -> Option<Waveform> {
        if bytes.len() < 11 || &bytes[0..4] != b"SPWV" || bytes[4] != 1 {
            return None;
        }
        let window_ms = u16::from_le_bytes([bytes[5], bytes[6]]);
        let count =
            u32::from_le_bytes([bytes[7], bytes[8], bytes[9], bytes[10]]) as usize;
        if window_ms == 0 || bytes.len() != 11 + count * 2 {
            return None;
        }
        let peaks: Vec<(i8, i8)> = bytes[11..]
            .chunks_exact(2)
            .map(|c| (c[0] as i8, c[1] as i8))
            .collect();
        Some(Waveform { window_ms, peaks })
    }

    /// 每个点的时长（秒）
    pub fn window_s(&self) -> f64 {
        self.window_ms as f64 / 1000.0
    }

    pub fn is_empty(&self) -> bool {
        self.peaks.is_empty()
    }

    /// 取 [t0, t1) 这段时间内的振幅范围（-1.0..1.0）。
    ///
    /// 时间轴上一列像素往往对应好几个窗口点，所以要聚合而不是取一点：
    /// 只取单点会让远处的瞬态（拍手、爆炸声）在缩小时整片消失。
    pub fn range(&self, t0: f64, t1: f64) -> (f32, f32) {
        let w = self.window_s();
        let n = self.peaks.len();
        if n == 0 || w <= 0.0 {
            return (0.0, 0.0);
        }
        if t1 <= 0.0 || t0 >= n as f64 * w {
            return (0.0, 0.0);
        }
        let i0 = ((t0.max(0.0) / w) as usize).min(n - 1);
        let i1 = ((t1.max(0.0) / w) as usize).min(n - 1).max(i0);
        let mut lo: i8 = 0;
        let mut hi: i8 = 0;
        for p in &self.peaks[i0..=i1] {
            if p.0 < lo {
                lo = p.0;
            }
            if p.1 > hi {
                hi = p.1;
            }
        }
        (lo as f32 / 127.0, hi as f32 / 127.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(win_ms: u16, peaks: &[(i8, i8)]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"SPWV");
        out.push(1);
        out.extend_from_slice(&win_ms.to_le_bytes());
        out.extend_from_slice(&(peaks.len() as u32).to_le_bytes());
        for (lo, hi) in peaks {
            out.push(*lo as u8);
            out.push(*hi as u8);
        }
        out
    }

    #[test]
    fn parses_header_and_points() {
        let bytes = build(20, &[(-128, 127), (0, 0), (-10, 40)]);
        let w = Waveform::parse(&bytes).unwrap();
        assert_eq!(w.window_ms, 20);
        assert_eq!(w.peaks.len(), 3);
        assert_eq!(w.peaks[0], (-128, 127));
        assert!((w.window_s() - 0.02).abs() < 1e-9);
    }

    #[test]
    fn rejects_corrupt_payloads() {
        let mut bad = build(20, &[(-1, 1)]);
        bad.pop(); // 数据少一字节
        assert!(Waveform::parse(&bad).is_none());

        let mut wrong_magic = build(20, &[(-1, 1)]);
        wrong_magic[0] = b'X';
        assert!(Waveform::parse(&wrong_magic).is_none());

        let zero_window = build(0, &[(-1, 1)]);
        assert!(Waveform::parse(&zero_window).is_none());
    }

    #[test]
    fn range_aggregates_across_windows() {
        // 4 个点，每点 20ms：0-20ms 静音，20-40ms 有一记大响，40-60ms 中等
        let w = Waveform::parse(&build(20, &[(0, 0), (-120, 100), (-40, 60), (0, 0)]))
            .unwrap();
        let (lo, hi) = w.range(0.02, 0.04);
        assert!((lo + 120.0 / 127.0).abs() < 1e-5, "lo={lo}");
        assert!((hi - 100.0 / 127.0).abs() < 1e-5, "hi={hi}");

        // 跨越两段时取区间内的极值，而不是平均值
        let (lo2, hi2) = w.range(0.02, 0.06);
        assert!(lo2 <= lo && hi2 >= hi);
    }

    #[test]
    fn range_outside_is_silent() {
        let w = Waveform::parse(&build(20, &[(-100, 100), (-100, 100)])).unwrap();
        assert_eq!(w.range(10.0, 11.0), (0.0, 0.0));
        assert_eq!(w.range(-1.0, -0.5), (0.0, 0.0));
        // 越界请求要被夹回最后一点，不能 panic
        let _ = w.range(0.0, 100.0);
    }
}
