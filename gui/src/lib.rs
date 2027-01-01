//! `llt-gui` 的库部分：界面、配置、字体、主题，以及一个与平台无关的启动函数。
//!
//! 桌面端由 `src/main.rs` 解析命令行后调用 [`run_desktop`]；Android 端由仓库里的
//! `android/` 独立包（cdylib）调用 [`options`] + [`run_with`]，先把 APK 资源里的
//! 数据库解到应用私有目录，再把路径交给界面。方案见 `docs/android.md`。

mod app;
pub(crate) mod clock;
pub mod columns;
pub mod config;
pub mod data;
mod fares;
pub mod files;
pub mod fonts;
pub mod history;
pub(crate) mod i18n;
mod online;
pub mod route;
pub mod theme;
mod train_online;

#[cfg(test)]
pub(crate) mod test_ui;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::wgpu;

/// 平台侧（Android 的 `ime.rs`）也要用 egui 的类型，这里转出去一份。
pub use eframe::egui;

/// 默认窗口大小（逻辑点）。Android 上由系统决定尺寸，这个值不生效。
pub const DEFAULT_WINDOW_SIZE: [f32; 2] = [1600.0, 1000.0];

/// 屏幕四周被系统栏（状态栏 / 导航栏 / 刘海）遮住的宽度，单位是**物理像素**。
///
/// 桌面恒为 0；Android 的窗口是 edge-to-edge 的，顶栏会压在状态栏下面，
/// 所以要自己让开（egui-winit 只在 iOS 上填 `safe_area_insets`，界面在
/// `raw_input_hook` 里把它补进 `RawInput::safe_area_insets`）。
/// 存物理像素、用的时候再除以 `pixels_per_point`，屏幕密度变化时不会算错。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ScreenInsets {
    pub top: u32,
    pub bottom: u32,
    pub left: u32,
    pub right: u32,
}

/// 启动时怎么挑渲染后端。
///
/// wgpu 的默认做法是把 `PRIMARY | GL` 里的后端**全部**实例化：每个后端的驱动都会起来，
/// 各自占几十 MB 私有内存（本机实测：三个全开 365 MB、只开 Vulkan 278 MB、只开 GL 253 MB），
/// 而界面只会用一个。桌面因此按顺序探测，命中第一个就只启用它；Android 交给系统（驱动组合
/// 由设备决定，多探一个只会多花启动时间）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuPick {
    /// 按顺序探测适配器，只启用第一个能用的后端；一个都探不到时退回 wgpu 的默认全开。
    Probe(&'static [wgpu::Backends]),
    /// 交给 wgpu（后端全开）。
    Auto,
}

impl GpuPick {
    /// 用户能不能在设置页里挑一个固定后端。
    ///
    /// 桌面按候选探测，值得让人钉死某一个（例如显存占用小的 GL）；Android 交给系统，
    /// 不提供这项选择。
    pub fn allows_backend_choice(self) -> bool {
        matches!(self, Self::Probe(_))
    }
}

/// 桌面探测后端的顺序：DX12 → Vulkan → GL。
///
/// DX12 放最前：Windows 上默认可用，还能退到 WARP 软件光栅；更重要的是避开 Intel
/// 核显旧 Vulkan 驱动（`igvk64.dll`）在 wgpu 30.0.2 建设备时的访问违例——wgpu 给空
/// bind group layout 预建 descriptor pool，`poolSizeCount == 0` 会让 Intel 驱动直接崩溃，
/// 表现为进程一启动就退出、连窗口都不出（UHD 630 实测）。DX12 能列出适配器时根本不会
/// 初始化 Vulkan 驱动。非 Windows 没有 DX12，自然落到 Vulkan；GL 放最后（占得最少，但
/// 依赖显卡厂商的 GL 3.3 驱动）。
const DESKTOP_GPU_CANDIDATES: &[wgpu::Backends] = &[
    wgpu::Backends::DX12,
    wgpu::Backends::VULKAN,
    wgpu::Backends::GL,
];

