//! 字体：egui 自带的默认字体没有中文，界面全是方框，所以要挂一个中文字体上去。
//!
//! 语言下拉里各语言写自己的名字（English / Русский / العربية / ไทย / မြန်မာ …），
//! 光一个黑体不够，所以按脚本再挂一串系统字体做回退：egui 逐字符找第一个有
//! 字形的字体，前面的字体没有这个字就往后找。找不到就画方块，不会崩。
//!
//! 不往仓库里塞字体文件（体积大、还要考虑授权），改成**运行时从系统字体目录找**：
//! Windows 上找黑体/雅黑等，找不到就退回英文界面（不会崩，只是中文显示不出来）。

use egui::{FontData, FontDefinitions, FontFamily, FontTweak};

/// Windows 上按优先级找的中文字体候选（路径 + 字体集合里的 face 索引）
///
/// egui 0.38 的 `FontData` 带 `index`，TTC（字体集合）也能读，所以微软雅黑
/// 这类系统自带的 `msyh.ttc` 可以直接用。顺序按观感排：现代无衬线优先，
/// 黑体放最后兜底——黑体在小字号下发重、数字不精致，是界面显旧的主因。
const WINDOWS_CANDIDATES: &[(&str, u32)] = &[
    (r"C:\Windows\Fonts\HarmonyOS_SansSC_Regular.ttf", 0), // HarmonyOS Sans SC（有就优先）
    (r"C:\Windows\Fonts\msyh.ttc", 0),                      // 微软雅黑（Win10/11 自带）
    (r"C:\Windows\Fonts\msyh.ttf", 0),                      // 旧版系统是单文件 TTF
    (r"C:\Windows\Fonts\Deng.ttf", 0),                      // 等线
    (r"C:\Windows\Fonts\simhei.ttf", 0),                    // 黑体（兜底）
];

/// macOS 上的候选
const MACOS_CANDIDATES: &[(&str, u32)] = &[
    ("/System/Library/Fonts/PingFang.ttc", 0),
    ("/System/Library/Fonts/Hiragino Sans GB.ttc", 0),
    ("/Library/Fonts/Arial Unicode.ttf", 0),
];

/// Linux 上的候选
const LINUX_CANDIDATES: &[(&str, u32)] = &[
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/truetype/arphic/uming.ttc", 0),
];

/// Windows 上补其它文字的系统字体（按回退顺序，越靠前越优先）
const WINDOWS_EXTRA: &[&str] = &[
    r"C:\Windows\Fonts\malgun.ttf",                  // 한글
    r"C:\Windows\Fonts\tahoma.ttf",                  // العربية / עברית / ไทย
    r"C:\Windows\Fonts\LeelawUI.ttf",                // ไทย / ລາວ
    r"C:\Windows\Fonts\NotoNaskhArabic-Regular.ttf", // العربية（含扩展字母）
    r"C:\Windows\Fonts\NotoSansHebrew-Regular.ttf",  // עברית
    r"C:\Windows\Fonts\NotoSansLao-Regular.ttf",     // ລາວ
    r"C:\Windows\Fonts\NotoSansArmenian-Regular.ttf", // Հայերեն
    r"C:\Windows\Fonts\NotoSansGeorgian-Regular.ttf", // ქართული
    r"C:\Windows\Fonts\mmrtext.ttf",                 // မြန်မာ
    r"C:\Windows\Fonts\sylfaen.ttf",                 // Հայերեն / ქართული（旧版兜底）
    r"C:\Windows\Fonts\himalaya.ttf",                // བོད་སྐད
    r"C:\Windows\Fonts\ebrima.ttf",                  // 非洲文字
    r"C:\Windows\Fonts\seguisym.ttf",                // 箭头/几何等符号
];

/// macOS / Linux 上的补字体（有就挂，没有就跳过）
const UNIX_EXTRA: &[&str] = &[
    "/Library/Fonts/Arial Unicode.ttf",
    "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansArabic-Regular.ttf",
    "/usr/share/fonts/opentype/noto/NotoSansThai-Regular.ttf",
];

/// 顶栏品牌名字体的候选：Segoe UI Semibold 优先（Windows 系统界面字体，
/// 字形均衡、字距整齐），其次常规字重。都是系统自带，随系统使用。
const BRAND_CANDIDATES: &[&str] = &[
    r"C:\Windows\Fonts\seguisb.ttf", // Segoe UI Semibold
    r"C:\Windows\Fonts\segoeui.ttf", // Segoe UI Regular
    "/System/Library/Fonts/SFNS.ttf",
    "/System/Library/Fonts/SFNSDisplay.ttf",
];

