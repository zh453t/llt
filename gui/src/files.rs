//! 系统文件选择器（Android 的 SAF）与界面之间的接口。
//!
//! 桌面没有这一层：备份的导入导出直接读写出可执行文件旁的目录（见 [`crate::data`]）。
//! Android 上普通应用读不到别人的文件，必须走系统选择器；而选择器的结果只回得到
//! `Activity` 子类里（`onActivityResult`），所以由平台侧实现这个 trait，界面只收发事件。
//!
//! 分工：**平台负责把字节搬到本地路径**（Android 在 Java 里用 `ContentResolver` 的流，
//! 逐块过 JNI 太慢），界面只负责校验、替换和提示。平台失败只传错误码 + 原始 detail，
//! 文案由本模块按当前界面语言拼装，避免 Java 侧硬编码中文。

use std::path::{Path, PathBuf};

use llt_i18n::{Key, Locale, text};

/// 系统文件选择器失败的结构化错误码（Java 侧经 JNI 传回字符串码）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileErrorCode {
    /// 系统没有可用的文件选择器。
    NoPicker,
    /// 调不起系统文件选择器。
    OpenPickerFailed,
    /// 调不起系统保存对话框。
    OpenSaveDialogFailed,
    /// Rust 没有给导入目录。
    NoImportDir,
    /// Rust 没有给要导出的数据库路径。
    NoExportSource,
    /// 打开选中的文件失败。
    OpenFailed,
    /// 写入选中的位置失败。
    WriteFailed,
    /// 拷贝进导入目录失败。
    ImportFailed,
    /// 拷贝出到用户选择的位置失败。
    ExportFailed,
    /// 其他文件操作失败。
    Unknown,
}

impl FileErrorCode {
    /// 从 JNI 传回的 ASCII 错误码解析；不认识的码当 [`Self::Unknown`]。
    pub fn parse(code: &str) -> Self {
        match code.trim() {
            "no_picker" => Self::NoPicker,
            "open_picker_failed" => Self::OpenPickerFailed,
            "open_save_dialog_failed" => Self::OpenSaveDialogFailed,
            "no_import_dir" => Self::NoImportDir,
            "no_export_source" => Self::NoExportSource,
            "open_failed" => Self::OpenFailed,
            "write_failed" => Self::WriteFailed,
            "import_failed" => Self::ImportFailed,
            "export_failed" => Self::ExportFailed,
            _ => Self::Unknown,
        }
    }

    /// 按界面语言给出可读文案；`detail` 是平台原始异常信息（可能为空）。
    pub fn message(self, locale: Locale, detail: &str) -> String {
        let detail = detail.trim();
        let key = match self {
            Self::NoPicker => Key::FileNoPicker,
            Self::OpenPickerFailed => Key::FileOpenPickerFailed,
            Self::OpenSaveDialogFailed => Key::FileOpenSaveDialogFailed,
            Self::NoImportDir => Key::FileNoImportDir,
            Self::NoExportSource => Key::FileNoExportSource,
            Self::OpenFailed => Key::FileOpenFailed,
            Self::WriteFailed => Key::FileWriteFailed,
            Self::ImportFailed => Key::FileImportFailed,
            Self::ExportFailed => Key::FileExportFailed,
            Self::Unknown => {
                if detail.is_empty() {
                    Key::FilePickerFailed
                } else {
                    Key::FileGenericFailed
                }
            }
        };
        if matches!(self, Self::Unknown) && detail.is_empty() {
            return text(key, locale).to_owned();
        }
        let template = text(key, locale);
        if template.contains("{detail}") {
            template.replace("{detail}", detail)
        } else {
            template.to_owned()
        }
    }
}

/// 选择器回来的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileEvent {
    /// 用户选了一份备份，平台已把它复制到这个本地路径。
    Imported(PathBuf),
    /// 导出完成，`target` 是用户选的位置（给提示文案用，可能是 `content://` URI）。
    Exported(String),
    /// 用户取消。
    Cancelled,
    /// 失败：错误码 + 平台原始 detail，显示时再本地化。
    Failed {
        /// 结构化错误码。
        code: FileErrorCode,
        /// 平台 / JNI 的原始异常信息。
        detail: String,
    },
}

/// 平台文件选择器。实现必须是线程安全的：回调来自 UI 线程。
pub trait FilePicker: Send + Sync {
    /// 弹「打开」选择器；平台负责把选中的文件复制到 `dest_dir`。
    fn request_import(&self, dest_dir: &Path);
    /// 弹「保存到」选择器，把 `source` 另存为 `suggested_name`。
    fn request_export(&self, source: &Path, suggested_name: &str);
    /// 取走这一帧攒下的事件。
    fn drain(&self) -> Vec<FileEvent>;
    /// 回调发生在别的线程，egui 不会自己醒，需要句柄催一帧。
    fn attach_context(&self, ctx: &crate::egui::Context);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_codes_map_to_localized_messages() {
        assert_eq!(
            FileErrorCode::parse("no_picker").message(Locale::En, "boom"),
            "No file picker available: boom"
        );
        assert_eq!(
            FileErrorCode::parse("import_failed").message(Locale::Ja, "disk full"),
            "インポートに失敗しました：disk full"
        );
        assert_eq!(
            FileErrorCode::parse("write_failed").message(Locale::ZhCn, "ignored"),
            "无法写入所选位置"
        );
        assert_eq!(
            FileErrorCode::parse("unknown").message(Locale::ZhCn, ""),
            "文件选择失败"
        );
        assert_eq!(
            FileErrorCode::parse("unknown").message(Locale::En, "boom"),
            "File operation failed: boom"
        );
        assert_eq!(FileErrorCode::parse("whatever"), FileErrorCode::Unknown);
    }
}
