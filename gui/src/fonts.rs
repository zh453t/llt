//! 中文字体与基础排版设置。
//!
//! 排版原则（两端一致）：
//!
//! * 拉丁、数字与等宽一律用 egui 自带的字体（Ubuntu-Light / Hack）：表格里数字的
//!   形态、时刻列的对齐不随平台漂；
//! * 汉字与 `→` `●` 这类符事情按平台候选表挑**一套**字体，插在 `Ubuntu-Light` 之后、
//!   emoji 字体之前——符号优先给中文文本字体，而不是给 emoji；
//! * 粗体是独立字族，且必须和正文同族（雅黑 UI ↔ 雅黑 UI Bold、苹方 ↔ 苹方 Semibold），
//!   只换字重不换字形；
//! * eframe 的 `system_fonts`（缺字时按需从系统里找）只作最后兜底：Android 上没有
//!   这条路径，所以候选表必须自己覆盖到。

use std::fs::File;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{self, FontData, FontFamily};
use llt_i18n::Locale;
use memmap2::Mmap;

/// 随包带的字体（Android 解到应用目录，见 `Platform::font_dirs`）。
///
/// 它既是 Android 的粗体（系统里只有常规体），也是符号兜底：系统 CJK 不一定有
/// `⇌`（交换按钮）这类符号，把它挂在字体链末尾，只在前面的字体都没有该字形时生效。
const BUNDLED_FONT: &str = "llt-bold.otf";

/// Android 日文粗体子集（Noto Sans CJK JP Bold 子集，随 APK 解到 `files/fonts/`；
/// 缺失时 `load_face` 返回 `None`，粗体退回日文常规体，不会拿简体中文粗体顶替出中文字形）。
#[cfg(target_os = "android")]
const BUNDLED_FONT_JA: &str = "llt-bold-jp.otf";

/// 一套中文字体：正文与**同族**粗体成对出现。
///
/// 粗体必须和正文同一族（雅黑 UI ↔ 雅黑 UI Bold、苹方 ↔ 苹方 Semibold）：只换字重、
/// 不换字形，同一行里「加粗的车次号 + 常规站名」的笔画才对得上。
struct Family {
    /// 正文：(文件名, TTC/OTC 集合里的 PostScript 名；`None` 表示文件只有一款字形)。
    regular: (&'static str, Option<&'static str>),
    /// 粗体：写法同上。
    bold: (&'static str, Option<&'static str>),
}

impl Family {
    const fn pair(
        regular: (&'static str, Option<&'static str>),
        bold: (&'static str, Option<&'static str>),
    ) -> Self {
        Self { regular, bold }
    }
}

/// 桌面（Windows / macOS / Linux）的候选表，按优先级排列。
///
/// 先找开源字体（装了就用，三个平台同一套字形），再找系统自带的（苹方 / 雅黑 / 等线）。
/// 删掉的候选：`SourceHanSansCN-Normal/Heavy`（字重在 Regular/Bold 之外再走极端，
/// 只有「装了 Normal 没装 Regular」这种组合才会命中）和 `simhei.ttf`（黑体比雅黑 Bold
/// 重一档，用来兜底粗体会让整页字重跳）。
#[cfg(not(target_os = "android"))]
const FAMILIES_ZH: &[Family] = &[
    Family::pair(
        ("SourceHanSansCN-Regular.otf", None),
        ("SourceHanSansCN-Bold.otf", None),
    ),
    Family::pair(
        ("SourceHanSansSC-Regular.otf", None),
        ("SourceHanSansSC-Bold.otf", None),
    ),
    Family::pair(
        ("NotoSansCJKsc-Regular.otf", None),
        ("NotoSansCJKsc-Bold.otf", None),
    ),
    Family::pair(
        ("NotoSansCJK-Regular.ttc", Some("NotoSansCJKsc-Regular")),
        ("NotoSansCJK-Bold.ttc", Some("NotoSansCJKsc-Bold")),
    ),
    // 苹方没有 Bold，Semibold 是它最粗的一档。
    Family::pair(
        ("PingFang.ttc", Some("PingFangSC-Regular")),
        ("PingFang.ttc", Some("PingFangSC-Semibold")),
    ),
    // 老 macOS（10.10 及更早）只有冬青黑体。
    Family::pair(
        ("Hiragino Sans GB.ttc", Some("HiraginoSansGB-W3")),
        ("Hiragino Sans GB.ttc", Some("HiraginoSansGB-W6")),
    ),
    // 微软雅黑：正文用 UI 版，粗体也挑 UI 版，两行里的字宽才对得上。
    Family::pair(
        ("msyh.ttc", Some("Microsoft YaHei UI")),
        ("msyhbd.ttc", Some("Microsoft YaHei UI Bold")),
    ),
    // Win7 的 msyh.ttc 没有 UI 那一款。
    Family::pair(("msyh.ttc", Some("Microsoft YaHei")), ("msyhbd.ttc", None)),
    // 等线：Windows 上最后的兜底。
    Family::pair(("Deng.ttf", None), ("Dengb.ttf", None)),
];

