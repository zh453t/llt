//! 系统深浅色（`Configuration.uiMode`）。
//!
//! 为什么要自己读：egui 只在 `RawInput::system_theme` 有值时才跟系统，而这个值由
//! egui-winit 从 winit 的 `Window::theme()` 取——**winit 的 Android 后端恒返回 `None`**
//! （0.30 里还是空实现）。于是「跟随系统」退到 egui 的 `fallback_theme`（默认深色）：
//! 系统浅色时界面照样是深色（真机实测）。
//!
//! 分工：Java 侧在 `onConfigurationChanged` 里把新的 `uiMode` 判成深浅色，调
//! `nativeThemeChanged(boolean)`；这里把它存进一个原子量并催一帧，界面随后在
//! `raw_input_hook` 里读到的就是新值，并补进 `RawInput::system_theme`。启动时先自己
//! 读一次，所以第一帧就是对的，不会先闪一帧深色。
//!
//! 值缓存在原子量里：界面每帧问一次也只是查个 `AtomicU8`，不过 JNI。

use std::ffi::c_void;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, OnceLock};

use android_activity::AndroidApp;
use jni::objects::JObject;
use jni::{JNIEnv, JavaVM, NativeMethod};

use llt_gui::SystemTheme;
use llt_gui::egui;

/// `Configuration.UI_MODE_NIGHT_MASK` / `UI_MODE_NIGHT_YES`（API 8 起没变过）。
const UI_MODE_NIGHT_MASK: i32 = 0x30;
const UI_MODE_NIGHT_YES: i32 = 0x20;

/// 缓存里的三种状态。
const UNKNOWN: u8 = 0;
const LIGHT: u8 = 1;
const DARK: u8 = 2;

/// 系统当前是不是深色（见上面的三种状态）。`nativeThemeChanged` 在 Java 的 UI 线程写。
static NIGHT: AtomicU8 = AtomicU8::new(UNKNOWN);

/// 界面句柄：`onConfigurationChanged` 在 Java 的 UI 线程里跑，egui 不会自己醒。
static CTX: OnceLock<egui::Context> = OnceLock::new();

fn store(dark: bool) {
    let next = if dark { DARK } else { LIGHT };
    // 旋转 / 分屏也会走 `onConfigurationChanged`，值没变就不用白催一帧。
    if NIGHT.swap(next, Ordering::Relaxed) == next {
        return;
    }
    if let Some(ctx) = CTX.get() {
        ctx.request_repaint();
    }
}

// —— Java 调过来的原生方法 ——

extern "system" fn native_theme_changed(_env: JNIEnv, _this: JObject, dark: jni::sys::jboolean) {
    store(dark != 0);
}

/// 把原生方法注册到 `MainActivity` 上，返回给界面用的句柄。
///
/// 注册失败不阻断启动：界面拿到的仍是启动时读到的值，只是系统在运行中切深浅色时
/// 不会立刻跟过去（下次重启生效）。
pub fn attach(app: &AndroidApp) -> Arc<dyn SystemTheme> {
    if let Some(dark) = read_night_mode(app) {
        store(dark);
    } else {
        eprintln!("读不到系统深浅色（uiMode），跟随系统会退回深色");
    }
    if let Err(err) = register(app) {
        eprintln!("注册深浅色回调失败（运行中切主题不会立刻跟）：{err}");
    }
    Arc::new(Theme)
}

fn register(app: &AndroidApp) -> jni::errors::Result<()> {
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
    // 与 `files.rs` 一样从 Activity 拿 `getClass()`：MainActivity 是 Java 写的子类，
    // `find_class` 里的名字在混淆 / 分包时不保证能找到。
    let class = env
        .call_method(&activity, "getClass", "()Ljava/lang/Class;", &[])?
        .l()?;
    let methods = [NativeMethod {
        name: "nativeThemeChanged".into(),
        sig: "(Z)V".into(),
        fn_ptr: native_theme_changed as *mut c_void,
    }];
    env.register_native_methods(jni::objects::JClass::from(class), &methods)
}

struct Theme;

impl SystemTheme for Theme {
    fn dark(&self) -> Option<bool> {
        match NIGHT.load(Ordering::Relaxed) {
            DARK => Some(true),
            LIGHT => Some(false),
            _ => None,
        }
    }

    fn attach_context(&self, ctx: &egui::Context) {
        let _ = CTX.set(ctx.clone());
    }
}

/// 读一次 `uiMode`：`resources.getConfiguration().uiMode & UI_MODE_NIGHT_MASK`。
///
/// 返回 `None` 是取不到（JNI 出错、字段名变了），界面保持 egui 的兜底主题。
fn read_night_mode(app: &AndroidApp) -> Option<bool> {
    let read = || -> jni::errors::Result<bool> {
        // SAFETY: `android_main` 期间这两个指针由 android-activity 保证有效。
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
        let mut env = vm.attach_current_thread()?;
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let resources = env
            .call_method(
                &activity,
                "getResources",
                "()Landroid/content/res/Resources;",
                &[],
            )?
            .l()?;
        let config = env
            .call_method(
                &resources,
                "getConfiguration",
                "()Landroid/content/res/Configuration;",
                &[],
            )?
            .l()?;
        let ui_mode = env.get_field(&config, "uiMode", "I")?.i()?;
        Ok(ui_mode & UI_MODE_NIGHT_MASK == UI_MODE_NIGHT_YES)
    };
    match read() {
        Ok(dark) => Some(dark),
        Err(err) => {
            eprintln!("读 uiMode 失败：{err}");
            None
        }
    }
}
