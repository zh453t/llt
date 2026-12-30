//! 「数据」页：当前库状态、检查更新、下载重建、备份的导入导出；
//! 库用不了（没有 / 结构过旧 / 打不开）时先出恢复页（[`DataPage::recovery_ui`]）。
//!
//! 这一页在桌面和 Android 上是同一份代码，差别只有目录（见 [`DataDirs`]）：
//! 桌面是「可执行文件旁」（延续绿色版的习惯），Android 是应用私有目录 +
//! 应用专属外部目录（用户能通过 USB 存取）。
//!
//! 耗时动作（联网检查、下载重建、复制 42 MB 备份）都在后台线程里跑，界面只读
//! 一份快照；任务结束时返回 `true` 表示「库变了，调用方该重开数据库」。

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align, Layout, RichText, Ui};

use lltdata::LocalState;

use crate::files::{FileEvent, FilePicker};
use lltdata::{Decision, Options, Progress, RemoteVersion};

use crate::{config, theme};

/// 数据页用到的目录。
///
/// 由平台给：桌面全是可执行文件旁；Android 的输出在私有目录、备份在应用专属
/// 外部目录（`Android/data/<包名>/files`），临时目录在 cache（没有 `/tmp`）。
#[derive(Debug, Clone, Default)]
pub struct DataDirs {
    /// 备份导入时的搜索目录。
    pub import: PathBuf,
    /// 导出备份写到这里。
    pub export: PathBuf,
    /// 构建用的临时目录父目录。
    pub temp: PathBuf,
}

impl DataDirs {
    /// 桌面：全在可执行文件旁，临时目录用系统默认。
    pub fn beside_exe() -> Self {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            import: dir.clone(),
            export: dir,
            temp: std::env::temp_dir(),
        }
    }
}

/// 投票结果：这一帧界面要不要重开数据库。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DataOutcome {
    /// 库被替换过（下载重建 / 导入备份）。
    pub reload_db: bool,
    /// 后台正在替换库文件：先把 SQLite 连接放开，否则 Windows 上改名会「拒绝访问」。
    pub close_db: bool,
}

/// 后台任务类型，只用来把文案说清楚。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TaskKind {
    Check,
    Build,
    Import,
    Export,
}

impl TaskKind {
    fn label(self) -> &'static str {
        match self {
            Self::Check => "检查更新",
            Self::Build => "下载并重建",
            Self::Import => "导入备份",
            Self::Export => "导出备份",
        }
    }
}

/// 后台线程与界面之间传递进度的小黑板。
#[derive(Default)]
struct TaskProgress {
    /// 最近几条提示（只留尾部，界面显示最后几行）。
    notes: Mutex<Vec<String>>,
    /// 下载字节数与总量。
    download: Mutex<Option<(u64, Option<u64>)>>,
}

impl TaskProgress {
    fn notes(&self) -> Vec<String> {
        self.notes
            .lock()
            .map(|notes| notes.clone())
            .unwrap_or_default()
    }

    fn download(&self) -> Option<(u64, Option<u64>)> {
        self.download.lock().ok().and_then(|value| *value)
    }
}

impl Progress for TaskProgress {
    fn note(&self, text: &str) {
        if let Ok(mut notes) = self.notes.lock() {
            notes.push(text.to_owned());
            // 只留最后 6 条：日志是给人扫一眼的，不是日志文件。
            if notes.len() > 6 {
                notes.remove(0);
            }
        }
    }

    fn download(&self, done: u64, total: Option<u64>) {
        if let Ok(mut value) = self.download.lock() {
            *value = Some((done, total));
        }
    }
}

/// 正在跑的任务。
struct Task {
    kind: TaskKind,
    progress: Arc<TaskProgress>,
    /// 任务结束时由线程 side 发回结果；用 channel 是为了避免再锁一层。
    result: Receiver<Result<TaskDone, String>>,
}

/// 任务成功后要交给界面的东西。
enum TaskDone {
    /// 检查更新拿到线上版本。
    Remote(RemoteVersion),
    /// 重建完成 / 导入完成（是否需要重开数据库）。
    Rebuilt(String),
    /// 导出完成，附落盘路径。
    Exported(PathBuf),
}

/// 上一次任务的结果（成功/失败的横幅）。
#[derive(Debug, Clone)]
struct Notice {
    ok: bool,
    text: String,
}

/// 备份目录里的一个文件。
#[derive(Debug, Clone)]
struct BackupEntry {
    path: PathBuf,
    bytes: u64,
    /// 库内版本；读不出来时为 `None`（通常意味着不是本工具的库）。
    data_version: Option<String>,
    /// 能否作为备份导入。
    importable: bool,
    /// 不能导入的原因。
    problem: Option<String>,
}

