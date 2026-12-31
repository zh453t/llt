//! 界面偏好的持久化：`llt-gui.json`（紧挨可执行文件，绿色版可直接带走）。
//!
//! 只存「下次打开还想保留」的少量状态：当前标签页、三种查询方式的查询词、
//! 车站/站站查询的模糊开关、车次详情经由的「只看车站」与搜索历史。会话现场
//! （查询日期、选中车次、同城车站勾选、站站结果筛选）不落盘，重启后回到干净状态。
//!
//! 读写策略：
//!
//! - 读取失败一律回退默认值，绝不阻断启动；语法错的文件改名 `.bad` 留证；
//! - 写入先落临时文件再 `rename` 覆盖，避免写一半留下截断的 JSON；
//! - 所有结构体带 `#[serde(default)]`、忽略未知字段：老文件缺字段、新版加字段都不报错。

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use eframe::egui;
use eframe::wgpu;
use jiff::civil::Date;
use llt_i18n::Locale;
use serde::{Deserialize, Serialize};

use crate::history::History;

/// 配置文件默认文件名（放在可执行文件旁）。
pub const CONFIG_FILE: &str = "llt-gui.json";
/// 当前格式版本；只在未来做不兼容迁移时才会变。
pub const CONFIG_VERSION: u32 = 1;
/// 查询词的长度上限：配置是手改的，防止一个误粘贴的巨型字符串拖慢界面。
const MAX_QUERY_CHARS: usize = 32;

/// 三个标签页。
///
/// 声明顺序就是界面顺序，也是第一次启动时的默认页（站站）。
/// 落盘时用 `snake_case`（`od` / `train` / `station`），手改配置也读得懂。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tab {
    #[default]
    Od,
    Train,
    Station,
    /// 数据维护：检查更新、下载重建、备份导入导出。
    Data,
}

/// 一份完整配置。字段按标签页分组，方便以后每个页面继续加。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// 格式版本；解析时统一改写为 [`CONFIG_VERSION`]，见 [`load`]。
    pub version: u32,
    pub ui: UiSettings,
    pub train: TrainSettings,
    pub station: StationSettings,
    pub od: OdSettings,
    pub detail: DetailSettings,
    /// 数据页的启动行为（如启动时是否自动检查更新）。
    pub data: DataSettings,
    pub columns: ColumnSettings,
    /// 外观：字号 / 控件随界面缩放一起变。
    pub appearance: AppearanceSettings,
    /// 渲染：用哪个 wgpu 后端（见 [`GpuBackend`]）。
    pub render: RenderSettings,
    /// 三个查询页的最近查询（最近优先，各限 10 条）。
    pub history: History,
}

/// 与具体查询无关的界面状态。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiSettings {
    /// 上次停留的标签页。
    pub tab: Tab,
    /// 深浅色偏好（跟随系统 / 浅色 / 深色）。
    pub theme: ThemeChoice,
    /// 界面语言（跟随系统 / 中文 / English / 日本語）。
    pub locale: LocaleChoice,
    /// 桌面左侧查询栏（`query_rail`）拖出来的宽度（逻辑点，取整）。
    ///
    /// `None` = 没拖过，按窗口宽度比例（[`crate::theme::RAIL_WIDTH_RATIO`]）自适应；
    /// 有值时只在用户拖动边界时写回，窗口被动收窄的 clamp 不会覆盖它。
    pub rail_width: Option<u16>,
}

/// 界面语言偏好（落盘为 `system` / `zh-cn` / `en` / `ja`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum LocaleChoice {
    /// 跟随系统语言；探测不到时回落简体中文。
    #[default]
    #[serde(rename = "system")]
    System,
    /// 简体中文。
    #[serde(rename = "zh-cn")]
    ZhCn,
    /// English.
    #[serde(rename = "en")]
    En,
    /// 日本語.
    #[serde(rename = "ja")]
    Ja,
}

impl LocaleChoice {
    /// 按系统语言标签解析成最终界面语言。
    pub fn resolve(self, system_tag: Option<&str>) -> Locale {
        match self {
            Self::System => Locale::from_system_tag(system_tag),
            Self::ZhCn => Locale::ZhCn,
            Self::En => Locale::En,
            Self::Ja => Locale::Ja,
        }
    }
}

