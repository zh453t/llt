//! 无头 UI 测试的公共 Harness 构造：装好应用字体与主题，但不依赖窗口 / 数据库 / 网络。
//!
//! 字体在测试机上可能不全（尤其 Linux CI），统一允许缺字显示成 tofu，避免
//! 测试因字体环境不同而 panic；断言只看交互结果与界面树文字，不做像素截图比较。

use eframe::egui;
use egui_kittest::Harness;
use llt_i18n::Locale;

use crate::{fonts, i18n, theme};

/// 建一个离屏 Harness：固定尺寸、鼠标指针、应用主题与字体。
///
/// 全局指针类型 `theme::POINTER` 在测试进程里只写一次；这里传鼠标，
/// 与界面测试的默认口径一致。现有主题单测也会调用 `theme::install`，
/// 但它们不依赖与本模块的先后顺序，交互测试也不断言像素高度。
pub(crate) fn ui_harness<'a, State: 'a>(
    size: egui::Vec2,
    state: State,
    app: impl FnMut(&mut egui::Ui, &mut State) + 'a,
) -> Harness<'a, State> {
    Harness::builder()
        .with_size(size)
        .with_context_setup(|ctx| {
            fonts::install(ctx, &[], Locale::ZhCn);
            i18n::install(ctx, Locale::ZhCn, Locale::ZhCn);
            theme::install(ctx, theme::Pointer::Mouse);
        })
        // 缺字显示成豆腐而不是 panic：不依赖测试机装了哪套中文字体。
        .allow_missing_glyphs()
        // 输入框在应用里用 placeholder 说明用途（没有额外的 accessible label），
        // 无障碍审计不是这组交互测试的目标。
        .with_accessibility_check(false)
        .build_ui_state(app, state)
}