/// 系统栏缩进的来源。
///
/// 桌面是固定值（全 0）；Android 上窗口的 `WindowInsets` 要等第一次布局后才有值，
/// `android_main` 刚被调用时拿到的是 null，软键盘弹出/收起与旋转屏幕也会改它，
/// 所以给一个回调，由界面在 `raw_input_hook` 里按需再问并写进 `RawInput`。
#[derive(Clone)]
pub enum Insets {
    Fixed(ScreenInsets),
    Probe(Arc<dyn Fn() -> ScreenInsets + Send + Sync>),
}

impl Insets {
    /// 固定缩进（桌面用）。
    pub fn fixed(insets: ScreenInsets) -> Self {
        Self::Fixed(insets)
    }

    /// 回调式缩进（Android 用）。
    pub fn probe(probe: impl Fn() -> ScreenInsets + Send + Sync + 'static) -> Self {
        Self::Probe(Arc::new(probe))
    }

    /// 是否是可反复询问的回调（Android）：键盘、导航栏、旋转都会改缩进。
    pub fn is_probe(&self) -> bool {
        matches!(self, Self::Probe(_))
    }

    /// 当前拿到的缩进；回调还没值时返回全 0。
    pub fn read(&self) -> ScreenInsets {
        match self {
            Self::Fixed(insets) => *insets,
            Self::Probe(probe) => probe(),
        }
    }
}

/// 软键盘右下角动作键的语义（对应 Android `EditorInfo.IME_ACTION_*`）。
///
/// 与焦点所在的输入框绑定：站站的出发框是「下一项」，其余查询框是「搜索」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImeAction {
    /// 「下一项」：按了把焦点交给下一个输入框（站站：出发 → 到达）。
    Next,
    /// 「搜索」：按了收起键盘。查询本来就是边打边查，结果已经在下面。
    Search,
}

/// 系统输入法送进界面的一条输入。
///
/// 桌面根本没有这个枚举：egui-winit 会把 `WindowEvent::Ime` 自己转成
/// `egui::Event::Ime`。Android 那边没有这条路（见 [`ImeBridge`]），
/// 由平台侧自己收、自己交上来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImeInput {
    /// 上屏的最终文字。中文是整词，不是逐字按键。
    Commit(String),
    /// 正在合成、还没上屏的串（拼音 / 候选状态）；空串表示合成结束。
    Preedit(String),
    /// 输入法要求删除光标前后若干字符。
    Delete { before: usize, after: usize },
    /// 回车 /「完成」。
    Enter,
    /// 软键盘右下角的动作键（下一项 / 搜索 / 完成）。
    Action(ImeAction),
    /// 用户自己把软键盘收起来了（返回键、键盘上的「收起」）。
    ///
    /// 系统只改窗口 insets，既不会通知输入法客户端，也不会让 egui 知道——输入框会
    /// 一直保持焦点，下一次重绘/点击又把键盘弹回来。平台侧报这一条，界面据此放开焦点。
    Hidden,
}

/// 平台输入法的接入点。
///
/// Android 的 `NativeActivity` 窗口里没有带 `InputConnection` 的 View，输入法只能退回
/// 「发按键」，而按键一次只带一个字符——中文要经合成、候选，最后整词 `commitText`
/// 上屏，没有 `InputConnection` 就整个丢掉。平台侧实现这个 trait，界面每帧取走事件、
/// 转成 `egui::Event` 推给输入框；桌面没有实现，传 `None` 即可。
pub trait ImeBridge: Send + Sync {
    /// 取走这一帧的上屏事件。
    fn drain(&self) -> Vec<ImeInput>;
    /// 界面里是否有输入框拿着键盘焦点。Android 靠它把输入法连接重新挂稳。
    fn set_text_focus(&self, focused: bool);
    /// 焦点没变、但用户又点了一下输入框：只把键盘叫回来，别重启输入会话。
    ///
    /// 直接再走一遍 [`Self::set_text_focus`] 会 `restartInput`，键盘会闪一下再收起。
    fn ensure_shown(&self);
    /// 已聚焦的输入框上又发生一次按下：egui 会 `interrupt_ime`，egui-winit
    /// 在帧末把它变成 `set_ime_allowed(false)+(true)`，Android 上等于真收一次键盘。
    ///
    /// 平台侧要在这一帧**同步**把这次收起标成抖动，并在 insets 报收起时立刻补回，
    /// 不要等下一帧的 [`Self::ensure_shown`]（那会看到一次明显的收弹跳跃）。
    /// 默认空实现——桌面没有这条通道。
    fn keep_shown(&self) {
        let _ = self;
    }
    /// 把界面句柄交给平台侧。
    ///
    /// 输入法上屏发生在系统自己的线程里，egui 并不知道有新输入；界面空闲时
    /// 根本不重绘，中文字要等到下一次别的事件才显示出来（实测约 1 秒）。平台侧
    /// 收到输入法事件后要用这个句柄催一帧。
    fn attach_context(&self, ctx: &egui::Context);