/// 数据语言偏好：站名、线路等数据库内容显示成哪种语言。
///
/// 目前只是配置与选择入口（P0）；数据译表在后续阶段接入，届时缺译一律回退中文原名。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataLocaleChoice {
    /// 跟随当前界面语言。
    #[default]
    #[serde(rename = "follow_ui")]
    FollowUi,
    /// 始终显示中文原名。
    #[serde(rename = "zh-cn")]
    ZhCn,
    /// English.
    #[serde(rename = "en")]
    En,
    /// 日本語.
    #[serde(rename = "ja")]
    Ja,
}

impl DataLocaleChoice {
    /// 按当前界面语言解析成最终数据语言。
    pub fn resolve(self, ui: Locale) -> Locale {
        match self {
            Self::FollowUi => ui,
            Self::ZhCn => Locale::ZhCn,
            Self::En => Locale::En,
            Self::Ja => Locale::Ja,
        }
    }
}

/// 外观：一档「界面缩放」，再加一档「表格行高」。
///
/// 用整数百分比而不是 f32：配置结构体保持 `Eq`，手改文件也直观。
/// 两个百分比是相乘关系：最终高度 = 基准 × 行高% × 缩放%。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearanceSettings {
    /// 100 = 默认；允许 80–160，超出范围按 100 处理。
    pub scale_percent: u16,
    /// 表格行高，100 = 默认；允许 90–180，超出范围按 100 处理。
    ///
    /// 只动行距不动字号，且不会矮到压字（见 `theme::row_height` 的下限）。
    pub row_percent: u16,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            scale_percent: 100,
            row_percent: 100,
        }
    }
}

impl AppearanceSettings {
    /// 配置里的百分比 → 可用的缩放系数（坏值回到 100%）。
    pub fn scale(&self) -> f32 {
        if (80..=160).contains(&self.scale_percent) {
            f32::from(self.scale_percent) / 100.0
        } else {
            1.0
        }
    }

    /// 表格行高的百分比（90–180，坏值回到 100）。
    pub fn row_percent(&self) -> u16 {
        if (90..=180).contains(&self.row_percent) {
            self.row_percent
        } else {
            100
        }
    }
}

/// 渲染相关（`render` 段）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RenderSettings {
    /// 用哪个 wgpu 后端。
    pub backend: GpuBackend,
}

/// 用哪个 wgpu 后端（`render.backend`）。
///
/// wgpu 的默认做法是把 Vulkan / DX12 / GL **全部**实例化，每个后端的驱动都会起来，
/// 各自占几十 MB 私有内存（本机实测：三个全开 365 MB、只开 Vulkan 278 MB、只开 GL 253 MB），
/// 而界面只会用一个。所以缺省 `auto`：桌面按 [`crate::GpuPick`] 的顺序探测，只启用命中的那个。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GpuBackend {
    /// 按平台给的顺序探测（桌面 DX12 → Vulkan → GL）；Android 交给 wgpu。
    #[default]
    Auto,
    /// 只开 Vulkan。
    Vulkan,
    /// 只开 Direct3D 12（Windows）：没装 Vulkan 驱动、远程桌面时靠它，还能退到 WARP。
    Dx12,
    /// 只开 OpenGL：驱动堆最小，但要求显卡厂商的 GL 3.3 驱动（远程桌面 / 裸机无驱动不可用）。
    Gl,
}

impl GpuBackend {
    /// 钉死的后端；`Auto` 返回 `None`，由平台策略（[`crate::GpuPick`]）决定。
    pub fn pinned(self) -> Option<wgpu::Backends> {
        match self {
            Self::Auto => None,
            Self::Vulkan => Some(wgpu::Backends::VULKAN),
            Self::Dx12 => Some(wgpu::Backends::DX12),
            Self::Gl => Some(wgpu::Backends::GL),
        }
    }
}

/// 深浅色偏好。落盘用 `snake_case`：`system` / `light` / `dark`。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeChoice {
    pub fn preference(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }
}