/// Android 的候选表：系统只有常规体，粗体是随 APK 带的那一份。
///
/// Android 上没有 `system_fonts`（按需系统回退不可用），所以这张表必须自己覆盖到：
/// 一张都对不上时汉字会变成豆腐块。后面几项是给预装可变字重 `NotoSansCJK-VF` 或
/// 「Noto Sans SC」分体文件的机型留的。
#[cfg(target_os = "android")]
const FAMILIES_ZH: &[Family] = &[
    Family::pair(
        ("NotoSansCJK-Regular.ttc", Some("NotoSansCJKsc-Regular")),
        (BUNDLED_FONT, None),
    ),
    Family::pair(
        ("NotoSansCJK-VF.otf.ttc", Some("NotoSansCJKsc-Regular")),
        (BUNDLED_FONT, None),
    ),
    Family::pair(("NotoSansCJKsc-Regular.otf", None), (BUNDLED_FONT, None)),
    Family::pair(("NotoSansSC-Regular.otf", None), (BUNDLED_FONT, None)),
];

/// 日文字体候选（桌面）：优先日文字形，简体中文作为缺字回退。
#[cfg(not(target_os = "android"))]
const FAMILIES_JA: &[Family] = &[
    Family::pair(
        ("SourceHanSansJP-Regular.otf", None),
        ("SourceHanSansJP-Bold.otf", None),
    ),
    Family::pair(
        ("NotoSansCJKjp-Regular.otf", None),
        ("NotoSansCJKjp-Bold.otf", None),
    ),
    Family::pair(
        ("NotoSansCJK-Regular.ttc", Some("NotoSansCJKjp-Regular")),
        ("NotoSansCJK-Bold.ttc", Some("NotoSansCJKjp-Bold")),
    ),
    Family::pair(
        ("NotoSansJP-Regular.otf", None),
        ("NotoSansJP-Bold.otf", None),
    ),
    // Windows 10/11 自带的 Yu Gothic UI；正文用 YuGothM.ttc 里的 UI Regular，粗体用
    // YuGothB.ttc 里的 UI Bold。不要选非 UI 的 YuGothic-Regular/Bold：它们 hhea 带
    // 1024 行距，egui 行盒把它算进去后，日文粗体会在行盒里明显偏上（车次号最明显）。
    Family::pair(
        ("YuGothM.ttc", Some("YuGothicUI-Regular")),
        ("YuGothB.ttc", Some("YuGothicUI-Bold")),
    ),
    // 极少数只装了非 UI 版的系统兜底。
    Family::pair(
        ("YuGothR.ttc", Some("YuGothic-Regular")),
        ("YuGothB.ttc", Some("YuGothic-Bold")),
    ),
];

/// 日文字体候选（Android）：系统 Noto CJK 的 JP face + 日文粗体子集。
#[cfg(target_os = "android")]
const FAMILIES_JA: &[Family] = &[
    Family::pair(
        ("NotoSansCJK-Regular.ttc", Some("NotoSansCJKjp-Regular")),
        (BUNDLED_FONT_JA, None),
    ),
    Family::pair(
        ("NotoSansCJK-VF.otf.ttc", Some("NotoSansCJKjp-Regular")),
        (BUNDLED_FONT_JA, None),
    ),
    Family::pair(("NotoSansCJKjp-Regular.otf", None), (BUNDLED_FONT_JA, None)),
    Family::pair(("NotoSansJP-Regular.otf", None), (BUNDLED_FONT_JA, None)),
];