    /// 焦点换到另一个输入框：告诉平台侧动作键该显示「下一项」还是「搜索」。
    ///
    /// 默认空实现——桌面没有这条通道，egui-winit 自己处理输入法。
    fn set_action(&self, action: ImeAction) {
        let _ = action;
    }
}

/// 平台侧的应用级动作：返回键收完自己的页面之后，用它把控制权交回系统。
///
/// Android 上「返回」是 `activity.finish()`（左/右边缘滑动也是同一个返回事件）；
/// 桌面没有这个入口（关窗由系统标题栏负责）。
pub trait AppControl: Send + Sync {
    /// 请求退出应用。
    fn exit(&self);
}

/// 系统栏（状态栏 / 导航栏）的图标颜色。
///
/// Android 的窗口是 edge-to-edge 的：状态栏和导航栏的图标直接画在界面上面，深浅由系统
/// 决定。深色主题下系统默认的白色图标正好；浅色主题下不改就是白字白底，状态栏上的
/// 时间、信号、电量全部看不见（实测）。界面每帧把「当前是不是浅色」报一次，只在真的变了
/// 的时候过桥。桌面没有系统栏，传 `None`。
pub trait SystemBars: Send + Sync {
    /// `light = true`：界面是浅色，系统栏图标要画成深色。
    fn set_light(&self, light: bool);
}

/// 系统当前是不是深色（Android 的 `Configuration.uiMode`）。
///
/// 桌面不用它：egui-winit 把 winit 报的 `Window::theme()` 填进 `RawInput::system_theme`，
/// egui 自己就跟着系统走。Android 的 winit 后端 `theme()` 恒为 `None`（0.30 里还是空
/// 实现），「跟随系统」于是退到 egui 的兜底主题（默认深色）——系统明明是浅色，
/// 界面还是深色（真机实测）。Android 侧自己读一次，界面在 `raw_input_hook` 里把它
/// 补进 `RawInput::system_theme`。
///
/// 值由平台侧缓存（系统切换深浅色时 `onConfigurationChanged` 会报一次），界面每帧问
/// 一次也只是查一个原子量，不过 JNI。桌面传 `None`。
pub trait SystemTheme: Send + Sync {
    /// 系统当前是不是深色；读不到时 `None`（界面保持原来的兜底）。
    fn dark(&self) -> Option<bool>;

    /// 把界面句柄交给平台侧。
    ///
    /// 系统切深浅色不会经过 egui：平台侧拿到句柄后要催一帧，界面才会去问新的值。
    /// 默认空实现——桌面的系统主题由 winit 每帧自己报，没有这条通道。
    fn attach_context(&self, ctx: &egui::Context) {
        let _ = ctx;
    }
}

/// 系统界面语言探测。
///
/// 与 [`SystemTheme`] 同样的道理：egui/eframe 没有系统语言接口，Android 与桌面各自在
/// 平台侧读一次并缓存；界面只在启动或解析「跟随系统」时问一次，不逐帧过 JNI/注册表。
pub trait SystemLocale: Send + Sync {
    /// 系统语言标签（BCP-47 或 `LANG` 形式，如 `zh-CN` / `en_US.UTF-8`）；
    /// 读不到时返回 `None`，界面回落到旧默认的简体中文。
    fn language_tag(&self) -> Option<String>;
}