/// 品牌名字体已注册成独立家族时存它的字节（度量要跟绘制用同一份）
static BRAND_BYTES: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
/// 品牌名字体家族名
const BRAND_KEY: &str = "brand";

/// 候选列表：按平台返回（路径, face 索引）
fn candidates() -> Vec<(&'static str, u32)> {
    let mut v: Vec<(&'static str, u32)> = Vec::new();
    if cfg!(target_os = "windows") {
        v.extend(WINDOWS_CANDIDATES);
    } else if cfg!(target_os = "macos") {
        v.extend(MACOS_CANDIDATES);
    } else {
        v.extend(LINUX_CANDIDATES);
    }
    v
}

/// 补字体：主字体没字形时按顺序往后找
fn fallbacks() -> Vec<(&'static str, u32)> {
    if cfg!(target_os = "windows") {
        WINDOWS_EXTRA.iter().map(|p| (*p, 0)).collect()
    } else {
        UNIX_EXTRA.iter().map(|p| (*p, 0)).collect()
    }
}

fn read_face(path: &str) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 1000 {
        // 读到的多半不是字体文件（比如某些系统的占位文件）
        return None;
    }
    Some(bytes)
}

fn add_face(fonts: &mut FontDefinitions, name: &str, bytes: Vec<u8>, index: u32, front: bool) {
    let mut data = FontData::from_owned(bytes);
    data.index = index;
    let data = data.tweak(FontTweak {
        // 稍微放大一点，中文在小字号下发糊
        scale: 1.0,
        ..Default::default()
    });
    fonts
        .font_data
        .insert(name.to_string(), std::sync::Arc::new(data));
    if front {
        // 正文家族的首位让给系统字体：中英文都用同一套字形度量，
        // 切界面语言时行高、字宽不再跟着换字体跳（英文界面错乱就是这个原因）。
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .insert(0, name.to_string());
    } else {
        fonts
            .families
            .get_mut(&FontFamily::Proportional)
            .unwrap()
            .push(name.to_string());
    }
    // 等宽家族只做兜底：时间码要用真等宽字形，系统 CJK 字体的数字不是等宽的
    fonts
        .families
        .get_mut(&FontFamily::Monospace)
        .unwrap()
        .push(name.to_string());
}

/// 装好中文字体（外加各脚本的补字体）的 egui 字体配置
pub fn install_cjk(ctx: &egui::Context) -> Option<String> {
    let (primary, primary_index) = candidates()
        .into_iter()
        .find(|(p, _)| std::path::Path::new(p).exists())?;
    let primary_bytes = read_face(primary)?;

    let mut fonts = FontDefinitions::default();
    // 英文正文用 Segoe UI（Windows 系统 UI 字体，字距最匀）。
    // 之前把中文字体插在正文首位，英文就落到黑体凑出来的拉丁字形上，
    // 字母间距散、粗细不匀——界面显示英文时「乱」的一半原因在这里。
    if cfg!(target_os = "windows") {
        if let Some(bytes) = read_face(r"C:\Windows\Fonts\segoeui.ttf") {
            add_face(&mut fonts, "latin", bytes, 0, true);
        }
    }
    // 中文：CJK 字体排在后面兜底（前面的拉丁字体没有汉字，egui 会继续往后找）
    // 等宽字体族里也塞一份：时间码用等宽才不会跳
    add_face(&mut fonts, "cjk", primary_bytes, primary_index, false);

    // 品牌名字体单独注册成一个家族：顶栏只认它（`ui::brand_name`），
    // 不跟界面正文的字体混。找不到就留空，顶栏退回比例字体。
    if let Some(bytes) = BRAND_CANDIDATES
        .iter()
        .find(|p| std::path::Path::new(p).exists())
        .and_then(|p| read_face(p))
    {
        let data = FontData::from_owned(bytes.clone());
        fonts
            .font_data
            .insert(BRAND_KEY.to_string(), std::sync::Arc::new(data));
        fonts.families.insert(
            FontFamily::Name(BRAND_KEY.into()),
            vec![BRAND_KEY.to_string()],
        );
        let _ = BRAND_BYTES.set(Some(bytes));
    }

    let mut idx = 0;
    for (path, index) in fallbacks() {
        if path == primary || !std::path::Path::new(path).exists() {
            continue;
        }
        if let Some(bytes) = read_face(path) {
            add_face(&mut fonts, &format!("fb{idx}"), bytes, index, false);
            idx += 1;
        }
    }

    ctx.set_fonts(fonts);
    Some(primary.to_string())
}