/// 按界面语言挑主字族表；英文界面下中文数据仍走简体候选，日文走日文候选。
fn families_for(locale: Locale) -> &'static [Family] {
    match locale {
        Locale::Ja => FAMILIES_JA,
        Locale::ZhCn | Locale::En => FAMILIES_ZH,
    }
}

/// emoji / 图标字体：中文与符号排在它们前面，只有它们都没有的字才轮到 emoji。
const EMOJI_FONTS: [&str; 3] = ["egui-icons", "NotoEmoji-Regular", "emoji-icon-font"];

const BOLD_FAMILY_NAME: &str = "llt-bold";

/// egui 的 `RichText::strong()` 只改颜色；真正加粗需要单独的粗体字体族。
pub fn bold_family() -> FontFamily {
    FontFamily::Name(BOLD_FAMILY_NAME.into())
}

/// 装字体：按界面语言挑一套 CJK 字族（带同族粗体）与一个符号兜底，拉丁仍用 egui 自带的。
///
/// 日文界面另外挂一条简体中文回退：日文字族缺简体字时仍能显示中文原名/未译数据。
pub fn install(ctx: &egui::Context, extra_dirs: &[PathBuf], locale: Locale) {
    let dirs = search_dirs(extra_dirs);
    let mut loaded = load(&dirs, families_for(locale));
    let mut fallback = if locale == Locale::Ja {
        FAMILIES_ZH
            .iter()
            .find_map(|family| load_face(&dirs, family.regular))
    } else {
        None
    };
    // 没装任何日文字体时退回简体字族当主字体，至少不出现豆腐块。
    if loaded.regular.is_none() {
        loaded.regular = fallback.take();
    }
    let mut fonts = egui::FontDefinitions::default();
    let regular = insert_data(&mut fonts, loaded.regular.take());
    let bold = insert_data(&mut fonts, loaded.bold.take());
    let fallback = insert_data(&mut fonts, fallback);
    let symbol = insert_data(&mut fonts, loaded.symbol.take());
    ctx.set_fonts(assemble(fonts, regular, bold, fallback, symbol));
}

/// 把加载好的字体放进定义表，返回它在 `font_data` 里的键。
fn insert_data(
    fonts: &mut egui::FontDefinitions,
    slot: Option<(String, FontData)>,
) -> Option<String> {
    let (name, data) = slot?;
    fonts.font_data.insert(name.clone(), Arc::new(data));
    Some(name)
}

/// 把选中的字体插进 egui 的默认定义（纯逻辑，单测直接调）。
///
/// * 正文：插在 `Ubuntu-Light` 之后、emoji 字体之前——拉丁还是 egui 自带的，
///   汉字和 `→` `●` 这类符号先给中文文本字体，再退到 emoji（原来是 emoji 抢先）；
/// * 等宽：同样插在 `Hack` / `Ubuntu-Light` 之后，所以 ASCII 仍等宽，
///   汉字用**常规**字重（以前接的是粗体链，等宽里的汉字是粗的）；
/// * 粗体族 = [粗体] + 正文字体链：粗体字体自带拉丁时，拉丁也是真粗体，
///   缺字再按正文链继续退（包括符号兜底）；
/// * 符号兜底挂两条链的**末尾**：只在前面的字体都没有该字形时才生效。
fn assemble(
    mut fonts: egui::FontDefinitions,
    regular: Option<String>,
    bold: Option<String>,
    fallback: Option<String>,
    symbol: Option<String>,
) -> egui::FontDefinitions {
    for family in [FontFamily::Proportional, FontFamily::Monospace] {
        let chain = fonts.families.entry(family).or_default();
        if let Some(name) = &regular {
            insert_before_emoji(chain, name);
        }
        if let Some(name) = &fallback {
            insert_before_emoji(chain, name);
        }
    }
    if let Some(name) = &symbol {
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let chain = fonts.families.entry(family).or_default();
            push_unique(chain, name);
        }
    }
    // 粗体族：粗体在头，后面接整条正文链。找不到粗体时用常规体顶上
    // （宁可一样粗，也不要把标题、车次号画成另一套字形）。
    let mut chain = Vec::new();
    if let Some(name) = bold.as_ref().or(regular.as_ref()) {
        push_unique(&mut chain, name);
    }
    for name in fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default()
    {
        push_unique(&mut chain, &name);
    }
    fonts.families.insert(bold_family(), chain);
    fonts
}