/// 固定值缓存：桌面启动时算一次，Android 在 `attach` 时读一次。
struct FixedSystemLocale(Option<String>);

impl SystemLocale for FixedSystemLocale {
    fn language_tag(&self) -> Option<String> {
        self.0.clone()
    }
}

/// 桌面系统语言标签。
///
/// Windows 走 `GetUserDefaultUILanguage`（系统 UI 语言，和开始菜单/设置一致；比 `LANG`
/// 环境变量可靠，也不需要新增依赖）；其它桌面先读 `LC_ALL` / `LC_MESSAGES` / `LANG`，
/// 都拿不到时返回 `None`（界面回落中文）。Android 由 `android/` 包自己注入，不走这里。
fn desktop_language_tag() -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultUILanguage() -> u16;
        }
        // SAFETY: Win32 无参查询函数，任何线程都可调用。
        let langid = unsafe { GetUserDefaultUILanguage() };
        let primary = langid & 0x03ff;
        let tag = match primary {
            0x04 => "zh-CN".to_owned(), // LANG_CHINESE
            0x09 => "en-US".to_owned(), // LANG_ENGLISH
            0x11 => "ja-JP".to_owned(), // LANG_JAPANESE
            other => format!("und-{other:04x}"),
        };
        Some(tag)
    }
    #[cfg(not(target_os = "windows"))]
    {
        for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(value) = std::env::var(key)
                && !value.trim().is_empty()
            {
                return Some(value);
            }
        }
        None
    }
}

/// 平台差异的唯一入口：界面只认这个结构体，不再各自传参。
///
/// 桌面与 Android 的差别全在这里：系统栏缩进、系统输入法、指针类型、数据目录、
/// 文件选择器、系统栏图标颜色、系统深浅色、系统语言、返回键。以后再加平台能力（剪贴板等）
/// 加字段即可，`run_with` 与 `LltApp::new` 不必再改签名。
pub struct Platform {
    /// 系统栏（状态栏 / 导航栏 / 刘海 / 软键盘）占的像素；桌面恒为 0。
    pub insets: Insets,
    /// 系统输入法通道；桌面是 `None`（egui-winit 自己处理 IME）。
    pub ime: Option<Arc<dyn ImeBridge>>,
    /// 指针类型：决定控件尺寸、点击热区。
    pub pointer: theme::Pointer,
    /// 数据页用的目录（导入备份、导出备份、构建临时目录）。
    pub dirs: data::DataDirs,
    /// 系统文件选择器；桌面是 `None`（直接读写目录）。
    pub files: Option<Arc<dyn files::FilePicker>>,
    /// 返回键 / 退出应用；桌面是 `None`。
    pub control: Option<Arc<dyn AppControl>>,
    /// 系统栏图标颜色；桌面是 `None`（没有状态栏）。
    pub bars: Option<Arc<dyn SystemBars>>,
    /// 系统深浅色；桌面是 `None`（winit 每帧把系统主题填进 `RawInput`）。
    pub system_theme: Option<Arc<dyn SystemTheme>>,
    /// 系统界面语言探测；桌面与 Android 都注入，测试可传固定值。
    pub system_locale: Option<Arc<dyn SystemLocale>>,
    /// 额外字体目录（Android 把内置的中文粗体解到应用目录，放这里；桌面为空）。
    pub font_dirs: Vec<PathBuf>,
    /// 启动时怎么挑渲染后端（桌面按候选顺序探测，Android 交给 wgpu）。
    pub gpu: GpuPick,
    /// `run_with` 填入启动时实际启用的 wgpu 后端，供设置页「渲染后端」显示。
    /// 构造 `Platform` 时先用空串，真正启动前会被覆盖。
    pub active_gpu: String,
}