/// 「数据」页的全部状态。
pub struct DataPage {
    dirs: DataDirs,
    /// 系统文件选择器（Android）；`None` 时导入导出直接读写 [`DataDirs`]。
    picker: Option<Arc<dyn FilePicker>>,
    /// 是否已经把界面句柄交给选择器（只有 Android 需要）。
    picker_attached: bool,
    /// 当前库的状态快照（每次刷新/任务结束重读）。
    local: Option<LocalState>,
    /// 线上版本（检查过才有）。
    remote: Option<Result<RemoteVersion, String>>,
    /// 正在跑的任务。
    task: Option<Task>,
    /// 上一次任务的结果。
    notice: Option<Notice>,
    /// 备份目录里的文件。
    backups: Vec<BackupEntry>,
    /// 备份目录上次扫描的时间（避免每帧 stat）。
    scanned_at: Option<Instant>,
    /// 等待确认导入的备份。
    pending_import: Option<PathBuf>,
    /// 是否强制重建（跳过“已是最新”的判断）。
    force: bool,
}

/// 备份目录的扫描间隔：目录是用户自己往里放的，不用每帧看。
const SCAN_INTERVAL: Duration = Duration::from_secs(3);

impl DataPage {
    pub fn new(dirs: DataDirs, picker: Option<Arc<dyn FilePicker>>) -> Self {
        Self {
            dirs,
            picker,
            picker_attached: false,
            local: None,
            remote: None,
            task: None,
            notice: None,
            backups: Vec::new(),
            scanned_at: None,
            pending_import: None,
            force: false,
        }
    }

    /// 重读当前库与备份目录（启动、任务结束、切换标签页时调用）。
    pub fn refresh(&mut self, db_path: &Path) {
        self.local = if db_path.is_file() {
            Some(LocalState::read(db_path.to_path_buf()))
        } else {
            None
        };
        self.scan_backups();
    }

    /// 当前库的数据版本（导出文件名用）。
    fn data_version(&self) -> Option<&str> {
        self.local.as_ref()?.data_version.as_deref()
    }

    /// 当前库能不能用：`Some(原因)` 就表示放不进查询页（缺库 / 缺表 / 结构过旧）。
    ///
    /// 与 [`lltdata::decide`] 同一套口径，界面用它决定要不要开库：结构过旧的库
    /// `Db::open` 也能打开，之后每条查询都会在界面上报 `no such column: …`。
    pub fn local_problem(&self) -> Option<String> {
        match self.local.as_ref() {
            Some(state) => lltdata::local_problem(state),
            None => Some("本地还没有数据库".to_owned()),
        }
    }

    /// 有任务在跑时，别的会改库的按钮都要禁用。
    pub fn busy(&self) -> bool {
        self.task.is_some()
    }

    /// 启动时静默检查一次线上版本：只发一次 2 KB 的请求，不弹窗、不阻塞首帧。
    ///
    /// 结论落在 `remote` 上，界面用 [`Self::newer_data`] 判断要不要提示「发现新数据」。
    /// 拿不到版本时（离线、接口挂了）只听之任之：设置页的「更新」小节会写一句失败原因。
    pub fn check_on_startup(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.start_check(ctx);
    }

    /// 线上有没有比本地新的数据：`(本地版本, 线上版本)`。
    ///
    /// 比对口径就是 [`lltdata::RemoteVersion::data_is_newer_than`]（8 位版本号按数值比），
    /// 与「检查更新」按钮、`llt check` 给出的结论一致，界面上不会出现两套说法。
    pub fn newer_data(&self) -> Option<(&str, &str)> {
        let remote = self.remote.as_ref()?.as_ref().ok()?;
        let local = self.local.as_ref()?.data_version.as_deref()?;
        if !remote.data_is_newer_than(Some(local))? {
            return None;
        }
        remote.data_version.as_deref().map(|latest| (local, latest))
    }

    /// 取走后台任务的结果。
    ///
    /// 和 [`Self::contents`] 里那一遍是同一件事：启动时的检查、下载重建都不依赖用户
    /// 停在数据页，调用方（`LltApp::ui`）每帧也收一次，结果才不会被晾在 channel 里。
    pub fn poll(&mut self, db_path: &Path, outcome: &mut DataOutcome) {
        self.poll_task(db_path, outcome);
    }

