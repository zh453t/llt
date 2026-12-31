//! LLT 数据管线：下载数据包 → 解包 → 解码 → 写 SQLite/CSV。
//!
//! 这一层与平台无关（纯计算 + 文件 IO），`llt`（CLI）与 `llt-gui`（桌面 / Android）
//! 共用同一套解码与写库逻辑。
//!
//! 对外入口只有一个根级接口，实现按流水线分在内部模块：
//!
//! - [`build`]：一次构建（下载 / 本地包 → 解码 → 写库），入参 [`Options`]，结果 [`Report`]；
//! - [`decide`] / [`local_problem`] / [`LocalState`]：读取当前库状态并判断要不要重建；
//! - [`fetch`] / [`RemoteVersion`] / [`to_json`]：线上版本接口；
//! - [`Progress`] / [`Silent`]：进度回调；
//! - 常量 [`SCHEMA_VERSION`]、[`SQLITE_FILE`]、[`replace_file`]、[`train_no`]、[`NORMAL_RATE_COUNT`]。
//!
//! 内部模块（不对外暴露）：
//!
//! | 模块 | 作用 |
//! |---|---|
//! | `update` / `download` | 问线上版本、下载数据包 |
//! | `archive` | 解包 / 定位分片文件（大小写不敏感） |
//! | `format` / `decode` / `spdata` | 二进制原语与主表（车站、车次、停站） |
//! | `extras` / `routes` / `duty` / `extra` / `samecity` / `xw` / `platform` / `price` | 附加数据分片 |
//! | `export` / `local` / `check` | 写库、读库状态、版本判定 |
//!
//! 两条约定：**不打印**（进度走 [`Progress`]），**不猜路径**（输入输出与临时目录都由调用方给）。

// 公开项都要有文档：解码口径（格式、回退）写在对应实现模块上。
#![warn(missing_docs)]

mod archive;
mod build;
mod check;
mod decode;
mod download;
mod duty;
mod export;
mod extra;
mod extras;
mod format;
mod local;
mod platform;
mod price;
mod progress;
mod routes;
mod samecity;
mod spdata;
mod update;
mod xw;

pub use build::{Options, Report, Stats, build};
pub use check::{Decision, LocalProblem, decide, local_problem, local_problem_with_locale};
pub use export::{SCHEMA_VERSION, SQLITE_FILE, replace_file};
pub use format::train_no;
pub use local::LocalState;
pub use progress::{Progress, Silent};
pub use update::{RemoteVersion, fetch, to_json};

/// 普通票价表（`price_rates` 的数据源）的档数。
pub const NORMAL_RATE_COUNT: usize = price::NORMAL_RATES.len();

/// 官方数据包地址（版本接口没给镜像时的兜底）。
pub const DEFAULT_DATA_URL: &str = "http://down.lltskb.com/an.db";

/// 版本接口地址。
pub const DEFAULT_VERSION_URL: &str = "http://down.lltskb.com/android.ver";