/// 插在 emoji / 图标字体之前（它们一个都没有时接在末尾）。
fn insert_before_emoji(chain: &mut Vec<String>, name: &str) {
    let at = chain
        .iter()
        .position(|existing| EMOJI_FONTS.contains(&existing.as_str()))
        .unwrap_or(chain.len());
    chain.insert(at, name.to_owned());
}

fn push_unique(chain: &mut Vec<String>, name: &str) {
    if !chain.iter().any(|existing| existing == name) {
        chain.push(name.to_owned());
    }
}

/// 按候选表挑第一套能用的正文（同族粗体优先，其次同表别族粗体），外加符号兜底。
fn load(dirs: &[PathBuf], families: &[Family]) -> Loaded {
    let mut regular = None;
    let mut bold = None;
    for family in families {
        let Some(face) = load_face(dirs, family.regular) else {
            continue;
        };
        regular = Some(face);
        bold = load_face(dirs, family.bold);
        break;
    }
    if bold.is_none() {
        // 这一族只装了常规体（思源黑体常见）：拿同一语言表里别族的粗体顶上，
        // 宁可字形不同，也不要把整页的加粗全丢掉；不跨语言拿简体粗体顶日文。
        bold = families
            .iter()
            .find_map(|family| load_face(dirs, family.bold));
    }
    Loaded {
        regular,
        bold,
        // 随包的字体：Android 的粗体就是它，顺带兜住系统字体没有的符号（`⇌`）。
        symbol: load_face(dirs, (BUNDLED_FONT, None)),
    }
}

/// 一次加载下来的三个槽位：正文、粗体、符号兜底。
struct Loaded {
    regular: Option<(String, FontData)>,
    bold: Option<(String, FontData)>,
    symbol: Option<(String, FontData)>,
}

/// 在一个候选（文件 + 可选 face 名）里找一款字形。
fn load_face(dirs: &[PathBuf], (file, wanted): (&str, Option<&str>)) -> Option<(String, FontData)> {
    for dir in dirs {
        let Some(blob) = map_font(&dir.join(file)) else {
            continue;
        };
        let index = match wanted {
            None => 0,
            // 集合里没有想要的那款字形就换下一个目录 / 下一个候选，
            // 免得拿错语种或字重（苹方、Noto 都是 TTC）。
            Some(wanted) => match face_index(&blob, wanted) {
                Some(index) => index,
                None => continue,
            },
        };
        return Some((face_key(file, wanted), FontData::from_blob(blob, index)));
    }
    None
}

/// `font_data` 的键：同一份 TTC 的两个 face 必须是两个名字。
///
/// 只用文件名会让「苹方 Regular」和「苹方 Semibold」撞键：后者 `insert` 会覆盖前者，
/// 于是正文和粗体都变成 Semibold。
fn face_key(file: &str, wanted_face: Option<&str>) -> String {
    match wanted_face {
        Some(face) => format!("{file} #{face}"),
        None => file.to_owned(),
    }
}

/// 候选目录：平台给的在前（Android 随包的字体在应用目录里），然后才是系统字体目录。
fn search_dirs(extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = extra_dirs.to_vec();
    dirs.extend(font_dirs());
    dirs
}