    /// 库用不了时的唯一一页：没有库、结构过旧、打不开都落在这里。
    ///
    /// 以前结构过旧的库照样能进查询页（`Db::open` 只看三张主表在不在），之后每条查询都在
    /// 界面上甩一句 `no such column: …`——用户看不出这是「应用更新了、数据要重建」。
    /// 这一页只说清原因、给一个主按钮（下载并重建），再留「导入备份」兜底。
    pub fn recovery_ui(
        &mut self,
        ui: &mut Ui,
        db_path: &Path,
        open_error: Option<&str>,
    ) -> DataOutcome {
        let mut outcome = DataOutcome::default();
        self.pump_picker(ui.ctx(), db_path, &mut outcome);
        self.poll_task(db_path, &mut outcome);
        egui::ScrollArea::vertical()
            .id_salt("data_recovery")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                self.recovery_contents(ui, db_path, open_error, &mut outcome);
            });
        outcome
    }

    fn recovery_contents(
        &mut self,
        ui: &mut Ui,
        db_path: &Path,
        open_error: Option<&str>,
        outcome: &mut DataOutcome,
    ) {
        let missing = !db_path.is_file();
        let problem = if missing {
            None
        } else {
            // `local_problem` 说的是「库本身怎么了」；文件在、元信息也对却打不开（文件损坏、
            // 被占用）则由调用方把 `Db::open` 的原话递进来。
            self.local_problem()
                .or_else(|| open_error.map(str::to_owned))
        };
        // 结构过旧（应用升级了）与库坏了是两件事：前者只点重建，后者还得说一句「也能导入备份」。
        let stale = self
            .local
            .as_ref()
            .is_some_and(|state| state.usable() && !state.schema_current(lltdata::SCHEMA_VERSION));

        let (title, hint) = if missing {
            (
                "还没有时刻表数据",
                "下载一份数据，或导入之前的备份（.sqlite）。",
            )
        } else if stale {
            (
                "数据需要重建",
                "应用更新后旧的库不再兼容，需要重新生成一份。重建会下载数据包并写出新库，\
                 大约需要 90 MB 临时空间；界面偏好和导入过的备份都不受影响。",
            )
        } else {
            (
                "数据打不开",
                "可以重新下载一份数据覆盖它，或导入之前的备份。重建会写出新库，\
                 大约需要 90 MB 临时空间；界面偏好和导入过的备份都不受影响。",
            )
        };
        heading(ui, title);
        ui.label(body(hint));
        if let Some(problem) = &problem {
            // 结构版本这种细节用灰字：用户要的是「怎么办」，不是 v7 / v8。
            // 真打不开（SQLite 的原话）才标红，那是得看一眼的错误。
            let color = if open_error.is_some() {
                ui.visuals().error_fg_color
            } else {
                ui.visuals().weak_text_color()
            };
            ui.add_space(theme::GAP_XS);
            ui.add(egui::Label::new(meta(problem.as_str()).color(color)).wrap());
        }
        ui.add_space(theme::GAP_S);

        // 主按钮：重建。结构过旧时强制重建——版本接口说「本地更新」也不该停在坏库上。
        let busy = self.busy();
        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                let label = if missing {
                    "下载数据"
                } else {
                    "下载并重建"
                };
                let primary = egui::Button::new(
                    RichText::new(label)
                        .size(theme::FONT_BODY)
                        .color(theme::primary_text()),
                )
                .fill(theme::primary_fill(ui))
                .min_size(egui::vec2(0.0, theme::control_height()))
                .corner_radius(6);
                if ui.add(primary).clicked() {
                    self.start_build(ui.ctx(), db_path, true, true);
                    outcome.close_db = true;
                }
                if button(ui, "导入备份").clicked() {
                    self.pick_backup(ui.ctx());
                }
            });
        });
        // 线上版本由启动时的静默检查报在一行提示里（`progress_ui`），这里不再重复。
        self.progress_ui(ui);

        // 自定义路径（`--db`）：重建写的是同目录下的标准文件名，先说清楚，
        // 免得用户点完发现「还是旧库」。
        if missing
            || db_path.file_name().and_then(|name| name.to_str()) != Some(lltdata::SQLITE_FILE)
        {
            ui.add_space(theme::GAP_S);
            ui.label(
                meta(format!(
                    "重建写在 {}，文件名固定为 {}",
                    db_path.parent().unwrap_or(db_path).display(),
                    lltdata::SQLITE_FILE
                ))
                .weak(),
            );
        }
    }

    /// 数据小节的内容本体（不建滚动容器）：设置页会把几段放进同一个滚动区。
    pub fn contents(&mut self, ui: &mut Ui, db_path: &Path, outcome: &mut DataOutcome) {
        self.pump_picker(ui.ctx(), db_path, outcome);
        self.poll_task(db_path, outcome);
        if self
            .scanned_at
            .is_none_or(|at| at.elapsed() >= SCAN_INTERVAL)
        {
            self.scan_backups();
        }

        self.current_ui(ui, db_path);
        ui.add_space(theme::GAP_M);
        self.task_ui(ui, db_path, outcome);
        ui.add_space(theme::GAP_M);
        self.backup_ui(ui, db_path, outcome);
        if !self.backups.is_empty() {
            ui.add_space(theme::GAP_M);
            self.backup_list_ui(ui, db_path, outcome);
        }
        ui.add_space(theme::GAP_M);
        self.notes_ui(ui);
    }

    // ------------------------------------------------------------ 分区

    fn current_ui(&mut self, ui: &mut Ui, db_path: &Path) {
        heading(ui, "当前数据");
        match &self.local {
            Some(state) if state.usable() => {
                // 五条信息统一成「标签 + 等宽值」：标签列等宽、行高一致。
                // 原来是「数据 / 构建于」用等宽白字连排、「大小 / 位置」用灰色小字，
                // 读起来像五段互不相干的东西，路径还把「位置」单独挤成一行。
                let row = ui.text_style_height(&egui::TextStyle::Monospace) + theme::GAP_XS;
                let version = state
                    .data_version
                    .clone()
                    .unwrap_or_else(|| "未知".to_owned());
                let schema = state
                    .schema_version
                    .map(|value| format!("v{value}"))
                    .unwrap_or_else(|| "v?".to_owned());
                let built_at = state.built_at.clone().unwrap_or_else(|| "未知".to_owned());
                info_row(ui, "版本", version, row);
                info_row(ui, "结构版本", schema, row);
                info_row(ui, "构建于", built_at, row);
                info_row(ui, "大小", size_text(file_size(db_path)), row);
                info_row(ui, "位置", db_path.display().to_string(), row);
            }
            Some(state) => {
                ui.label(body("数据不完整：").color(ui.visuals().error_fg_color));
                for problem in &state.problems {
                    ui.label(meta(format!("· {problem}")));
                }
            }
            None => {
                ui.label(theme::mono(format!("还没有数据（{}）", db_path.display())));
                ui.label(meta("下载一份，或从备份里导入。"));
                if self.picker.is_none() {
                    // 桌面（绿色版）才有命令行入口，Android 上没有 argv。
                    ui.label(meta(
                        "也可以指定路径：llt-gui --db <path>，或环境变量 LLT_DB。",
                    ));
                }
            }
        }
        // 线上版本那行归「更新」小节（[`Self::remote_ui`]）：同一个结论只在页面里出现一次。
    }

    fn task_ui(&mut self, ui: &mut Ui, db_path: &Path, outcome: &mut DataOutcome) {
        heading(ui, "更新");
        let busy = self.busy();
        // 下载重建会替换库文件：任务在跑就一直别让本进程占着 SQLite。
        if matches!(
            self.task.as_ref().map(|task| task.kind),
            Some(TaskKind::Build | TaskKind::Import)
        ) {
            outcome.close_db = true;
        }

        ui.add_enabled_ui(!busy, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                if button(ui, "检查更新").clicked() {
                    self.start_check(ui.ctx());
                }
                let download_label = if self.local.is_some() {
                    "下载并重建"
                } else {
                    "下载数据"
                };
                if button(ui, download_label).clicked() {
                    let force = self.force;
                    self.start_build(ui.ctx(), db_path, true, force);
                    outcome.close_db = true;
                }
                ui.checkbox(&mut self.force, "强制重建");
            });
        });

        self.progress_ui(ui);
    }

    /// 正在跑的任务（进度条 + 最近几条提示）与上一次的结果：
    /// 数据页与恢复页共用同一块。
    fn progress_ui(&mut self, ui: &mut Ui) {
        if let Some(task) = &self.task {
            ui.add_space(theme::GAP_S);
            ui.label(body(task.kind.label()));
            if let Some((done, total)) = task.progress.download() {
                let ratio = total
                    .filter(|total| *total > 0)
                    .map(|total| done as f32 / total as f32)
                    .unwrap_or(0.0);
                let text = match total.filter(|total| *total > 0) {
                    Some(total) => format!(
                        "下载 {:.1} / {:.1} MB",
                        done as f64 / 1e6,
                        total as f64 / 1e6
                    ),
                    None => format!("下载 {:.1} MB", done as f64 / 1e6),
                };
                ui.add(egui::ProgressBar::new(ratio).text(text));
            }
            let notes = task.progress.notes();
            for note in notes.iter().rev().take(3).rev() {
                ui.label(meta(note.as_str()));
            }
            ui.ctx().request_repaint_after(Duration::from_millis(200));
        }

        if let Some(notice) = &self.notice {
            ui.add_space(theme::GAP_XS);
            let color = if notice.ok {
                ui.visuals().weak_text_color()
            } else {
                ui.visuals().error_fg_color
            };
            ui.label(meta(notice.text.as_str()).color(color));
        }

        self.remote_ui(ui);
    }

    /// 「线上数据 20261212 · 已是最新」那一行：归「更新」小节，启动时的静默检查与
    /// 「检查更新」按钮拿到的是同一份结论（口径见 [`lltdata::decide`]），
    /// 「当前数据」里不再重复一遍。
    fn remote_ui(&self, ui: &mut Ui) {
        let Some(remote) = &self.remote else {
            return;
        };
        ui.add_space(theme::GAP_XS);
        match remote {
            Ok(remote) => {
                let version = remote.data_version.as_deref().unwrap_or("未知");
                let decision = lltdata::decide(self.local.as_ref(), Some(remote), self.force);
                let text = match decision {
                    Decision::UpToDate => format!("线上数据 {version} · 已是最新"),
                    Decision::Rebuild(reason) => format!("线上数据 {version} · {reason}"),
                    Decision::LocalNewer => format!("线上数据 {version} · 本地更新"),
                };
                ui.label(meta(text));
            }
            Err(err) => {
                ui.label(
                    meta(format!("线上版本获取失败：{err}")).color(ui.visuals().error_fg_color),
                );
            }
        }
    }

    fn backup_ui(&mut self, ui: &mut Ui, db_path: &Path, outcome: &mut DataOutcome) {
        heading(ui, "备份");
        let busy = self.busy();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = theme::GAP_S;
            if button_enabled(ui, !busy, "导出").clicked() {
                self.export_backup(ui.ctx(), db_path);
            }
            if button_enabled(ui, !busy, "导入").clicked() {
                self.pick_backup(ui.ctx());
            }
        });
        if self.picker.is_none() {
            ui.label(theme::mono(format!(
                "导入目录：{}",
                self.dirs.import.display()
            )));
        }

        if let Some(path) = self.pending_import.clone() {
            ui.add_space(theme::GAP_S);
            ui.label(body(format!(
                "确认导入 {}？当前库会先备份一份。",
                file_name(&path)
            )));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                if button_enabled(ui, !busy, "确认导入").clicked() {
                    self.start_import(ui.ctx(), db_path, path.clone());
                    outcome.close_db = true;
                    self.pending_import = None;
                }
                if button(ui, "取消").clicked() {
                    self.pending_import = None;
                }
            });
        }

        // 让调用方知道库变了（导入成功时由 poll_task 设置，这里转发一次）。
        let _ = outcome;
    }

    fn backup_list_ui(&mut self, ui: &mut Ui, _db_path: &Path, _outcome: &mut DataOutcome) {
        let busy = self.busy();
        ui.add_space(theme::GAP_XS);
        let mut pick: Option<PathBuf> = None;
        for entry in &self.backups {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = theme::GAP_S;
                let version = entry
                    .data_version
                    .as_deref()
                    .map(|version| format!("数据 {version}"))
                    .unwrap_or_else(|| "版本未知".to_owned());
                ui.label(theme::mono(format!(
                    "{} · {} · {version}",
                    file_name(&entry.path),
                    size_text(entry.bytes)
                )));
                if entry.importable {
                    if button_enabled(ui, !busy, "导入").clicked() {
                        pick = Some(entry.path.clone());
                    }
                } else if let Some(problem) = &entry.problem {
                    ui.label(meta(problem.as_str()).weak());
                }
            });
        }
        if let Some(path) = pick {
            self.pending_import = Some(path);
        }
    }

    fn notes_ui(&mut self, ui: &mut Ui) {
        heading(ui, "说明");
        match self.picker {
            Some(_) => ui.label(meta("导出的是解密的 sql 数据库，导入前会自动备份当前库。")),
            None => ui.label(meta(format!(
                "备份写在 {}，拷回这里即可导入。",
                self.dirs.export.display()
            ))),
        };
        ui.label(meta("更新需要约 90 MB 临时空间。").weak());
    }

    // ------------------------------------------------------------ 动作

    fn start_check(&mut self, ctx: &egui::Context) {
        let progress = Arc::new(TaskProgress::default());
        let ver_url = lltdata::DEFAULT_VERSION_URL.to_owned();
        let progress_for_thread = Arc::clone(&progress);
        let ctx = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            progress_for_thread.note("正在查询线上版本…");
            let result = lltdata::fetch(&ver_url, Duration::from_secs(20))
                .map(TaskDone::Remote)
                .map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
            // 结果可能在任何页面上被取走（启动时的自动检查就不在数据页）：
            // 界面没有别的事件时不会自己重绘，这里催一帧去取。
            ctx.request_repaint();
        });
        self.task = Some(Task {
            kind: TaskKind::Check,
            progress,
            result: rx,
        });
    }

    /// 联网（默认）或本地重建。`force` 跳版本比对直接建，`check_version` 决定要不要先问版本。
    fn start_build(
        &mut self,
        ctx: &egui::Context,
        db_path: &Path,
        check_version: bool,
        force: bool,
    ) {
        let Some(dir) = db_path.parent().map(Path::to_path_buf) else {
            self.notice = Some(Notice {
                ok: false,
                text: format!("数据库路径没有父目录：{}", db_path.display()),
            });
            return;
        };
        let progress = Arc::new(TaskProgress::default());
        let opts = Options {
            input: None,
            out_dir: dir,
            url: None,
            ver_url: lltdata::DEFAULT_VERSION_URL.to_owned(),
            force,
            csv: false,
            check_version,
            temp_dir: Some(self.dirs.temp.clone()),
            keep_temp: false,
        };
        let progress_for_thread = Arc::clone(&progress);
        let ctx = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = lltdata::build(&opts, progress_for_thread.as_ref())
                .map(|report| {
                    TaskDone::Rebuilt(match report.skipped {
                        Some(reason) => reason,
                        None => format!(
                            "重建完成：数据 {} · 车站 {} · 车次 {}",
                            report.data_version.as_deref().unwrap_or("未知"),
                            report.stats.stations,
                            report.stats.trains
                        ),
                    })
                })
                .map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.task = Some(Task {
            kind: TaskKind::Build,
            progress,
            result: rx,
        });
    }

    /// 「导出备份」：有选择器就交给系统（用户选位置），否则写到备份目录。
    fn export_backup(&mut self, ctx: &egui::Context, db_path: &Path) {
        match self.picker.clone() {
            Some(picker) => {
                if db_path.is_file() {
                    let name = backup_name(self.data_version(), None);
                    picker.request_export(db_path, &name);
                } else {
                    self.notice = Some(Notice {
                        ok: false,
                        text: "当前没有可导出的数据库".to_owned(),
                    });
                }
            }
            None => self.start_export(ctx, db_path),
        }
    }

    /// 「导入备份」：有选择器就弹系统选择器，否则扫描导入目录让用户挑。
    fn pick_backup(&mut self, ctx: &egui::Context) {
        match self.picker.clone() {
            Some(picker) => {
                let dir = self.dirs.import.clone();
                if let Err(err) = std::fs::create_dir_all(&dir) {
                    self.notice = Some(Notice {
                        ok: false,
                        text: format!("无法准备导入目录 {}：{err}", dir.display()),
                    });
                    return;
                }
                picker.request_import(&dir);
                // 选择器开着的时候界面会一直等，催一帧让「取消」也能被画出来。
                ctx.request_repaint_after(Duration::from_millis(250));
            }
            None => {
                self.scan_backups();
                if self.backups.is_empty() {
                    let text =
                        format!("{} 下没有可导入的 .sqlite 备份", self.dirs.import.display());
                    self.notice = Some(Notice { ok: false, text });
                }
            }
        }
    }

    fn start_export(&mut self, ctx: &egui::Context, db_path: &Path) {
        let source = db_path.to_path_buf();
        let target_dir = self.dirs.export.clone();
        let version = self
            .local
            .as_ref()
            .and_then(|state| state.data_version.clone());
        let progress = Arc::new(TaskProgress::default());
        let ctx = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = export_backup(&source, &target_dir, version.as_deref())
                .map(TaskDone::Exported)
                .map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.task = Some(Task {
            kind: TaskKind::Export,
            progress,
            result: rx,
        });
    }

    fn start_import(&mut self, ctx: &egui::Context, db_path: &Path, source: PathBuf) {
        let target = db_path.to_path_buf();
        let backup_dir = self.dirs.export.clone();
        let progress = Arc::new(TaskProgress::default());
        let ctx = ctx.clone();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let result = import_backup(&source, &target, &backup_dir)
                .map(TaskDone::Rebuilt)
                .map_err(|err| format!("{err:#}"));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.task = Some(Task {
            kind: TaskKind::Import,
            progress,
            result: rx,
        });
    }

    /// 收系统文件选择器的结果。
    ///
    /// 平台侧只负责把字节搬到位：导入时已经把文件复制到导入目录，这里拿到的是一条
    /// 本地路径，走的是与「目录里挑一份」完全相同的校验与替换流程。
    fn pump_picker(&mut self, ctx: &egui::Context, db_path: &Path, outcome: &mut DataOutcome) {
        let Some(picker) = self.picker.clone() else {
            return;
        };
        if !self.picker_attached {
            picker.attach_context(ctx);
            self.picker_attached = true;
        }
        for event in picker.drain() {
            match event {
                FileEvent::Imported(path) => {
                    // 不直接相信选择器给的文件：仍按备份校验，顺便沿用自动备份。
                    self.start_import(ctx, db_path, path);
                    outcome.close_db = true;
                }
                FileEvent::Exported(target) => {
                    self.notice = Some(Notice {
                        ok: true,
                        text: format!("已导出到 {target}"),
                    });
                }
                FileEvent::Cancelled => {
                    self.notice = Some(Notice {
                        ok: true,
                        text: "已取消".to_owned(),
                    });
                }
                FileEvent::Failed(err) => {
                    self.notice = Some(Notice {
                        ok: false,
                        text: err,
                    });
                }
            }
        }
    }

    /// 取走后台任务的结果。
    fn poll_task(&mut self, db_path: &Path, outcome: &mut DataOutcome) {
        let Some(task) = &self.task else {
            return;
        };
        match task.result.try_recv() {
            Ok(result) => {
                let kind = task.kind;
                self.task = None;
                match result {
                    Ok(done) => {
                        // 检查更新的结论只写在 `remote` 上（「更新」小节那一行，
                        // 见 [`Self::remote_ui`]），不再另发一条 notice，
                        // 否则同一句话会在页面上出现两遍。
                        let text = match done {
                            TaskDone::Remote(remote) => {
                                self.remote = Some(Ok(remote));
                                None
                            }
                            TaskDone::Rebuilt(text) => Some(text),
                            TaskDone::Exported(path) => {
                                Some(format!("已导出到 {}", path.display()))
                            }
                        };
                        if let Some(text) = text {
                            self.notice = Some(Notice { ok: true, text });
                        }
                        // 下载/重建/导入都可能替换库文件；结束（含失败）后统一重开，
                        // 之前为了释放文件句柄已经把连接关了。
                        if matches!(kind, TaskKind::Build | TaskKind::Import) {
                            outcome.reload_db = true;
                        }
                    }
                    Err(err) => {
                        if matches!(kind, TaskKind::Build | TaskKind::Import) {
                            outcome.reload_db = true;
                        }
                        // 检查失败的原文也走 `remote`：「更新」小节那行换一句话，
                        // 不再与 notice 叠成两条。
                        if kind == TaskKind::Check {
                            self.remote = Some(Err(err));
                        } else {
                            self.notice = Some(Notice {
                                ok: false,
                                text: err,
                            });
                        }
                    }
                }
                self.refresh(db_path);
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.task = None;
                self.notice = Some(Notice {
                    ok: false,
                    text: "后台任务意外结束".to_owned(),
                });
                self.refresh(db_path);
            }
        }
    }

    fn scan_backups(&mut self) {
        self.scanned_at = Some(Instant::now());
        let mut entries = Vec::new();
        let Ok(dir) = std::fs::read_dir(&self.dirs.import) else {
            self.backups = entries;
            return;
        };
        for item in dir.flatten() {
            let path = item.path();
            if !path.is_file() || !is_sqlite(&path) {
                continue;
            }
            let bytes = item.metadata().map(|meta| meta.len()).unwrap_or(0);
            let state = LocalState::read(path.clone());
            let mut problem = None;
            if !state.usable() {
                problem = Some("不是本工具的库".to_owned());
            } else if !state.schema_current(lltdata::SCHEMA_VERSION) {
                problem = Some(format!(
                    "结构 v{}，需要 v{}",
                    state
                        .schema_version
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "?".to_owned()),
                    lltdata::SCHEMA_VERSION
                ));
            }
            entries.push(BackupEntry {
                path,
                bytes,
                data_version: state.data_version.clone(),
                importable: problem.is_none(),
                problem,
            });
        }
        // 新的在前：用户刚导出的那份就在顶上。
        entries.sort_by(|a, b| b.path.file_name().cmp(&a.path.file_name()));
        self.backups = entries;
    }
}

