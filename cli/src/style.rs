//! 终端样式：ANSI 颜色 / 粗体。
//!
//! 只在**对应的输出流**连着终端时启用：表格走 stdout、标题与提示走 stderr，
//! 两条流分别判断，所以 `llt query od 北京 上海 | less` 不会把转义序列灌进管道。
//! `--color always|never`、`NO_COLOR`、`CLICOLOR_FORCE` / `FORCE_COLOR` 都能覆盖判断；
//! Windows 上会尝试打开 `ENABLE_VIRTUAL_TERMINAL_PROCESSING`（失败就当作不支持）。
//!
//! 配色刻意只用基础色 + 粗体，保证在浅色和深色主题下都能看清：
//! 标题青色加粗、说明文字灰色、`[本车次]` 黄色加粗、成功绿 / 提醒黄 / 错误红。

use std::io::IsTerminal;
use std::sync::OnceLock;

// SGR 前景色
pub const RED: u8 = 31;
pub const GREEN: u8 = 32;
pub const YELLOW: u8 = 33;
pub const CYAN: u8 = 36;
/// 亮黑：多数终端里是灰色（`dim` 在 Windows Terminal 是 50% 透明，深色主题下不好认）。
pub const GRAY: u8 = 90;

/// `--color` 的取值。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum ColorMode {
    /// 按输出流是否为终端决定（默认）。
    #[default]
    Auto,
    /// 总是输出 ANSI 序列（写进文件也带着）。
    Always,
    /// 从不输出 ANSI 序列。
    Never,
}

/// 一段文字的样式：前景色 + 粗体。`PLAIN` 表示原样输出。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    fg: Option<u8>,
    bold: bool,
}

impl Style {
    pub const PLAIN: Self = Self {
        fg: None,
        bold: false,
    };

    pub const fn fg(mut self, color: u8) -> Self {
        self.fg = Some(color);
        self
    }

    pub const fn bold(mut self) -> Self {
        self.bold = true;
        self
    }

    fn codes(self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.bold {
            parts.push('1'.to_string());
        }
        if let Some(color) = self.fg {
            parts.push(color.to_string());
        }
        parts.join(";")
    }
}

/// 标题（车次 / 车站 / 站到站这类一行的主标题）。
pub const TITLE: Style = Style::PLAIN.bold().fg(CYAN);
/// 表头。
pub const HEADER: Style = Style::PLAIN.bold();
/// 次要文字：说明、单位。
pub const LABEL: Style = Style::PLAIN.fg(GRAY);
/// 表头下的分隔线。
pub const RULE: Style = Style::PLAIN.fg(GRAY);
/// 强调项：文件名、命令里的参数。
pub const ACCENT: Style = Style::PLAIN.fg(CYAN);
/// 交路串里的当前车次 `[G1]`。
pub const MARK: Style = Style::PLAIN.bold().fg(YELLOW);
/// 成功 / 提醒 / 失败。
pub const GOOD: Style = Style::PLAIN.fg(GREEN);
pub const WARN: Style = Style::PLAIN.fg(YELLOW);
pub const BAD: Style = Style::PLAIN.bold().fg(RED);

#[derive(Clone, Copy)]
struct Enabled {
    out: bool,
    err: bool,
}

static ENABLED: OnceLock<Enabled> = OnceLock::new();

/// 按 `--color` 与环境变量决定是否着色；应在打印任何内容前调用一次。
pub fn init(mode: ColorMode) {
    let enabled = detect(mode);
    if enabled.out || enabled.err {
        enable_vt();
    }
    // 已经初始化过（理论上只有测试会这样）就保持第一次的结果。
    let _ = ENABLED.set(enabled);
}

fn enabled() -> Enabled {
    *ENABLED.get_or_init(|| detect(ColorMode::Auto))
}

fn detect(mode: ColorMode) -> Enabled {
    let on = Enabled {
        out: true,
        err: true,
    };
    let off = Enabled {
        out: false,
        err: false,
    };
    let forced = env_flag("CLICOLOR_FORCE") || env_flag("FORCE_COLOR");
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    let dumb = std::env::var("TERM").is_ok_and(|term| term == "dumb");
    match mode {
        ColorMode::Always => on,
        ColorMode::Never => off,
        ColorMode::Auto if forced => on,
        ColorMode::Auto if no_color || dumb => off,
        ColorMode::Auto => Enabled {
            out: std::io::stdout().is_terminal(),
            err: std::io::stderr().is_terminal(),
        },
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var_os(name).is_some_and(|value| value != "0" && !value.is_empty())
}

/// 给 stdout 的文字上样式；未启用着色时原样返回。
pub fn out(text: impl AsRef<str>, style: Style) -> String {
    paint(text.as_ref(), style, enabled().out)
}

/// 给 stderr 的文字上样式；未启用着色时原样返回。
pub fn err(text: impl AsRef<str>, style: Style) -> String {
    paint(text.as_ref(), style, enabled().err)
}

fn paint(text: &str, style: Style, enabled: bool) -> String {
    let codes = style.codes();
    if !enabled || codes.is_empty() || text.is_empty() {
        return text.to_owned();
    }
    format!("\u{1b}[{codes}m{text}\u{1b}[0m")
}

/// Windows 控制台默认不开 ANSI 转义；best-effort 打开，失败就当不支持。
#[cfg(windows)]
fn enable_vt() {
    use std::ffi::c_void;

    const STD_OUTPUT_HANDLE: u32 = -11i32 as u32;
    const STD_ERROR_HANDLE: u32 = -12i32 as u32;
    const ENABLE_VIRTUAL_TERMINAL_PROCESSING: u32 = 0x0004;

    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> *mut c_void;
        fn GetConsoleMode(handle: *mut c_void, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: *mut c_void, mode: u32) -> i32;
    }

    for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        // SAFETY: 只调用 kernel32 的控制台模式接口，句柄来自 GetStdHandle。
        unsafe {
            let handle = GetStdHandle(which);
            let mut mode = 0u32;
            if handle.is_null() || GetConsoleMode(handle, &mut mode) == 0 {
                continue;
            }
            if mode & ENABLE_VIRTUAL_TERMINAL_PROCESSING == 0 {
                let _ = SetConsoleMode(handle, mode | ENABLE_VIRTUAL_TERMINAL_PROCESSING);
            }
        }
    }
}

#[cfg(not(windows))]
fn enable_vt() {}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试里不要依赖真实终端状态：直接比较 `paint` 的输出。
    #[test]
    fn plain_style_is_a_passthrough() {
        assert_eq!(paint("北京", Style::PLAIN, true), "北京");
        assert_eq!(paint("北京", TITLE, false), "北京");
        assert_eq!(paint("", TITLE, true), "");
    }

    #[test]
    fn enabled_style_wraps_with_sgr_and_reset() {
        assert_eq!(paint("G1", MARK, true), "\u{1b}[1;33mG1\u{1b}[0m");
        assert_eq!(paint("x", LABEL, true), "\u{1b}[90mx\u{1b}[0m");
        assert_eq!(paint("x", TITLE, true), "\u{1b}[1;36mx\u{1b}[0m");
    }
}