/// 表格自定义列：每张表一份「显示哪些列」，`None` = 按窗口宽度自动（默认）。
///
/// 存的是列名（`status` / `code` / `from` …，见 [`crate::columns`]）：手写配置可读，
/// 认不出的名字解析时直接丢掉，不会让整份配置回退默认值。列的顺序由代码固定，
/// 这里只表达「显示/不显示」。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnSettings {
    /// 站站结果表。
    pub od: Option<Vec<String>>,
    /// 车次结果表。
    pub train: Option<Vec<String>>,
    /// 车站结果表。
    pub station: Option<Vec<String>>,
    /// 车次详情里的停站表。
    pub stops: Option<Vec<String>>,
    /// 每张表拖出来的列宽，与上面四个字段一一对应。
    pub widths: ColumnWidths,
}

/// 一张表拖出来的列宽。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnWidth {
    /// 记下宽度时的布局宽度（逻辑点 ×2，与 `app::column_viewport_of` 同一口径）。
    ///
    /// 结果表用的是「不含右侧临时面板」的宽度（`app::table_layout_width`）：打开 / 关闭详情
    /// 不会让它们重排，下次启动也照旧套用。窗口尺寸真变了就不再套旧列宽：按旧宽度排出来的表
    /// 在新宽度下要么填不满、要么撑出横向滚动条，不如重新自适应一遍。
    pub viewport: i32,
    /// 每列宽度（逻辑点，取整），与那张表当前的列一一对应。
    pub widths: Vec<u16>,
}

/// 各表的列宽，分开存：改一张表的列不会动到别的表。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColumnWidths {
    pub od: Option<ColumnWidth>,
    pub train: Option<ColumnWidth>,
    pub station: Option<ColumnWidth>,
    pub stops: Option<ColumnWidth>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrainSettings {
    pub query: String,
    /// 车次页的查询日期；`None` = 今天（每次启动重新取，早于今天的一律回到今天）。
    pub date: Option<Date>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StationSettings {
    pub query: String,
    pub fuzzy: bool,
    /// 车站页的查询日期；`None` = 今天。
    pub date: Option<Date>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OdSettings {
    pub from: String,
    pub to: String,
    pub fuzzy: bool,
    /// 站站是否查 12306 在线实时票价 / 余票；默认关闭（纯离线）。
    /// 老配置里的 `online_fares` 仍读得进来。
    #[serde(alias = "online_fares")]
    pub online: bool,
    /// 站站页的查询日期；`None` = 今天。
    pub date: Option<Date>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DetailSettings {
    /// 经由是否只看车站。默认开（与界面初始值一致）。
    pub via_stations_only: bool,
}

impl Default for DetailSettings {
    fn default() -> Self {
        Self {
            via_stations_only: true,
        }
    }
}

/// 数据页的启动行为与数据显示语言。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DataSettings {
    /// 启动时静默检查线上数据版本；默认 true（与原有行为一致）。
    /// 关掉只是省一次启动请求，设置页里仍可手动「检查更新」。
    pub check_on_startup: bool,
    /// 数据库内容（站名、线路等）的显示语言。
    pub locale: DataLocaleChoice,
}

impl Default for DataSettings {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            locale: DataLocaleChoice::default(),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            ui: UiSettings::default(),
            train: TrainSettings::default(),
            station: StationSettings::default(),
            od: OdSettings::default(),
            detail: DetailSettings::default(),
            data: DataSettings::default(),
            columns: ColumnSettings::default(),
            appearance: AppearanceSettings::default(),
            render: RenderSettings::default(),
            history: History::default(),
        }
    }
}

/// 读取配置。
///
/// 返回 `(配置, 可选提示)`：文件不存在是最常见的情况，静默用默认值；
/// 读不了或解析不了时附带一句给界面显示的话（调用方负责展示，不阻断启动）。
pub fn load(path: &Path) -> (Settings, Option<String>) {
    load_with_locale(path, Locale::ZhCn)
}

/// 与 [`load`] 相同，但把读取/解析失败的提示按 `locale` 输出。
pub fn load_with_locale(path: &Path, locale: Locale) -> (Settings, Option<String>) {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return (Settings::default(), None),
        Err(err) => {
            return (
                Settings::default(),
                Some(
                    llt_i18n::text(llt_i18n::Key::ConfigReadFailed, locale)
                        .replace("{path}", &path.display().to_string())
                        .replace("{error}", &err.to_string()),
                ),
            );
        }
    };

    match serde_json::from_str::<Settings>(&text) {
        Ok(mut settings) => {
            settings.version = CONFIG_VERSION;
            settings.clamp_queries();
            settings.history.sanitize();
            (settings, None)
        }
        Err(err) => {
            // 坏文件改名留证，避免下一次写盘直接盖掉现场。
            let abandoned = path.with_extension("json.bad");
            let _ = fs::rename(path, &abandoned);
            (
                Settings::default(),
                Some(
                    llt_i18n::text(llt_i18n::Key::ConfigParseFailed, locale)
                        .replace("{path}", &path.display().to_string())
                        .replace("{abandoned}", &abandoned.display().to_string())
                        .replace("{error}", &err.to_string()),
                ),
            )
        }
    }
}

