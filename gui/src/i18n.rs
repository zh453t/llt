//! egui 会话里的当前语言：由配置与系统语言解析一次后写入 `ctx.data`。
//!
//! `config` 是偏好的唯一来源；这里缓存的是当帧可直接取用的已解析值，
//! 与 `theme::install` / `ctx.set_theme` 同一模式，不把语言塞进全局静态。

use eframe::egui;
use llt_i18n::{Key, Locale, text};

const LOCALE_ID: &str = "llt_i18n_locale";

fn id() -> egui::Id {
    egui::Id::unique(LOCALE_ID)
}

/// 把已解析的语言写入 egui 会话；启动时与切换语言时调用。
pub(crate) fn install(ctx: &egui::Context, locale: Locale) {
    ctx.data_mut(|data| data.insert_temp(id(), locale));
}

/// 当前会话语言；没装过时回退中文，方便裸 `egui::Context` 的测试。
pub(crate) fn locale(ctx: &egui::Context) -> Locale {
    ctx.data(|data| data.get_temp(id())).unwrap_or(Locale::ZhCn)
}

/// 从 `Ui` 取当前语言的文案。
#[allow(dead_code)]
pub(crate) fn tr(ctx: &egui::Context, key: Key) -> &'static str {
    text(key, locale(ctx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_locale_follows_install() {
        let ctx = egui::Context::default();
        assert_eq!(locale(&ctx), Locale::ZhCn, "未安装时回到中文");
        install(&ctx, Locale::Ja);
        assert_eq!(locale(&ctx), Locale::Ja);
        assert_eq!(tr(&ctx, Key::TabOd), "駅間");
        install(&ctx, Locale::En);
        assert_eq!(tr(&ctx, Key::TabOd), "Journey");
    }
}