impl Platform {
    /// 桌面：没有安全区、没有额外输入法通道、鼠标。
    ///
    /// 设了环境变量 `LLT_TOUCH=1` 就按触摸屏算——用来在桌面复现 Android 的
    /// 大尺寸/整页布局（窗口拉窄即可，见 `docs/android.md`）。
    pub fn desktop() -> Self {
        let pointer = if std::env::var_os("LLT_TOUCH").is_some() {
            theme::Pointer::Touch
        } else {
            theme::Pointer::Mouse
        };
        Self {
            insets: Insets::fixed(ScreenInsets::default()),
            ime: None,
            pointer,
            dirs: data::DataDirs::beside_exe(),
            files: None,
            control: None,
            bars: None,
            system_theme: None,
            system_locale: Some(Arc::new(FixedSystemLocale(desktop_language_tag()))),
            font_dirs: Vec::new(),
            gpu: GpuPick::Probe(DESKTOP_GPU_CANDIDATES),
            active_gpu: String::new(),
        }
    }
}

/// 桌面入口：解析 `--db` / `--config`，按「绿色版」语义定位数据库与配置文件。
pub fn run_desktop() -> eframe::Result {
    let args = Args::parse();
    let db_path = resolve_db_path(args.db);
    let config_path = config::resolve_path(args.config.as_deref());
    run_with(options(), db_path, config_path, Platform::desktop())
}

/// 窗口选项。桌面直接用它；Android 端拿到后只需补上 `android_app`。
///
/// 视口提示（默认尺寸、最小尺寸、按屏幕收敛）在 Android 上由 winit 忽略，
/// 不需要为两个平台各写一份。
///
/// `wgpu_options` 不在这里填：用哪个后端要看配置（`render.backend`），
/// 由 [`run_with`] 统一决定，那边才知道配置路径与平台策略。
pub fn options() -> eframe::NativeOptions {
    eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(DEFAULT_WINDOW_SIZE)
            .with_min_inner_size([480.0, 280.0])
            .with_clamp_size_to_monitor_size(true),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    }
}

/// wgpu 的配置：启用哪些后端 + 设备描述。
///
/// 设备上限取适配器自己报的值。
///
/// 默认的 `wgpu::Limits::default()` 对某些后端偏高：Android 模拟器的 SwiftShader
///  Vulkan 只给 `max_uniform_buffer_binding_size = 16 KiB`（默认要 64 KiB），
/// 照抄默认值会直接开不了设备（`Limit ... is better than allowed`）。
/// 桌面显卡的上限本来就不低于默认值，这样改不会改变桌面行为。
fn wgpu_options(backends: wgpu::Backends) -> eframe::egui_wgpu::WgpuConfiguration {
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = backends;
    setup.device_descriptor = Arc::new(|adapter| wgpu::DeviceDescriptor {
        label: Some("llt-gui"),
        required_limits: adapter.limits(),
        ..Default::default()
    });
    eframe::egui_wgpu::WgpuConfiguration {
        wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
        ..Default::default()
    }
}

/// 到底启用哪些后端：`WGPU_BACKEND` 环境变量 > 配置里钉死的 > 平台探测。
fn resolve_backends(pinned: Option<wgpu::Backends>, pick: GpuPick) -> wgpu::Backends {
    // `WGPU_BACKEND=vulkan` 是 wgpu 自己的约定，调试与量内存时用它绕开配置。
    if let Some(from_env) = wgpu::Backends::from_env() {
        return from_env;
    }
    if let Some(pinned) = pinned {
        return pinned;
    }
    match pick {
        GpuPick::Auto => default_backends(),
        GpuPick::Probe(candidates) => probe(candidates).unwrap_or_else(default_backends),
    }
}

/// wgpu / eframe 缺省那一套（能用的都开）：一个后端也探不到时退回这里，宁可多吃内存。
fn default_backends() -> wgpu::Backends {
    wgpu::Backends::PRIMARY | wgpu::Backends::GL
}

/// 按顺序找一个能列出适配器的后端，只启用它。
///
/// 探测代价是一次 `Instance` 创建 + 适配器枚举（本机约 60 ms）；相比让每个后端的驱动都
/// 初始化一遍（几百 MB），这点启动时间划算。探出来的实例用完就丢，真正给界面用的是 eframe 建的。
fn probe(candidates: &[wgpu::Backends]) -> Option<wgpu::Backends> {
    candidates.iter().copied().find(|&backends| {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        !pollster::block_on(instance.enumerate_adapters(backends)).is_empty()
    })
}