/// 只读出 `ui.locale`。
///
/// 建窗口之前就要用它算本地化后的窗口标题；与 [`load_backend`] 一样**没有副作用**：
/// 不改名坏文件、不出提示、缺字段用默认值，真正的解析与告警仍由 [`load`] 负责。
pub fn load_ui_locale(path: &Path) -> LocaleChoice {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct UiOnly {
        locale: LocaleChoice,
    }
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct Root {
        ui: UiOnly,
    }

    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Root>(&text).ok())
        .map(|root| root.ui.locale)
        .unwrap_or_default()
}

/// 只读出 `render.backend`。
///
/// 建窗口之前就得知道用哪个后端（设备一建就不能换），而配置是在 `LltApp::new` 里才正式
/// 解析的，所以这里先单独读一项。与 [`load`] 不同：**没有副作用**——不改名坏文件、不出提示、
/// 缺字段就用默认值，真正的解析与告警仍由 `LltApp::new` 里那次 [`load`] 负责。
pub fn load_backend(path: &Path) -> GpuBackend {
    #[derive(Deserialize, Default)]
    #[serde(default)]
    struct BackendOnly {
        render: RenderSettings,
    }

    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<BackendOnly>(&text).ok())
        .map(|only| only.render.backend)
        .unwrap_or_default()
}

/// 写入配置：先写 `llt-gui.json.tmp` 再改名覆盖。
pub fn save(path: &Path, settings: &Settings) -> io::Result<()> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        fs::create_dir_all(dir)?;
    }
    let body = serde_json::to_vec_pretty(settings)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let tmp = path.with_extension("json.tmp");
    if let Err(err) = fs::write(&tmp, body) {
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    fs::rename(&tmp, path).inspect_err(|_| {
        let _ = fs::remove_file(&tmp);
    })
}

/// 解析配置路径：`--config` → `$LLT_CONFIG` → 可执行文件旁 → 当前目录。
///
/// 放在 exe 旁是「绿色版」语义：整个目录复制走，配置和数据库一起跟过去。
/// 只读目录（Program Files、只读共享盘）用 `--config` 或 `$LLT_CONFIG` 指到别处，
/// 写不进去时界面只提示一次，不影响使用。
pub fn resolve(
    explicit: Option<&Path>,
    env: Option<&Path>,
    exe_dir: Option<&Path>,
    cwd: &Path,
) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Some(path) = env {
        return path.to_path_buf();
    }
    exe_dir.unwrap_or(cwd).join(CONFIG_FILE)
}

/// 实际使用的配置路径（读取环境变量与可执行文件位置）。
pub fn resolve_path(explicit: Option<&Path>) -> PathBuf {
    let env = env::var_os("LLT_CONFIG")
        .map(PathBuf::from)
        .filter(|path| !path.as_os_str().is_empty());
    let exe_dir = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    resolve(explicit, env.as_deref(), exe_dir.as_deref(), &cwd)
}