// ---------------------------------------------------------------- 文件动作

/// 把当前库复制到导出目录，文件名带数据版本与时间。
fn export_backup(
    source: &Path,
    target_dir: &Path,
    data_version: Option<&str>,
) -> anyhow::Result<PathBuf> {
    use anyhow::Context;
    if !source.is_file() {
        anyhow::bail!("当前没有可导出的数据库：{}", source.display());
    }
    std::fs::create_dir_all(target_dir)
        .with_context(|| format!("无法创建导出目录 {}", target_dir.display()))?;
    let target = target_dir.join(backup_name(data_version, None));
    let tmp = target.with_extension("sqlite.tmp");
    std::fs::copy(source, &tmp).with_context(|| format!("无法写入 {}", tmp.display()))?;
    std::fs::rename(&tmp, &target).with_context(|| format!("无法写入 {}", target.display()))?;
    Ok(target)
}

/// 导入一份备份：先校验，再把当前库另存一份，最后原子替换。
fn import_backup(source: &Path, target: &Path, backup_dir: &Path) -> anyhow::Result<String> {
    use anyhow::Context;
    let state = LocalState::read(source.to_path_buf());
    if !state.usable() {
        anyhow::bail!(
            "{} 不是可用的备份：{}",
            file_name(source),
            state.problems.join("；")
        );
    }
    if !state.schema_current(lltdata::SCHEMA_VERSION) {
        anyhow::bail!(
            "备份结构版本是 {}，当前工具需要 v{}，请重新导出一份",
            state
                .schema_version
                .map(|value| value.to_string())
                .unwrap_or_else(|| "?".to_owned()),
            lltdata::SCHEMA_VERSION
        );
    }

    if target.is_file() {
        // 备份的是**当前**库，文件名里当然要写当前库的版本，不是要导入那份的。
        let current = LocalState::read(target.to_path_buf()).data_version;
        export_backup(target, backup_dir, current.as_deref()).context("导入前备份当前库失败")?;
    }

    let tmp = target.with_extension("sqlite.tmp");
    std::fs::copy(source, &tmp).with_context(|| format!("无法写入 {}", tmp.display()))?;
    lltdata::replace_file(&tmp, target)
        .with_context(|| format!("无法写入 {}", target.display()))?;
    Ok(format!(
        "已导入 {}（数据 {}）",
        file_name(source),
        state.data_version.as_deref().unwrap_or("未知")
    ))
}