/// 用给定的路径启动界面。
///
/// 数据库与配置文件由调用方决定位置：桌面是「可执行文件旁」（绿色版），
/// Android 是应用私有目录（`internal_data_path()`），两条路径都不做隐式搜索。
/// 平台差异（安全区、输入法、指针类型、渲染后端）都在 [`Platform`] 里，桌面用
/// [`Platform::desktop`]。渲染后端在这里定下来：wgpu 设备一建就不能换，而它要等配置里的
/// `render.backend`（见 [`config::load_backend`]）与平台策略（[`GpuPick`]）一起决定。
pub fn run_with(
    mut options: eframe::NativeOptions,
    db_path: PathBuf,
    config_path: PathBuf,
    mut platform: Platform,
) -> eframe::Result {
    // 后端要在建窗口 / 建设备之前定下来，而配置是 `LltApp::new` 里才正式解析的，
    // 所以先单独把 `render.backend` 读出来（`load_backend` 无副作用，也不出提示）。
    let pinned = config::load_backend(&config_path).pinned();
    let backends = resolve_backends(pinned, platform.gpu);
    // Android 交给系统 / wgpu 自动挑后端时，`backends` 是整组默认集合（列出来像一串
    // 互不相干的 API）；只在真实启用了一个后端（桌面探测/固定，或显式配置）时报名字。
    let explicit = pinned.is_some() || wgpu::Backends::from_env().is_some();
    platform.active_gpu = if platform.gpu.allows_backend_choice() || explicit {
        backend_label(backends)
    } else {
        // 空串表示「自动选择」：不把界面语言相关的中文标签固化进状态，
        // 设置页显示时再按当前界面语言本地化。
        String::new()
    };
    options.wgpu_options = wgpu_options(backends);

    // 窗口标题在建窗口前就要按配置/系统语言定下来；只读 `ui.locale`，无副作用。
    let system_tag = platform
        .system_locale
        .as_ref()
        .and_then(|probe| probe.language_tag());
    let title_locale = config::load_ui_locale(&config_path).resolve(system_tag.as_deref());
    let title = llt_i18n::text(llt_i18n::Key::AppTitle, title_locale);

    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            Ok(Box::new(app::LltApp::new(
                cc,
                db_path,
                config_path,
                platform,
            )))
        }),
    )
}

/// 把启动时启用的一组 wgpu 后端写成人能看懂的名字，供设置页显示。
pub(crate) fn backend_label(backends: wgpu::Backends) -> String {
    let names: Vec<&str> = [
        (wgpu::Backends::VULKAN, "Vulkan"),
        (wgpu::Backends::DX12, "DX12"),
        (wgpu::Backends::METAL, "Metal"),
        (wgpu::Backends::GL, "OpenGL/GLES"),
        (wgpu::Backends::BROWSER_WEBGPU, "WebGPU"),
    ]
    .into_iter()
    .filter_map(|(flag, name)| backends.contains(flag).then_some(name))
    .collect();
    if names.is_empty() {
        llt_i18n::text(llt_i18n::Key::AppUnknown, llt_i18n::Locale::ZhCn).to_owned()
    } else {
        names.join(" / ")
    }
}

/// 命令行参数：只认两个路径，其余忽略（保持单文件绿色运行的简单性）。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Args {
    pub db: Option<PathBuf>,
    pub config: Option<PathBuf>,
}

impl Args {
    /// 支持 `--db <path>` / `--db=<path>`、`--config <path>` / `--config=<path>`。
    pub fn parse() -> Self {
        Self::parse_from(std::env::args().skip(1))
    }