impl Settings {
    /// 查询词截断到 [`MAX_QUERY_CHARS`]，其余原样保留（不 trim，避免吃掉用户输入）。
    fn clamp_queries(&mut self) {
        for field in [
            &mut self.train.query,
            &mut self.station.query,
            &mut self.od.from,
            &mut self.od.to,
        ] {
            if field.chars().count() > MAX_QUERY_CHARS {
                *field = field.chars().take(MAX_QUERY_CHARS).collect();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 每个测试独占一个临时目录（与 `lltdb::path` 的测试写法一致，不引额外依赖）。
    fn tempdir() -> PathBuf {
        let dir = env::temp_dir().join(format!(
            "llt-gui-config-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample() -> Settings {
        Settings {
            version: CONFIG_VERSION,
            appearance: AppearanceSettings {
                scale_percent: 125,
                row_percent: 120,
            },
            ui: UiSettings {
                tab: Tab::Station,
                theme: ThemeChoice::Dark,
                locale: LocaleChoice::En,
                rail_width: Some(420),
            },
            train: TrainSettings {
                query: "G1".to_owned(),
                date: Some(jiff::civil::date(2026, 11, 8)),
            },
            station: StationSettings {
                query: "北京".to_owned(),
                fuzzy: true,
                date: None,
            },
            od: OdSettings {
                from: "北京".to_owned(),
                to: "上海".to_owned(),
                fuzzy: true,
                online: true,
                date: Some(jiff::civil::date(2026, 12, 24)),
            },
            detail: DetailSettings {
                via_stations_only: false,
            },
            data: DataSettings {
                check_on_startup: false,
                locale: DataLocaleChoice::Ja,
            },
            columns: ColumnSettings {
                od: Some(vec![
                    "status".to_owned(),
                    "code".to_owned(),
                    "arrive".to_owned(),
                ]),
                train: None,
                station: Some(vec!["code".to_owned()]),
                stops: None,
                widths: ColumnWidths {
                    od: Some(ColumnWidth {
                        viewport: 861,
                        widths: vec![36, 88, 66],
                    }),
                    train: None,
                    station: None,
                    stops: None,
                },
            },
            render: RenderSettings {
                backend: GpuBackend::Gl,
            },
            history: History {
                train: vec!["G1".to_owned(), "D2".to_owned()],
                station: vec!["北京南".to_owned()],
                od: vec![crate::history::OdQuery {
                    from: "北京南".to_owned(),
                    to: "上海虹桥".to_owned(),
                }],
            },
        }
    }

    #[test]
    fn roundtrip_keeps_every_field() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        let settings = sample();
        save(&path, &settings).unwrap();

        let (loaded, warning) = load(&path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(loaded, settings);
        // 临时文件不该留在原地。
        assert!(!path.with_extension("json.tmp").exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn missing_file_is_silent_defaults() {
        let dir = tempdir();
        let (settings, warning) = load(&dir.join(CONFIG_FILE));
        assert_eq!(settings, Settings::default());
        assert!(warning.is_none());
        assert!(Settings::default().detail.via_stations_only);
        assert!(Settings::default().data.check_on_startup);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn broken_json_falls_back_and_keeps_a_copy() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(&path, b"{ train: ").unwrap();

        let (settings, warning) = load(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.expect("应有提示").contains("解析失败"));
        assert!(!path.exists());
        assert!(path.with_extension("json.bad").exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn partial_file_uses_defaults_for_missing_parts() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(
            &path,
            r#"{ "train": { "query": "K54" }, "station": { "fuzzy": true } }"#,
        )
        .unwrap();

        let (settings, _) = load(&path);
        assert_eq!(settings.train.query, "K54");
        assert!(settings.station.fuzzy);
        assert!(settings.station.query.is_empty());
        // 缺 detail 段时「只看车站」保持默认的 true。
        assert!(settings.detail.via_stations_only);
        // 缺 data 段时启动检查保持默认的 true。
        assert!(settings.data.check_on_startup);
        // 缺 ui / data 段时语言回到跟随系统 / 跟随界面。
        assert_eq!(settings.ui.locale, LocaleChoice::System);
        assert_eq!(settings.data.locale, DataLocaleChoice::FollowUi);
        // 缺 ui 段时回到默认的第一页（站站）。
        assert_eq!(settings.ui.tab, Tab::Od);
        // 在线查询默认关闭，老配置文件不会突然联网。
        assert!(!settings.od.online);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn history_defaults_to_empty_and_is_sanitized_on_load() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        // 老配置没有 history 段：不影响其它字段。
        fs::write(&path, r#"{ "train": { "query": "G1" } }"#).unwrap();
        let (settings, _) = load(&path);
        assert!(settings.history.is_empty());
        assert_eq!(settings.train.query, "G1");

        // 手改过 history：空项、重复项与超出上限的条目都要清干净。
        let too_many: Vec<String> = (0..20).map(|i| format!("G{i}")).collect();
        let json = format!(
            r#"{{ "history": {{ "train": {}, "station": ["北京", "北京", "  "], "od": [{{"from":"北京","to":"上海"}},{{"from":" 北京 ","to":"上海"}}] }} }}"#,
            serde_json::to_string(&too_many).unwrap()
        );
        fs::write(&path, json).unwrap();
        let (settings, warning) = load(&path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(settings.history.train.len(), crate::history::HISTORY_LIMIT);
        assert_eq!(settings.history.station, ["北京"]);
        assert_eq!(settings.history.od.len(), 1);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn old_online_fares_key_is_read_as_online() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(&path, r#"{ "od": { "online_fares": true } }"#).unwrap();
        let (settings, _) = load(&path);
        assert!(settings.od.online, "旧配置的 online_fares 应继承为 online");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unknown_fields_and_newer_version_are_tolerated() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(
            &path,
            r#"{ "version": 99, "future": { "x": 1 }, "od": { "from": "北京", "to": "上海" } }"#,
        )
        .unwrap();

        let (settings, warning) = load(&path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(settings.od.from, "北京");
        // 版本统一改写为当前版本，避免「读到的版本」和「写回的版本」来回打架。
        assert_eq!(settings.version, CONFIG_VERSION);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn tab_is_persisted_as_snake_case() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        save(&path, &sample()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"tab\": \"station\""), "{text}");
        assert_eq!(load(&path).0.ui.tab, Tab::Station);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn locale_fields_round_trip_as_stable_codes() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        save(&path, &sample()).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"locale\": \"en\""), "{text}");
        assert!(text.contains("\"locale\": \"ja\""), "{text}");
        let (loaded, _) = load(&path);
        assert_eq!(loaded.ui.locale, LocaleChoice::En);
        assert_eq!(loaded.data.locale, DataLocaleChoice::Ja);

        fs::write(
            &path,
            r#"{ "ui": { "locale": "zh-cn" }, "data": { "locale": "follow_ui" } }"#,
        )
        .unwrap();
        let (loaded, warning) = load(&path);
        assert!(warning.is_none(), "{warning:?}");
        assert_eq!(loaded.ui.locale, LocaleChoice::ZhCn);
        assert_eq!(loaded.data.locale, DataLocaleChoice::FollowUi);
        assert_eq!(load_ui_locale(&path), LocaleChoice::ZhCn);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn locale_choices_resolve_system_and_data_fallbacks() {
        assert_eq!(
            LocaleChoice::System.resolve(Some("zh_CN.UTF-8")),
            Locale::ZhCn
        );
        assert_eq!(LocaleChoice::System.resolve(Some("en-US")), Locale::En);
        assert_eq!(LocaleChoice::System.resolve(Some("ja-JP")), Locale::Ja);
        assert_eq!(LocaleChoice::System.resolve(Some("fr-FR")), Locale::En);
        assert_eq!(LocaleChoice::System.resolve(None), Locale::ZhCn);
        assert_eq!(LocaleChoice::Ja.resolve(Some("en-US")), Locale::Ja);

        assert_eq!(DataLocaleChoice::FollowUi.resolve(Locale::Ja), Locale::Ja);
        assert_eq!(DataLocaleChoice::ZhCn.resolve(Locale::En), Locale::ZhCn);
        assert_eq!(DataLocaleChoice::En.resolve(Locale::ZhCn), Locale::En);
    }

    #[test]
    fn load_ui_locale_is_side_effect_free_for_broken_files() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(&path, b"{ broken").unwrap();
        assert_eq!(load_ui_locale(&path), LocaleChoice::System);
        assert!(path.exists(), "只读标题语言不应把坏文件改名");
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn unknown_tab_name_falls_back_to_defaults() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(
            &path,
            r#"{ "ui": { "tab": "diagram" }, "train": { "query": "G1" } }"#,
        )
        .unwrap();

        let (settings, warning) = load(&path);
        assert_eq!(settings, Settings::default());
        assert!(warning.expect("应有提示").contains("解析失败"));
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn long_queries_are_truncated() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        fs::write(
            &path,
            format!(
                r#"{{ "train": {{ "query": "{}" }} }}"#,
                "G".repeat(MAX_QUERY_CHARS + 20)
            ),
        )
        .unwrap();

        let (settings, _) = load(&path);
        assert_eq!(settings.train.query.chars().count(), MAX_QUERY_CHARS);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn appearance_scale_rejects_out_of_range() {
        let mut appearance = AppearanceSettings::default();
        assert_eq!(appearance.scale(), 1.0);
        appearance.scale_percent = 125;
        assert_eq!(appearance.scale(), 1.25);
        appearance.scale_percent = 0;
        assert_eq!(appearance.scale(), 1.0);
        appearance.scale_percent = 500;
        assert_eq!(appearance.scale(), 1.0);
    }

    #[test]
    fn appearance_row_percent_keeps_its_range() {
        let mut appearance = AppearanceSettings::default();
        assert_eq!(appearance.row_percent(), 100);
        appearance.row_percent = 90;
        assert_eq!(appearance.row_percent(), 90);
        appearance.row_percent = 180;
        assert_eq!(appearance.row_percent(), 180);
        // 超出范围按 100：宁可回到默认，也不要一个看不清的行高。
        for bad in [0, 89, 181, 1000] {
            appearance.row_percent = bad;
            assert_eq!(appearance.row_percent(), 100);
        }
    }

    #[test]
    fn save_failure_leaves_no_temp_file() {
        let dir = tempdir();
        // 父路径是个普通文件，create_dir_all 必然失败。
        let blocker = dir.join("blocked");
        fs::write(&blocker, b"x").unwrap();
        let path = blocker.join(CONFIG_FILE);

        assert!(save(&path, &Settings::default()).is_err());
        assert!(!path.with_extension("json.tmp").exists());
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn resolve_order_is_explicit_env_exe_cwd() {
        let cwd = Path::new("C:/work");
        let exe = Path::new("C:/tools");
        assert_eq!(
            resolve(
                Some(Path::new("D:/a.json")),
                Some(Path::new("D:/b.json")),
                Some(exe),
                cwd
            ),
            Path::new("D:/a.json")
        );
        assert_eq!(
            resolve(None, Some(Path::new("D:/b.json")), Some(exe), cwd),
            Path::new("D:/b.json")
        );
        assert_eq!(
            resolve(None, None, Some(exe), cwd),
            Path::new("C:/tools").join(CONFIG_FILE)
        );
        // 取不到 exe 路径时退回当前目录。
        assert_eq!(resolve(None, None, None, cwd), cwd.join(CONFIG_FILE));
    }

    #[test]
    fn backend_is_persisted_as_snake_case() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);
        save(&path, &sample()).unwrap();

        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"backend\": \"gl\""), "{text}");
        assert_eq!(load(&path).0.render.backend, GpuBackend::Gl);
        // 老配置没有 render 段：按 `auto`（探测），行为与加这一项之前一样。
        assert_eq!(Settings::default().render.backend, GpuBackend::Auto);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn load_backend_tolerates_anything() {
        let dir = tempdir();
        let path = dir.join(CONFIG_FILE);

        // 没有文件：`auto`，且不会顺手创建一份。
        assert_eq!(load_backend(&path), GpuBackend::Auto);
        assert!(!path.exists());

        // 坏 JSON：仍然是 `auto`，但**不**像 `load` 那样改名 `.bad`（无副作用）。
        fs::write(&path, b"{ render: ").unwrap();
        assert_eq!(load_backend(&path), GpuBackend::Auto);
        assert!(path.exists());

        // 手写四档都要认。
        for (text, want) in [
            ("\"auto\"", GpuBackend::Auto),
            ("\"vulkan\"", GpuBackend::Vulkan),
            ("\"dx12\"", GpuBackend::Dx12),
            ("\"gl\"", GpuBackend::Gl),
        ] {
            fs::write(&path, format!(r#"{{ "render": {{ "backend": {text} }} }}"#)).unwrap();
            assert_eq!(load_backend(&path), want);
        }

        // 认不出的后端名算解析失败（与其它字段同一条规矩）。
        fs::write(&path, r#"{ "render": { "backend": "metal" } }"#).unwrap();
        assert_eq!(load_backend(&path), GpuBackend::Auto);
        fs::remove_dir_all(dir).ok();
    }

    #[test]
    fn backend_names_map_to_wgpu_backends() {
        assert_eq!(GpuBackend::Auto.pinned(), None);
        assert_eq!(GpuBackend::Vulkan.pinned(), Some(wgpu::Backends::VULKAN));
        assert_eq!(GpuBackend::Dx12.pinned(), Some(wgpu::Backends::DX12));
        assert_eq!(GpuBackend::Gl.pinned(), Some(wgpu::Backends::GL));
    }
}
