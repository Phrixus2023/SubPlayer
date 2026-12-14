//! 系统原生「打开文件」对话框。
//!
//! 直接用 comdlg32 的 `GetOpenFileNameW`，不引第三方 crate——和 `host.rs`
//! 手写 user32 FFI 是同一条路子（这个项目刻意不引依赖：JSON 解析、HTTP
//! 客户端都是自己写的）。
//!
//! 文件选择全部由播放器原生完成，不依赖已经移除的网页/Electron 工作台。
//! 原生调用能把 owner 传进去，对话框是模态的，也不会另起 Python/tkinter 进程。

#[allow(unused_imports)] // pick_media_files 暂时没有入口（「添加」按钮已撤），留着备用
pub use imp::{message, pick_folder, pick_media_files, pick_subtitle, save_subtitle_as};

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    #[cfg(test)]
    use std::path::Path;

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
    const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
    const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
    const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
    const OFN_EXPLORER: u32 = 0x0008_0000;
    const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
    const OFN_ALLOWMULTISELECT: u32 = 0x0000_0200;

    /// 和 Electron 壳、网页上传用的那一套扩展名保持一致
    const MEDIA_PATTERN: &str = "*.mp4;*.mkv;*.avi;*.mov;*.flv;*.wmv;*.webm;*.ts;*.m2ts;\
*.m4v;*.mpg;*.mpeg;*.mp3;*.wav;*.flac;*.m4a;*.aac;*.ogg;*.opus;*.wma;*.aiff";

    #[link(name = "comdlg32")]
    extern "system" {
        fn GetOpenFileNameW(ofn: *mut OpenFileNameW) -> i32;
        fn GetSaveFileNameW(ofn: *mut OpenFileNameW) -> i32;
    }

    /// 把一段字符串变成 Win32 要的 `\0` 结尾 UTF-16
    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 一个原生提示框（只有一个「确定」）。
    ///
    /// 「录制信息」这类只读内容不适合再开一个浮窗：模态对话框最省事，也不会
    /// 和录制面板、菜单抢焦点。
    pub fn message(owner: isize, title: &str, body: &str) {
        #[link(name = "user32")]
        extern "system" {
            // 和 main.rs 里启动失败那个声明保持同一套类型，否则链接器没问题、
            // 编译器会给一条 clashing_extern_declarations 警告。
            fn MessageBoxW(
                hwnd: *mut std::ffi::c_void,
                text: *const u16,
                caption: *const u16,
                ty: u32,
            ) -> i32;
        }
        const MB_OK: u32 = 0x0000_0000;
        const MB_ICONINFORMATION: u32 = 0x0000_0040;
        let body_w = wide(body);
        let title_w = wide(title);
        unsafe {
            MessageBoxW(
                owner as *mut std::ffi::c_void,
                body_w.as_ptr(),
                title_w.as_ptr(),
                MB_OK | MB_ICONINFORMATION,
            );
        }
    }

    /// 可一次选择多个媒体文件；取消或失败返回空列表。
    ///
    /// `owner` 是主窗口句柄，传 0 也能弹，但对话框不会跟着窗口居中、也可能被
    /// 窗口盖住，所以调用方应该把窗口句柄传进来。
    ///
    /// 注意：**这是阻塞调用**，对话框关掉才返回。mpv 在独立线程里播放，画面和
    /// 声音不会停；但 egui 这一帧的绘制会卡住。
    ///
    /// 「添加」按钮已撤（列表只靠拖入 + 播放自动入列），这个入口先留着备用。
    #[allow(dead_code)]
    pub fn pick_media_files(owner: isize, title: &str) -> Vec<PathBuf> {
        // 过滤器是「显示名\0模式\0」成对出现，最后再补一个 \0 收尾
        let mut filter: Vec<u16> = Vec::new();
        filter.extend(wide("视频 / 音频"));
        filter.extend(wide(MEDIA_PATTERN));
        filter.extend(wide("所有文件"));
        filter.extend(wide("*.*"));
        filter.push(0);

        let title_w = wide(title);

        // 多选时「目录 + 一堆文件名」可能很长，按 Win32 上限给 32K 字符。
        let mut buf = vec![0u16; 32768];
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
            flags: OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_EXPLORER
                | OFN_NOCHANGEDIR
                | OFN_ALLOWMULTISELECT,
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
            // 用户取消（有错误时也走这里，对调用方都是“没选”）
            return Vec::new();
        }

        parse_selected_paths(&buf, |p| p.is_dir())
            .into_iter()
            .filter(|p| p.is_file())
            .collect()
    }

    /// 单选一个字幕文件。
    pub fn pick_subtitle(owner: isize, title: &str) -> Option<PathBuf> {
        let mut filter: Vec<u16> = Vec::new();
        filter.extend(wide("字幕文件"));
        filter.extend(wide("*.ass;*.ssa;*.srt;*.vtt"));
        filter.extend(wide("所有文件"));
        filter.extend(wide("*.*"));
        filter.push(0);
        let title_w = wide(title);
        let mut buf = vec![0u16; 32768];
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
        // SAFETY: 与 pick_media_files 相同，所有指针在本次系统调用期间有效。
        let ok = unsafe { GetOpenFileNameW(&mut ofn) };
        if ok == 0 {
            return None;
        }
        parse_selected_paths(&buf, |p| p.is_dir())
            .into_iter()
            .next()
            .filter(|p| p.is_file())
    }

    /// 另存为对话框的过滤器：全部字幕格式一项一项列出来，最后补「所有文件」。
    ///
    /// 返回 `(过滤器串, 当前格式序号)`。序号是 1 基的，喂给
    /// `OPENFILENAMEW::n_filter_index`：打开时就停在表格里当前用的那一项上。
    fn save_filter(fmt: &str) -> (String, u32) {
        let mut text = String::new();
        let mut index = 1u32;
        for (i, (code, label)) in crate::table::SAVE_FMTS.iter().enumerate() {
            let ext = crate::table::fmt_ext(*code);
            text.push_str(&format!("{label} 字幕 (*.{ext})\0*.{ext}\0"));
            if *code == fmt {
                index = i as u32 + 1;
            }
        }
        text.push_str("所有文件 (*.*)\0*.*\0");
        (text, index)
    }

    /// 过滤器序号 → 扩展名；越界（比如选了「所有文件」）退回 `fallback`。
    fn ext_for_filter(index: u32, fallback: &'static str) -> &'static str {
        crate::table::SAVE_FMTS
            .get((index as usize).wrapping_sub(1))
            .map(|(code, _)| crate::table::fmt_ext(*code))
            .unwrap_or(fallback)
    }

    /// 选择导出目标；`default_name` 不含目录，`fmt` 是后端格式代码。
    ///
    /// 过滤器给全格式，用户拦住哪一项、或自己改扩展名，都以最终文件名为准
    /// （调用方按扩展名再映回格式）。
    pub fn save_subtitle_as(owner: isize, title: &str, default_name: &str, fmt: &str) -> Option<PathBuf> {
        let fallback_ext = crate::table::fmt_ext(fmt);
        let (filter_text, filter_index) = save_filter(fmt);
        let filter: Vec<u16> = filter_text
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let title_w = wide(title);
        let mut file: Vec<u16> = default_name.encode_utf16().chain(std::iter::repeat(0)).take(32768).collect();
        if file.is_empty() {
            file = vec![0; 32768];
        }
        let mut ofn = OpenFileNameW {
            l_struct_size: std::mem::size_of::<OpenFileNameW>() as u32,
            hwnd_owner: owner,
            h_instance: 0,
            lpstr_filter: filter.as_ptr(),
            lpstr_custom_filter: std::ptr::null_mut(),
            n_max_cust_filter: 0,
            n_filter_index: filter_index,
            lpstr_file: file.as_mut_ptr(),
            n_max_file: file.len() as u32,
            lpstr_file_title: std::ptr::null_mut(),
            n_max_file_title: 0,
            lpstr_initial_dir: std::ptr::null(),
            lpstr_title: title_w.as_ptr(),
            flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_EXPLORER | OFN_NOCHANGEDIR,
            n_file_offset: 0,
            n_file_extension: 0,
            // 不给默认扩展：系统会拿当前过滤器里的扩展名补，切 SRT 就补 .srt
            lpstr_def_ext: std::ptr::null(),
            l_cust_data: 0,
            lpfn_hook: std::ptr::null_mut(),
            lp_template_name: std::ptr::null(),
            pv_reserved: std::ptr::null_mut(),
            dw_reserved: 0,
            flags_ex: 0,
        };
        // SAFETY: 所有宽字符缓冲区在 GetSaveFileNameW 返回前保持有效，
        // 结构体大小和字段布局由上面的布局测试覆盖。
        let ok = unsafe { GetSaveFileNameW(&mut ofn) };
        if ok == 0 {
            return None;
        }
        let path = parse_selected_paths(&file, |_| false).into_iter().next()?;
        let ext = ext_for_filter(ofn.n_filter_index, fallback_ext);
        Some(match path.extension() {
            None => path.with_extension(ext),
            // 自己写了扩展名就照原样，别偷偷改回 ASS
            Some(_) => path,
        })
    }

    /// 选一个文件夹（录制保存位置）。
    ///
    /// 用 shell32 的 `SHBrowseForFolderW`：系统老式目录树对话框，但它不需要
    /// COM，和本项目「不引依赖、手写 FFI」的路子一致。`BROWSEINFOW::pidl_root`
    /// 传空 = 从「桌面」开始。
    pub fn pick_folder(owner: isize, title: &str) -> Option<PathBuf> {
        #[repr(C)]
        struct BrowseInfoW {
            hwnd_owner: isize,
            pidl_root: *mut std::ffi::c_void,
            psz_display_name: *const u16,
            lpsz_title: *const u16,
            ul_flags: u32,
            lpfn: *mut std::ffi::c_void,
            l_param: isize,
            i_image: i32,
        }

        // BIF_RETURNONLYFSDIRS：只列真实文件系统目录，别把「我的电脑」那种虚拟节点选走
        const BIF_RETURNONLYFSDIRS: u32 = 0x0000_0001;
        const BIF_NEWDIALOGSTYLE: u32 = 0x0000_0040;
        const BIF_EDITBOX: u32 = 0x0000_0010;
        const BIF_USENEWUI: u32 = BIF_NEWDIALOGSTYLE | BIF_EDITBOX;

        #[link(name = "shell32")]
        extern "system" {
            fn SHBrowseForFolderW(bi: *mut BrowseInfoW) -> *mut std::ffi::c_void;
            fn SHGetPathFromIDListW(pidl: *const std::ffi::c_void, path: *mut u16) -> i32;
        }
        #[link(name = "ole32")]
        extern "system" {
            fn CoTaskMemFree(p: *mut std::ffi::c_void);
        }

        let title_w = wide(title);
        let mut bi = BrowseInfoW {
            hwnd_owner: owner,
            pidl_root: std::ptr::null_mut(),
            psz_display_name: std::ptr::null(),
            lpsz_title: title_w.as_ptr(),
            ul_flags: BIF_RETURNONLYFSDIRS | BIF_USENEWUI,
            lpfn: std::ptr::null_mut(),
            l_param: 0,
            i_image: 0,
        };
        // SAFETY: bi 里的指针指向本函数内的缓冲区，布局与 SDK 的 BROWSEINFOW 一致。
        let pidl = unsafe { SHBrowseForFolderW(&mut bi) };
        if pidl.is_null() {
            return None; // 用户取消
        }
        let mut buf = vec![0u16; 1024];
        let ok = unsafe { SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) };
        unsafe { CoTaskMemFree(pidl) };
        if ok == 0 {
            return None;
        }
        let len = buf.iter().position(|c| *c == 0).unwrap_or(0);
        let s = String::from_utf16_lossy(&buf[..len]);
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }

    /// 解析 OPENFILENAME 的返回缓冲区。
    ///
    /// 单选：`完整路径\0\0`。
    /// 多选：`目录\0文件1\0文件2\0\0`。
    /// 用 `is_dir` 判断第一段是不是目录，便于测试且不依赖真实文件系统。
    fn parse_selected_paths(buf: &[u16], is_dir: impl Fn(&PathBuf) -> bool) -> Vec<PathBuf> {
        use std::ffi::OsString;
        use std::os::windows::ffi::OsStringExt;

        let mut parts: Vec<PathBuf> = Vec::new();
        let mut start = 0;
        for i in 0..=buf.len() {
            if i == buf.len() || buf[i] == 0 {
                if i == start {
                    break; // 连续两个 NUL：结束
                }
                parts.push(PathBuf::from(OsString::from_wide(&buf[start..i])));
                start = i + 1;
            }
        }
        if parts.is_empty() {
            return Vec::new();
        }
        if parts.len() >= 2 && is_dir(&parts[0]) {
            let dir = parts.remove(0);
            parts.into_iter().map(|name| dir.join(name)).collect()
        } else {
            // 单选/第一段本身是完整文件路径。
            parts.into_iter().take(1).collect()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn wide(s: &str) -> Vec<u16> {
            s.encode_utf16().collect()
        }

        #[test]
        fn parses_single_and_multiple_selection_buffers() {
            let single = wide(r"C:\media\a.mp4")
                .into_iter()
                .chain([0, 0])
                .collect::<Vec<_>>();
            let paths = parse_selected_paths(&single, |_| false);
            assert_eq!(paths, vec![PathBuf::from(r"C:\media\a.mp4")]);

            let mut multi = Vec::new();
            for part in [r"C:\media", "a.mp4", "b.mp3", "c.wav"] {
                multi.extend(wide(part));
                multi.push(0);
            }
            multi.push(0);
            let paths = parse_selected_paths(&multi, |p| p == Path::new(r"C:\media"));
            assert_eq!(
                paths,
                vec![
                    PathBuf::from(r"C:\media\a.mp4"),
                    PathBuf::from(r"C:\media\b.mp3"),
                    PathBuf::from(r"C:\media\c.wav"),
                ]
            );
        }

        #[test]
        fn save_filter_lists_every_format() {
            let (text, index) = save_filter("srt");
            for ext in ["ass", "srt", "vtt", "ttml", "json", "md"] {
                assert!(text.contains(&format!("*.{ext}")), "过滤器缺 {ext}: {text}");
            }
            assert!(text.contains("所有文件"), "少了「所有文件」项：{text}");
            assert_eq!(index, 2, "SRT 是第二项，打开时应停在那儿");
            assert_eq!(save_filter("ass").1, 1);
            assert_eq!(save_filter("weird").1, 1, "未知格式退回第一项 ASS");
            assert_eq!(ext_for_filter(3, "ass"), "vtt");
            assert_eq!(ext_for_filter(0, "ass"), "ass", "「所有文件」项退回兜底扩展名");
        }

        #[test]
        fn empty_selection_buffer_yields_nothing() {
            assert!(parse_selected_paths(&[0, 0], |_| true).is_empty());
            assert!(parse_selected_paths(&[], |_| true).is_empty());
        }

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
    pub fn pick_media_files(_owner: isize, _title: &str) -> Vec<PathBuf> {
        Vec::new()
    }

    pub fn pick_subtitle(_owner: isize, _title: &str) -> Option<PathBuf> {
        None
    }

    pub fn save_subtitle_as(_owner: isize, _title: &str, _name: &str, _fmt: &str) -> Option<PathBuf> {
        None
    }

    pub fn pick_folder(_owner: isize, _title: &str) -> Option<PathBuf> {
        None
    }

    pub fn message(_owner: isize, title: &str, body: &str) {
        eprintln!("{title}: {body}");
    }
}