/// 候选字体可能所在的目录（按平台）。
fn font_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();

    #[cfg(target_os = "windows")]
    {
        dirs.push(PathBuf::from(r"C:\Windows\Fonts"));
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            // 用户自己"右键安装"的字体落在这里，而不是 C:\Windows\Fonts
            dirs.push(PathBuf::from(local).join(r"Microsoft\Windows\Fonts"));
        }
    }

    #[cfg(target_os = "macos")]
    {
        dirs.push(PathBuf::from("/System/Library/Fonts"));
        dirs.push(PathBuf::from("/Library/Fonts"));
    }

    #[cfg(target_os = "android")]
    {
        // Android 没有 fontconfig，也没有 /usr/share/fonts；系统字体全在 /system/fonts。
        // 中文是 NotoSansCJK-Regular.ttc（集合里选 NotoSansCJKsc-Regular）；少数
        // 精简系统只有 NotoSansCJKsc-Regular.otf，新一点的机型用可变字重
        // NotoSansCJK-VF.otf.ttc，三者都是一套字形（候选表里各占一行）。
        dirs.push(PathBuf::from("/system/fonts"));
        dirs.push(PathBuf::from("/product/fonts"));
    }

    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android")
    ))]
    {
        for dir in [
            "/usr/share/fonts",
            "/usr/local/share/fonts",
            "/usr/share/fonts/opentype/noto",
            "/usr/share/fonts/truetype/noto",
            "/usr/share/fonts/noto-cjk",
            "/usr/share/fonts/opentype/source-han-sans",
            "/usr/share/fonts/opentype/adobe-source-han-sans",
        ] {
            dirs.push(PathBuf::from(dir));
        }
        if let Ok(home) = std::env::var("HOME") {
            dirs.push(PathBuf::from(home).join(".local/share/fonts"));
        }
    }

    dirs
}

/// 只读映射进来的字体文件。
///
/// 思源黑体常规体 8 MB、粗体再 8 MB：`fs::read` 会把整份拷进进程的**私有**堆（实测常驻
/// 多 16 MB），而映射只占文件缓存，进程只为真正读过的页付代价。
struct MappedFont(Mmap);

impl AsRef<[u8]> for MappedFont {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for MappedFont {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.0
    }
}

/// 映射一个字体文件；打不开 / 空文件时返回 `None`（按「没有这个候选」处理）。
fn map_font(path: &std::path::Path) -> Option<Arc<MappedFont>> {
    let file = File::open(path).ok()?;
    // SAFETY: 只读映射。字体装在系统字体目录里，进程跑着的时候不会被改写；即使被替换
    // （用户重装字体），映射仍然指向旧文件的内容——Windows 上被占用的文件是「延迟删除」，
    // 不会截断到 0 字节。
    let map = unsafe { Mmap::map(&file) }.ok()?;
    if map.is_empty() {
        return None;
    }
    Some(Arc::new(MappedFont(map)))
}

/// 在 TTC/OTC 集合里按 PostScript 名挑 face 序号；单字形文件返回 0。
fn face_index(bytes: &[u8], wanted: &str) -> Option<u32> {
    let wanted = normalize(wanted);
    let offsets: Vec<usize> = if bytes.starts_with(b"ttcf") {
        let count = read_u32(bytes, 8)? as usize;
        (0..count)
            .map(|i| read_u32(bytes, 12 + i * 4).map(|offset| offset as usize))
            .collect::<Option<_>>()?
    } else {
        vec![0]
    };
    offsets
        .iter()
        .enumerate()
        .find(|(_, offset)| face_has_name(bytes, **offset, &wanted))
        .map(|(index, _)| index as u32)
}

/// 某个 face 的 `name` 表里是否有包含 `wanted` 的族名/子族名。
fn face_has_name(bytes: &[u8], face_offset: usize, wanted: &str) -> bool {
    let Some(num_tables) = read_u16(bytes, face_offset + 4) else {
        return false;
    };
    for i in 0..num_tables as usize {
        let record = face_offset + 12 + i * 16;
        if bytes.get(record..record + 4) != Some(b"name") {
            continue;
        }
        let (Some(table), Some(_)) = (read_u32(bytes, record + 8), read_u32(bytes, record + 12))
        else {
            return false;
        };
        let table = table as usize;
        let (Some(count), Some(string_offset)) =
            (read_u16(bytes, table + 2), read_u16(bytes, table + 4))
        else {
            return false;
        };
        for j in 0..count as usize {
            let rec = table + 6 + j * 12;
            // nameID 2/17 是子族名，6 是 PostScript 名。
            let Some(name_id) = read_u16(bytes, rec + 6) else {
                break;
            };
            if !matches!(name_id, 2 | 6 | 17) {
                continue;
            }
            let (Some(platform), Some(len), Some(offset)) = (
                read_u16(bytes, rec),
                read_u16(bytes, rec + 8),
                read_u16(bytes, rec + 10),
            ) else {
                break;
            };
            let start = table + string_offset as usize + offset as usize;
            let Some(raw) = bytes.get(start..start + len as usize) else {
                continue;
            };
            let text = if platform == 1 {
                // Mac Roman，PostScript 名只含 ASCII。
                String::from_utf8_lossy(raw).into_owned()
            } else {
                let units: Vec<u16> = raw
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|pair| u16::from_be_bytes(*pair))
                    .collect();
                String::from_utf16_lossy(&units)
            };
            if normalize(&text).contains(wanted) {
                return true;
            }
        }
        return false;
    }
    false
}

