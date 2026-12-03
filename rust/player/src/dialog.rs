//! 系统原生「打开文件」对话框。
//!
//! 直接用 comdlg32 的 `GetOpenFileNameW`，不引第三方 crate——和 `host.rs`
//! 手写 user32 FFI 是同一条路子（这个项目刻意不引依赖：JSON 解析、HTTP
//! 客户端都是自己写的）。
//!
//! 为什么不用后端的 `/api/pick`：那是让 Python 另起一个 tkinter 进程弹框，
//! 从播放器里调用会多一个进程、而且对话框和播放器窗口没有父子关系，
//! 容易被盖在窗口后面。原生调用能把 owner 传进去，框就是模态的。

pub use imp::pick_media;

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;

    /// `OPENFILENAMEW` 的镜像。
    ///
    /// **字段顺序和类型必须和 Windows SDK 完全一致**——系统会按这个布局往里写
    /// 数据，错一个字段的偏移就是越界写，表现为对话框打开后崩溃或者路径乱码。
    #[repr(C)]
    struct OpenFileNameW {
        l_struct_size: u32,
        hwnd_owner: isize,
        h_instance: isize,
        lpstr_filter: *const u16,
        lpstr_custom_filter: *mut u16,
        n_max_cust_filter: u32,
        n_filter_index: u32,
        lpstr_file: *mut u16,
        n_max_file: u32,
        lpstr_file_title: *mut u16,
        n_max_file_title: u32,
        lpstr_initial_dir: *const u16,
        lpstr_title: *const u16,
        flags: u32,
        n_file_offset: u16,
        n_file_extension: u16,
        lpstr_def_ext: *const u16,
        l_cust_data: isize,
        lpfn_hook: *mut std::ffi::c_void,
        lp_template_name: *const u16,
        pv_reserved: *mut std::ffi::c_void,
        dw_reserved: u32,
        flags_ex: u32,
    }

    // 文件必须存在；路径必须存在；用资源管理器样式（长文件名、缩略图那些）；
    // 不改变当前工作目录（不改的话选完文件进程的 cwd 会被改掉，相对路径全乱）
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;

    /// 和 Electron 壳、网页上传用的那一套扩展名保持一致
    const MEDIA_PATTERN: &str = "*.mp4;*.mkv;*.avi;*.mov;*.flv;*.wmv;*.webm;*.ts;*.m2ts;\
*.m4v;*.mpg;*.mpeg;*.mp3;*.wav;*.flac;*.m4a;*.aac;*.ogg;*.opus;*.wma;*.aiff";

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    /// 把一段字符串变成 Win32 要的 `\0` 结尾 UTF-16
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 弹出选择框，返回选中的路径；取消或失败返回 `None`。
    ///
    /// `owner` 是主窗口句柄，传 0 也能弹，但对话框不会跟着窗口居中、也可能被
    /// 窗口盖住，所以调用方应该把窗口句柄传进来。
    ///
    /// 注意：**这是阻塞调用**，对话框关掉才返回。mpv 在独立线程里播放，画面和
    /// 声音不会停；但 egui 这一帧的绘制会卡住。
    pub fn pick_media(owner: isize, title: &str) -> Option<PathBuf> {
        // 过滤器是「显示名\0模式\0」成对出现，最后再补一个 \0 收尾
        let mut filter: Vec<u16> = Vec::new();
        filter.extend(wide("视频 / 音频"));
        filter.extend(wide(MEDIA_PATTERN));
        filter.extend(wide("所有文件"));
        filter.extend(wide("*.*"));
        filter.push(0);

        let title_w = wide(title);

        // 路径缓冲：Win32 上限 32k 字符，这里给 4096 够用（正常路径远不到）
        let mut buf = vec![0u16; 4096];
        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: owner,
            h_instance: 0,
            lpstr_filter: filter.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: 1,
            lpstr_file: buf.as_mut_ptr(),
            n_max_file: buf.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: std::ptr::null(),
            lpstr_title: title_w.as_ptr(),
            flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            lpstr_def_ext: std::ptr::null(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null_mut(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };

        // SAFETY: ofn 里的指针都指向本函数内、活得比这次调用久的缓冲区，
        // 长度字段和缓冲区一致，结构体布局与 SDK 的 OPENFILENAMEW 一致。
        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            return None;   // 用户取消（有错误时也走这里，对调用方都是"没选"）
        }

        let end = buf.iter().position(|&c| c == 0).unwrap_or(0);
        if end == 0 {
            return None;
        }
        use std::os::windows::ffi::OsStringExt;
        let path = PathBuf::from(std::ffi::OsString::from_wide(&buf[..end]));
        if path.is_file() { Some(path) } else { None }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// 结构体布局校验。
        ///
        /// 这是整个文件最容易出错的地方：字段顺序/类型错了不会编译失败，
        /// 而是运行时越界写（对话框一弹就崩，或者选完文件路径乱码）。
        /// 这里的数字来自 Windows SDK 的 OPENFILENAMEW（x64 下 152 字节）。
        #[test]
        #[cfg(target_pointer_width = "64")]
        fn openfilename_layout_matches_sdk() {
            assert_eq!(std::mem::size_of::<OpenFileNameW>(), 152);
            // 抽查几个关键字段的偏移：改了上面的声明这里会立刻炸
            assert_eq!(std::mem::offset_of!(OpenFileNameW, hwnd_owner), 8);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, lpstr_filter), 24);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, lpstr_file), 48);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, n_max_file), 56);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, lpstr_title), 88);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, flags), 96);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, lpstr_def_ext), 104);
            assert_eq!(std::mem::offset_of!(OpenFileNameW, flags_ex), 148);
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    /// 非 Windows 平台没有这个对话框（播放器本身也只在 Windows 上跑）
    pub fn pick_media(_owner: isize, _title: &str) -> Option<PathBuf> {
        None
    }
}