    pub fn parse_from(args: impl Iterator<Item = String>) -> Self {
        let mut args = args.peekable();
        let mut parsed = Self::default();
        while let Some(arg) = args.next() {
            // 空格分隔与 `=` 分隔两种写法都认；`=` 后面为空视作没给。
            let (flag, inline) = match arg.split_once('=') {
                Some((flag, value)) => (flag, Some(value)),
                None => (arg.as_str(), None),
            };
            if !matches!(flag, "--db" | "--config") {
                continue;
            }
            let value = match inline {
                Some(value) => Some(value.to_owned()),
                // 下一个参数又是选项时不吃掉它，否则 `--config --db x` 会丢掉 `--db`。
                None => match args.peek() {
                    Some(next) if !next.trim().is_empty() && !next.starts_with("--") => args.next(),
                    _ => None,
                },
            };
            let Some(value) = value.filter(|value| !value.trim().is_empty()) else {
                continue;
            };
            if flag == "--db" {
                parsed.db = Some(PathBuf::from(value));
            } else {
                parsed.config = Some(PathBuf::from(value));
            }
        }
        parsed
    }
}

/// 解析数据库路径：`--db` → `$LLT_DB` → 可执行文件旁 → 当前目录 → 仓库 `out/timetable`。
///
/// 查找逻辑在 `lltdb::path`（与 CLI 共用一份实现）。
fn resolve_db_path(explicit: Option<PathBuf>) -> PathBuf {
    match lltdb::path::find(explicit.as_deref(), false) {
        Ok(located) => located.path,
        // 找不到时仍返回一个“预期的位置”，让界面上显示的路径有参考价值。
        Err(_) => explicit.unwrap_or_else(default_db_path),
    }
}

/// 界面上展示的默认位置：可执行文件旁。
fn default_db_path() -> PathBuf {
    exe_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(lltdb::path::DB_FILE)
}

fn exe_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Args {
        Args::parse_from(list.iter().map(|arg| (*arg).to_owned()))
    }

    #[test]
    fn parses_both_argument_spellings() {
        let parsed = args(&["--db", "a.sqlite", "--config=b.json"]);
        assert_eq!(parsed.db, Some(PathBuf::from("a.sqlite")));
        assert_eq!(parsed.config, Some(PathBuf::from("b.json")));

        let parsed = args(&["--db=c.sqlite", "--config", "d.json"]);
        assert_eq!(parsed.db, Some(PathBuf::from("c.sqlite")));
        assert_eq!(parsed.config, Some(PathBuf::from("d.json")));
    }

    #[test]
    fn ignores_unknown_and_empty_arguments() {
        assert_eq!(args(&[]).db, None);
        assert_eq!(args(&["--verbose"]).db, None);
        // 空的 `--config=` 视作没给。
        assert_eq!(args(&["--config="]).config, None);
        // 后面紧跟另一个选项时，不把它当成路径吃掉。
        let parsed = args(&["--config", "--db", "a.sqlite"]);
        assert_eq!(parsed.config, None);
        assert_eq!(parsed.db.as_deref(), Some(Path::new("a.sqlite")));
    }

    #[test]
    fn desktop_gpu_candidates_try_dx12_before_vulkan() {
        // 回归：Vulkan 排第一会让 Intel UHD 630 在 wgpu 30.0.2 建设备时直接崩溃。
        let dx12 = DESKTOP_GPU_CANDIDATES
            .iter()
            .position(|b| *b == wgpu::Backends::DX12)
            .expect("桌面候选里应有 DX12");
        let vulkan = DESKTOP_GPU_CANDIDATES
            .iter()
            .position(|b| *b == wgpu::Backends::VULKAN)
            .expect("桌面候选里应保留 Vulkan 兜底");
        assert!(dx12 < vulkan, "DX12 必须排在 Vulkan 前面");
        assert_eq!(
            DESKTOP_GPU_CANDIDATES[0],
            wgpu::Backends::DX12,
            "首选应为 DX12"
        );
    }

    #[test]
    fn backend_label_lists_enabled_backends() {
        assert_eq!(backend_label(wgpu::Backends::VULKAN), "Vulkan");
        assert_eq!(backend_label(wgpu::Backends::GL), "OpenGL/GLES");
        assert_eq!(
            backend_label(wgpu::Backends::VULKAN | wgpu::Backends::DX12),
            "Vulkan / DX12"
        );
        assert_eq!(backend_label(wgpu::Backends::empty()), "未知");
    }
}