/// 忽略大小写、空格与连字符，便于比较 "PingFang SC Semibold" 与 "PingFangSC-Semibold"。
fn normalize(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

fn read_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let pair = bytes.get(at..at + 2)?;
    Some(u16::from_be_bytes([pair[0], pair[1]]))
}

fn read_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let quad = bytes.get(at..at + 4)?;
    Some(u32::from_be_bytes([quad[0], quad[1], quad[2], quad[3]]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_ignores_spaces_and_case() {
        assert_eq!(normalize("PingFang SC Semibold"), "pingfangscsemibold");
        assert_eq!(normalize("PingFangSC-Semibold"), "pingfangscsemibold");
    }

    /// 用只含两款字形的 msyh.ttc / simsun.ttc 验证集合挑字形。
    #[test]
    fn picks_face_from_ttc() {
        let cases = [
            (r"C:\Windows\Fonts\msyh.ttc", "Microsoft YaHei UI", Some(1)),
            (r"C:\Windows\Fonts\simsun.ttc", "NSimSun", Some(1)),
            // 粗体取 UI 那款，和正文（系统回退给的 Microsoft YaHei UI）同族；
            // 非 UI 的 `Microsoft YaHei Bold` 是 index 0。
            (
                r"C:\Windows\Fonts\msyhbd.ttc",
                "Microsoft YaHei UI Bold",
                Some(1),
            ),
            (
                r"C:\Windows\Fonts\msyhbd.ttc",
                "Microsoft YaHei Bold",
                Some(0),
            ),
            // 常规体文件里不应匹配上粗体名（`contains` 不能误命中）。
            (
                r"C:\Windows\Fonts\msyh.ttc",
                "Microsoft YaHei UI Bold",
                None,
            ),
        ];
        for (path, wanted, expected) in cases {
            let Ok(bytes) = std::fs::read(path) else {
                continue; // 非 Windows 或字体未安装
            };
            assert_eq!(face_index(&bytes, wanted), expected, "{path}");
        }
    }

    fn position(chain: &[String], name: &str) -> Option<usize> {
        chain.iter().position(|existing| existing == name)
    }

    /// 正文链：拉丁还在最前，中文紧跟其后、排在 emoji / 图标字体之前。
    #[test]
    fn latin_stays_and_cjk_sits_before_the_emoji_fonts() {
        let fonts = assemble(
            egui::FontDefinitions::default(),
            Some("cjk".to_owned()),
            Some("cjk-bold".to_owned()),
            None,
            None,
        );
        let prop = fonts
            .families
            .get(&FontFamily::Proportional)
            .expect("正文族");
        assert_eq!(prop.first().map(String::as_str), Some("Ubuntu-Light"));
        let cjk = position(prop, "cjk").expect("正文链里没有中文字体");
        assert_eq!(cjk, 1, "中文应紧跟 Ubuntu-Light（emoji 之前）：{prop:?}");
        for emoji in EMOJI_FONTS {
            if let Some(at) = position(prop, emoji) {
                assert!(cjk < at, "{emoji} 排在中文前面：{prop:?}");
            }
        }

        // 等宽：ASCII 仍是 Hack，汉字跟在后面且是常规字重（不是粗体）。
        let mono = fonts.families.get(&FontFamily::Monospace).expect("等宽族");
        assert_eq!(mono.first().map(String::as_str), Some("Hack"));
        let cjk_mono = position(mono, "cjk").expect("等宽链里没有中文字体");
        assert!(cjk_mono > 0, "汉字不能顶掉 Hack：{mono:?}");
        assert!(
            cjk_mono < position(mono, "cjk-bold").unwrap_or(usize::MAX),
            "等宽里不该把粗体排在常规体前面：{mono:?}"
        );

        // 粗体族：粗体在头，后面接整条正文链（粗体缺字时继续往下退）。
        let bold = fonts.families.get(&bold_family()).expect("粗体族");
        assert_eq!(bold.first().map(String::as_str), Some("cjk-bold"));
        assert!(
            position(bold, "cjk").is_some(),
            "粗体族应接上正文链：{bold:?}"
        );
    }

    /// 找不到粗体时用常规体顶上，且不重复挂同一份字体。
    #[test]
    fn no_bold_degrades_to_the_regular_face() {
        let fonts = assemble(
            egui::FontDefinitions::default(),
            Some("cjk".to_owned()),
            None,
            None,
            None,
        );
        let bold = fonts.families.get(&bold_family()).expect("粗体族");
        assert_eq!(bold.first().map(String::as_str), Some("cjk"));
        assert_eq!(bold.iter().filter(|name| *name == "cjk").count(), 1);
    }

    /// 符号兜底挂两条链的**末尾**：前面所有字体都没这个字形时才轮到它。
    #[test]
    fn symbol_fallback_goes_last() {
        let fonts = assemble(
            egui::FontDefinitions::default(),
            Some("cjk".to_owned()),
            Some("cjk-bold".to_owned()),
            None,
            Some("bundled".to_owned()),
        );
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            let chain = fonts.families.get(&family).expect("字族");
            assert_eq!(
                chain.last().map(String::as_str),
                Some("bundled"),
                "{family:?}: {chain:?}"
            );
        }
    }

    /// 同一份 TTC 的两个 face 必须拿到两个键，否则后插的 Semibold 会把 Regular 覆盖掉。
    #[test]
    fn faces_of_one_file_get_distinct_keys() {
        assert_ne!(
            face_key("PingFang.ttc", Some("PingFangSC-Regular")),
            face_key("PingFang.ttc", Some("PingFangSC-Semibold")),
        );
        assert_eq!(face_key("Deng.ttf", None), "Deng.ttf");
    }

    /// 候选表里每一族的正文与粗体必须是两个不同的键，否则会互相覆盖。
    #[test]
    fn each_family_pairs_two_distinct_keys() {
        for family in FAMILIES_ZH.iter().chain(FAMILIES_JA) {
            assert_ne!(
                face_key(family.regular.0, family.regular.1),
                face_key(family.bold.0, family.bold.1),
                "{} 的粗体和正文是同一个键",
                family.regular.0
            );
        }
    }

    /// 日文界面：JP 字族在简体回退之前，符号兜底仍在最后；粗体族也先走 JP 粗体。
    #[test]
    fn ja_chain_puts_japanese_before_chinese_fallback() {
        let fonts = assemble(
            egui::FontDefinitions::default(),
            Some("ja".to_owned()),
            Some("ja-bold".to_owned()),
            Some("sc".to_owned()),
            Some("bundled".to_owned()),
        );
        let prop = fonts
            .families
            .get(&FontFamily::Proportional)
            .expect("正文族");
        let ja = position(prop, "ja").expect("没有日文字体");
        let sc = position(prop, "sc").expect("没有简体回退");
        assert!(ja < sc, "日文字体应排在简体回退之前：{prop:?}");
        assert_eq!(prop.last().map(String::as_str), Some("bundled"));
        let bold = fonts.families.get(&bold_family()).expect("粗体族");
        assert_eq!(bold.first().map(String::as_str), Some("ja-bold"));
        assert!(
            position(bold, "sc").is_some(),
            "粗体族应接上回退链：{bold:?}"
        );
    }

    #[test]
    fn locale_picks_matching_family_table() {
        let first = |locale| {
            let family = &families_for(locale)[0];
            face_key(family.regular.0, family.regular.1)
        };
        assert_eq!(first(Locale::ZhCn), first(Locale::En));
        assert_ne!(
            first(Locale::Ja),
            first(Locale::ZhCn),
            "日文候选表首位应是日文字族"
        );
    }
}
