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
```

也可直接调用编译器：`ISCC.exe /dMyAppVersion=1.2.3 scripts\installer\llt-gui.iss`。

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
- **图标**：安装程序用 Inno 默认图标（`llt-gui.exe` 太大，无法内嵌）；程序菜单、桌面快捷方式
  和卸载项一应俱全，快捷方式图标取自 exe 本身。