/// 备份文件名：`llt-timetable-<数据版本>-<时间>.sqlite`。
fn backup_name(data_version: Option<&str>, stamp: Option<&str>) -> String {
    let version = data_version.unwrap_or("noversion");
    let stamp = stamp
        .map(str::to_owned)
        .unwrap_or_else(crate::clock::stamp_minute);
    format!("llt-timetable-{version}-{stamp}.sqlite")
}

fn is_sqlite(path: &Path) -> bool {
    matches!(
        path.extension()
            .map(|ext| ext.to_string_lossy().to_ascii_lowercase()),
        Some(ext) if ext == "sqlite" || ext == "db" || ext == "sqlite3"
    )
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

/// 「标签 + 值」一行：标签列等宽、值为等宽字、行高统一。
///
/// 值太长（库的绝对路径）就在值列里换行，不把标签挤走——只有这一行会自然变高。
fn info_row(ui: &mut Ui, label: &str, value: String, row_height: f32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = theme::GAP_S;
        ui.allocate_ui_with_layout(
            egui::vec2(theme::INFO_LABEL_WIDTH, row_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.label(meta(label).weak());
            },
        );
        let width = ui.available_width();
        ui.allocate_ui_with_layout(
            egui::vec2(width, row_height),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.add(egui::Label::new(theme::mono(value)).wrap());
            },
        );
    });
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000 {
        format!("{:.1} MB", bytes as f64 / 1e6)
    } else {
        format!("{:.0} KB", bytes as f64 / 1e3)
    }
}