/// 顶栏品牌名用的家族；系统里没找到品牌字体就退回比例字体
pub fn brand_family() -> FontFamily {
    if brand_face_bytes().is_some() {
        FontFamily::Name(BRAND_KEY.into())
    } else {
        FontFamily::Proportional
    }
}

/// 品牌名字体字节（与 `brand_family` 是同一份，度量才准）
pub fn brand_face_bytes() -> Option<&'static [u8]> {
    BRAND_BYTES
        .get()
        .and_then(|v| v.as_ref())
        .map(|v| v.as_slice())
}

/// egui 自带西文字体的原始字节（比例字体那一支，通常是 Ubuntu-Light）。
///
/// 顶栏品牌名要按「墨迹边缘」逐个字母排版，就得知道字形真实占多宽：
/// 整串排版时 b / P / l 两侧留白各算各的，间隙看着就不匀。
/// 拿不到（字体名变了、或者用的是非内嵌字体）返回 None，调用方退回等距网格。
pub fn default_proportional_face() -> Option<&'static [u8]> {
    // 字节只拷一次（几百 KB），之后每帧都走缓存
    static CACHE: std::sync::OnceLock<Option<Vec<u8>>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let defs = FontDefinitions::default();
            let name = defs.families.get(&FontFamily::Proportional)?.first()?.clone();
            let data = defs.font_data.get(&name)?;
            let bytes: &[u8] = (*data.font).as_ref();
            Some(bytes.to_vec())
        })
        .as_ref()
        .map(|v| v.as_slice())
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    /// 语言下拉里会直接露出来的那些名字（各语言自己的写法）
    const LABELS: &[&str] = &[
        "中文",
        "繁體中文",
        "English",
        "日本語",
        "한국어",
        "Русский",
        "Українська",
        "Беларуская",
        "Српски",
        "Македонски",
        "Български",
        "Ελληνικά",
        "العربية",
        "فارسی",
        "اردو",
        "سنڌي",
        "ئۇيغۇرچە",
        "کوردیی ناوەندی",
        "پښتو",
        "עברית",
        "ייִדיש",
        "ไทย",
        "ລາວ",
        "မြန်မာ",
        "བོད་སྐད",
        "Հայերեն",
        "ქართული",
        "Türkçe",
        "Čeština",
        "Şğİı",
        "Қазақша (Кирилл)",
        "Tiếng Việt",
        "Kreyòl Ayisyen",
        "Norsk (nynorsk)",
        "Basa Jawa",
    ];

    fn font_bytes() -> Vec<(String, Vec<u8>)> {
        let mut out = Vec::new();
        for (path, _index) in candidates().into_iter().chain(fallbacks()) {
            if !std::path::Path::new(path).exists() {
                continue;
            }
            if let Some(b) = read_face(path) {
                out.push((path.to_string(), b));
            }
        }
        out
    }

    #[test]
    fn system_fonts_cover_all_language_labels() {        let fonts = font_bytes();
        assert!(!fonts.is_empty(), "一个字体都没找到");

        let mut missing: Vec<String> = Vec::new();
        for label in LABELS {
            let covered = fonts.iter().any(|(_p, bytes)| {
                match ttf_parser::Face::parse(bytes, 0) {
                    Ok(face) => label
                        .chars()
                        .all(|c| c.is_whitespace() || face.glyph_index(c).is_some()),
                    Err(_) => false,
                }
            });
            if !covered {
                missing.push((*label).to_string());
            }
        }
        assert!(
            missing.is_empty(),
            "这些语言名会显示成方块，需要补字体：{missing:?}"
        );
    }

    /// 波斯语译文是被「预整形」过的（Unicode 呈现形），这些码位也得有字形，
    /// 否则界面上是方块而不是字。
    #[test]
    fn system_fonts_cover_farsi_text() {
        let fonts = font_bytes();
        assert!(!fonts.is_empty(), "一个字体都没找到");

        let texts = crate::i18n::farsi_texts();

        let mut missing: Vec<String> = Vec::new();
        for (key, text) in texts {
            // egui 是逐字符回退的：每个字只要有一个字体能画就行，
            // 不必强求某一个字体覆盖整串。
            for c in text.chars().filter(|c| !c.is_whitespace()) {
                let covered = fonts.iter().any(|(_p, bytes)| {
                    ttf_parser::Face::parse(bytes, 0)
                        .map(|face| face.glyph_index(c).is_some())
                        .unwrap_or(false)
                });
                if !covered {
                    missing.push(format!("{key} → {c:?}"));
                }
            }
        }
        assert!(
            missing.is_empty(),
            "这些波斯语文案会画成方块，需要补字体：{missing:?}"
        );
    }
}
