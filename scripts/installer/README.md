# 桌面 GUI 安装包（Inno Setup）

把 `target\release\llt-gui.exe` 打成 Windows 安装程序，产物在 `out\installer\`（该目录被 `.gitignore` 忽略）。

## 用法

```powershell
# 先确保已编译 release，再打包（版本自动读 Cargo.toml）
pwsh -File scripts/installer/build.ps1

# 一步到位：先 cargo build --release 再打包
pwsh -File scripts/installer/build.ps1 -Build

# 连数据库一起打包（默认不带，应用内可下载/导入）
pwsh -File scripts/installer/build.ps1 -BundleDb

# 手动指定版本 / 编译器
pwsh -File scripts/installer/build.ps1 -Version 1.2.3 -Iscc 'C:\Program Files\Inno Setup 7\ISCC.exe'

# 改用 zstd 压缩（7.2+，解压快约 20 倍，体积比 lzma2 大 5–15%）
pwsh -File scripts/installer/build.ps1 -Compression zstd

# 不压缩，仅用于快速调试（ISCC --no-compression，7.1+）
pwsh -File scripts/installer/build.ps1 -NoCompression
```

也可直接调用编译器：`ISCC.exe --define=MyAppVersion=1.2.3 scripts\installer\llt-gui.iss`。

## 编译器要求

- 需要 **Inno Setup 7.2+**。`build.ps1` 用 7.1 新增的 `ISCC --version` 读取引擎版本，低于 7.2 直接报错；
  不再接受 Inno Setup 6。
- 定位顺序：先 64 位版 Inno Setup 7（`%ProgramFiles%\Inno Setup 7\ISCC.exe`，64 位编译器压缩更快），
  再 32 位版安装目录，最后 PATH；`-Iscc` 优先于自动探测并同样校验版本。
- 调用 ISCC 统一用 7.1+ 长选项（`--define=...`、7.1 的 `--no-compression`）。

## 设计说明

- **按用户安装**：默认装到 `{userpf}\llt`（即 `AppData\Local\Programs\llt`）。GUI 把 `llt-gui.json` 写在 exe 旁，
  装到 `Program Files` 会写不进去；按用户安装可保证配置可写，且不需要管理员权限（`PrivilegesRequired=lowest`）。
- **多语言**：同一安装包内置 English / 简体中文 / 日本語（`[Languages]`，按系统语言自动选择，并保留语言选择页），
  遵循 Inno Setup 官方 `Examples\Languages.iss` 的 `AppName={cm:...}` 写法：`AppName` / `AppVerName` /
  快捷方式与卸载显示名随语言变化，英文显示 `LLT`，中文和日文保留「路路通」；`AppId` 固定 GUID、
  `VersionInfoProductName` 写死以免常量警告。卸载询问也按当前语言显示。
- **不带数据库**：与 Android 分发策略一致，首次启动在「设置 → 数据」下载/导入即可；`-BundleDb` 可覆盖。
- **卸载询问数据**：卸载前若安装目录有应用生成的文件，会询问是否一并删除配置、缓存与本地数据
  （`llt-gui.json*`、`llt-fares.json*`、`llt-timetable.sqlite` 及其备份 / 临时文件），默认「否」保留；
  静默卸载同样保留。随包数据库带 `uninsneveruninstall`，也由这次选择决定去留。
- **高 DPI 复选框**：需要 **Inno Setup 7.2+**（7.1.1 在 250% 等高缩放下「选择附加任务」列表的复选框会被截掉一半：`TNewCheckListBox` 用未随 DPI 缩放的 `OBM_CHECKBOXES` 尺寸，7.2 改为按当前 DPI 取主题尺寸；7.2.0-preview-1 已验证修复）。
- **Inno Setup 7 特性**：
  - `SetupArchitecture=x64`：应用本身是 x64，安装程序也用 64 位版。好处是高熵 ASLR、与 x64 / Arm64
    Windows 11 匹配（已有 32 位安装可无缝覆盖升级）；代价是 Setup 引擎体积约 +0.75 MB。
  - 压缩默认仍为 `lzma2/ultra64`（体积最小）；`-Compression zstd` 走 7.2 新增的 zstd 19 级，
    解压快约 20 倍，但实测本项目的 ~18 MB 载荷体积大 ~6%、编译也略慢（带大数据库或包体变大时再考虑）。
  - `UninstallDisplayIcon={app}\llt-gui.exe`：卸载项在「应用和功能」显示程序图标。
  - `build.ps1` 在结束时按版本号定位产物并打印大小，不再取目录里最新生成的 exe。
  - 未配置 `SignTool` 时不设 `SignedUninstaller=yes`：没有签名工具时首次编译会停下来要求手动签名，
    反而破坏无人值守构建。
- **图标**：安装程序用 Inno 默认图标（`llt-gui.exe` 太大，无法内嵌）；程序菜单、桌面快捷方式
  和卸载项一应俱全，快捷方式图标取自 exe 本身。