// ---------------------------------------------------------------- 小控件

fn heading(ui: &mut Ui, text: &str) {
    ui.label(
        RichText::new(text)
            .size(theme::FONT_SECTION)
            .family(crate::fonts::bold_family()),
    );
    ui.add_space(theme::GAP_XS);
}

fn body(text: impl Into<String>) -> RichText {
    RichText::new(text.into()).size(theme::FONT_BODY)
}

fn meta(text: impl Into<String>) -> RichText {
    // 设置页的小字用 14 点（FONT_HINT）：13 点在这个页面里偏碎。
    RichText::new(text.into()).size(theme::FONT_HINT)
}

fn button_enabled(ui: &mut Ui, enabled: bool, text: &str) -> egui::Response {
    let height = theme::control_height();
    ui.add_enabled(
        enabled,
        egui::Button::new(body(text))
            .min_size(egui::vec2(0.0, height))
            .corner_radius(6),
    )
}

fn button(ui: &mut Ui, text: &str) -> egui::Response {
    button_enabled(ui, true, text)
}

/// 数据页需要知道配置里有没有 `data` 这个标签页——配置模块是它的上游，
/// 这里只做一次编译期检查，防止有人改了 `Tab` 忘了数据页。
#[allow(dead_code)]
const _: () = {
    let _ = config::Tab::Data;
};

