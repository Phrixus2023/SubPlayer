//! 字体：egui 自带的默认字体没有中文，界面全是方框，所以要挂一个中文字体上去。
//!
//! 不往仓库里塞字体文件（体积大、还要考虑授权），改成**运行时从系统字体目录找**：
//! Windows 上找黑体/雅黑等，找不到就退回英文界面（不会崩，只是中文显示不出来）。

use egui::{FontData, FontDefinitions, FontFamily, FontInsert, FontPriority, FontTweak};

/// Windows 上按优先级找的系统字体候选（都是 TTF，egui 直接能读）
/// 注意：TTC（字体集合）egui 读不了，所以只列单个 TTF/OTF。
const WINDOWS_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\simhei.ttf", // 黑体
    r"C:\Windows\Fonts\msyh.ttf",   // 微软雅黑（部分系统是 ttf）
    r"C:\Windows\Fonts\Deng.ttf",   // 等线
    r"C:\Windows\Fonts\simkai.ttf", // 楷体
];

/// macOS 上的候选
const MACOS_CANDIDATES: &[&str] = &[
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/Library/Fonts/Arial Unicode.ttf",
];

/// Linux 上的候选
const LINUX_CANDIDATES: &[&str] = &[
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
    "/usr/share/fonts/truetype/arphic/uming.ttc",
];

/// 候选列表：TTC（字体集合）egui 读不了，优先挑单个 TTF/OTF
fn candidates() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = Vec::new();
    if cfg!(target_os = "windows") {
        v.extend(WINDOWS_CANDIDATES);
    } else if cfg!(target_os = "macos") {
        v.extend(MACOS_CANDIDATES);
    } else {
        v.extend(LINUX_CANDIDATES);
    }
    v
}

/// 装好中文字体的 egui 字体配置
pub fn install_cjk(ctx: &egui::Context) -> Option<String> {
    let path = candidates()
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())?;

    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 1000 {
        // 读到的多半不是字体文件（比如某些系统的占位文件）
        return None;
    }

    let mut fonts = FontDefinitions::default();

    // 等宽字体族里也塞一份：时间码用等宽才不会跳
    let insert = FontInsert {
        name: "cjk".to_string(),
        data: FontData::from_owned(bytes)
            .tweak(FontTweak {
                // 稍微放大一点，中文在小字号下发糊
                scale: 1.0,
                ..Default::default()
            }),
        families: vec![
            egui::InsertFontFamily {
                family: FontFamily::Proportional,
                priority: FontPriority::Lowest,
            },
            egui::InsertFontFamily {
                family: FontFamily::Monospace,
                priority: FontPriority::Lowest,
            },
        ],
    };
    fonts.font_data.insert(insert.name.clone(), std::sync::Arc::new(insert.data));
    fonts.families.get_mut(&FontFamily::Proportional).unwrap().push(insert.name.clone());
    fonts.families.get_mut(&FontFamily::Monospace).unwrap().push(insert.name);

    ctx.set_fonts(fonts);
    Some(path.to_string())
}
