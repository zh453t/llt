//! 系统语言（`java.util.Locale.getDefault().toLanguageTag()`）。
//!
//! 与系统深浅色一样：egui/eframe 不提供系统语言，平台侧启动时读一次并缓存。
//! 系统切语言时 `MainActivity` 不在 `configChanges` 里，Activity 会重建，
//! 所以不需要运行中回调；应用内「跟随系统」只是用这份缓存重新解析。
//!
//! 读不到时返回 `None`，界面回落到简体中文（与没有系统语言信号的桌面环境一致）。

use std::sync::Arc;

use android_activity::AndroidApp;
use jni::JavaVM;
use jni::objects::JString;

use llt_gui::SystemLocale;

/// 读一次系统语言并缓存，返回给界面用的探针。
pub fn attach(app: &AndroidApp) -> Arc<dyn SystemLocale> {
    let tag = read_language_tag(app);
    if tag.is_none() {
        eprintln!("读不到系统语言，跟随系统会回落中文");
    }
    Arc::new(Locale { tag })
}

struct Locale {
    tag: Option<String>,
}

impl SystemLocale for Locale {
    fn language_tag(&self) -> Option<String> {
        self.tag.clone()
    }
}

/// 调 `Locale.getDefault().toLanguageTag()`；失败返回 `None`。
fn read_language_tag(app: &AndroidApp) -> Option<String> {
    // SAFETY: `android_main` 期间 VM / Activity 指针由 android-activity 保证有效。
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }.ok()?;
    let mut env = vm.attach_current_thread().ok()?;
    let class = env.find_class("java/util/Locale").ok()?;
    let default = env
        .call_static_method(class, "getDefault", "()Ljava/util/Locale;", &[])
        .ok()?
        .l()
        .ok()?;
    if default.is_null() {
        return None;
    }
    let tag = env
        .call_method(&default, "toLanguageTag", "()Ljava/lang/String;", &[])
        .ok()?
        .l()
        .ok()?;
    if tag.is_null() {
        return None;
    }
    let tag_obj = JString::from(tag);
    let text = env.get_string(&tag_obj).ok()?;
    let tag = String::from(text);
    (!tag.trim().is_empty()).then_some(tag)
}