#[cfg(test)]
mod tests {
    use super::*;

    fn state(version: Option<&str>) -> LocalState {
        LocalState {
            path: PathBuf::from("db.sqlite"),
            data_version: version.map(str::to_owned),
            schema_version: Some(lltdata::SCHEMA_VERSION),
            ..Default::default()
        }
    }

    fn remote(version: Option<&str>) -> RemoteVersion {
        RemoteVersion {
            data_version: version.map(str::to_owned),
            ..Default::default()
        }
    }

    /// 线上比本地新才提示；**同一个版本重复启动不能再打扰一次**（数值比较）。
    #[test]
    fn newer_data_only_when_remote_is_newer() {
        let mut page = DataPage::new(DataDirs::default(), None);
        page.local = Some(state(Some("20261120")));
        page.remote = Some(Ok(remote(Some("20261127"))));
        assert_eq!(page.newer_data(), Some(("20261120", "20261127")));

        page.remote = Some(Ok(remote(Some("20261120"))));
        assert_eq!(page.newer_data(), None);

        // 本地更新（例如导入了备份）时不提示。
        page.remote = Some(Ok(remote(Some("20261113"))));
        assert_eq!(page.newer_data(), None);
    }

    /// 没有库、没查过、查询失败、版本号对不上——都当作「没有更新」，不提示。
    #[test]
    fn newer_data_needs_both_versions() {
        let mut page = DataPage::new(DataDirs::default(), None);
        page.remote = Some(Ok(remote(Some("20261127"))));
        assert_eq!(page.newer_data(), None);

        page.local = Some(state(Some("20261120")));
        page.remote = None;
        assert_eq!(page.newer_data(), None);

        page.remote = Some(Err("无法访问版本接口".to_owned()));
        assert_eq!(page.newer_data(), None);

        page.remote = Some(Ok(remote(None)));
        assert_eq!(page.newer_data(), None);

        page.local = Some(state(None));
        page.remote = Some(Ok(remote(Some("20261127"))));
        assert_eq!(page.newer_data(), None);
    }
}
