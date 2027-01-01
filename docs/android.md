# llt-gui 的 Android 方案

把 egui 界面装进 APK，在 Android 上跑起来，并且能在应用里**下载数据包、解码建库、
导入导出备份**。界面交互规则仍以 [`../gui/README.md`](../gui/README.md) 为准。

> **实现状态**：模拟器（Android 13 / x86_64）与真机（vivo V2509A / Android 17 / arm64）
> 都跑通了。真机上验过：覆盖安装保留旧库、中文界面与字体、系统栏让位、车站查询、
> 检查更新（20261108 → 20261114）、导出备份到系统「下载」。

---

## 1 分层：谁负责什么

```
crates/lltdata   数据管线：下载 / 解包 / 解码 / 写库 / 版本比对 / 本地库体检
crates/lltdb     只读查询层
gui/             界面（含「数据」页）+ Platform 抽象；桌面可执行文件 llt-gui
android/         平台胶水：入口、系统栏缩进、输入法桥、文件选择器 + Gradle 打包
cli/             参数解析 + 文本渲染（llt）
```

三条边界：

- **管线与平台无关**，三端共用（CLI、桌面 GUI、Android），解码格式一变不会出现两份实现。
- **界面不分平台**：`gui/` 里没有 `cfg(target_os)`，差异全走 `Platform` 结构体
  （`insets` / `ime` / `pointer` / `dirs` / `files` / `bars`）。
- **`android/` 只放平台代码**：`android-activity`、JNI、Java 源码、清单、Gradle 工程。
  它不参与根 workspace（`exclude = ["android"]`），桌面构建不会因为 Android 多编译一个
  用不上的 `.dll`。

## 2 运行时行为

### 2.1 数据从哪来

**APK 不内置数据库。** 数据包 41 MB，随包发会让 APK 翻倍，而且很快过时（官方几乎每天
更新）。第一次启动时库不存在，界面落在恢复页：

- **恢复页（`DataPage::recovery_ui`）**：库不存在、库打不开、库结构过旧（应用升级后旧的
  `llt-timetable.sqlite` 还在，`schema_version` 与当前工具不符）三种情况都落到这一页：
  一句原因 + 一个主按钮（`下载数据` / `下载并重建`）+ 备用的`导入备份`。旧库不进查询页——
  `Db::open` 只看三张主表在不在，结构过旧的库照样能打开，之后每条查询都在界面上甩
  `no such column: …`，用户看不出这是「应用更新了、数据要重建」。重建按钮会带 `force`，
  版本接口说「本地更新」也不会停在坏库上；建完自动重开数据库回查询页。
- **下载并重建**：`lltdata::build` 在后台线程跑——查版本接口 → 下载 2.3 MB 数据包
  （zip）→ 解包 64 个分片 → 解码 → 在库目录里写临时文件再 `rename`（正在读旧库的进程
  不会读到半个库）→ 界面重开数据库。
- **导入备份**：系统文件选择器（SAF）挑一份 `.sqlite`，校验结构版本与必需表 → 把当前库
  先另存一份 → 原子替换。
- **检查更新**：拉 `android.ver`，用 `lltdata::decide` 给结论（与 `llt check` 同一套判断）。
- **启动时的静默检查**：每次启动都在后台拉一次 `android.ver`（2 KB，不阻塞首帧）。
  线上数据比本地新时，内容区顶部出现一行「发现新数据 <本地> → <线上>」，
  「更新」直接下载重建并跳到「设置 → 数据」看进度，「忽略」在本次会话里不再提这一个版本；
  拿不到版本（离线 / 接口挂了）不打扰，只在设置页的「更新」小节写一句失败原因。
  后台任务现在不止在数据页被绘制时收尾（`app::poll_data`），
  切到别的标签页也照样会重开新库。

### 2.2 目录

| 用途 | 位置 |
|---|---|
| 数据库 | `/data/user/0/org.llt.timetable/files/llt-timetable.sqlite` |
| 配置 | `/data/user/0/org.llt.timetable/files/llt-gui.json` |
| 导入暂存（SAF 选中的文件拷到这里） | `.../files/import/` |
| 导入前的自动备份 | 同目录，`llt-timetable-<数据版本>-<时间>.sqlite` |
| 构建临时目录 | `/data/user/0/org.llt.timetable/cache/`（没有可写的 `/tmp`） |
| 导出 | 由用户在系统「保存到」里决定（下载、网盘、U 盘…） |

全部不需要存储权限；私有目录与 `cacheDir` 由系统给，SAF 走 `ContentResolver`。

### 2.3 系统栏与软键盘

Android 的窗口是 edge-to-edge 的，内容会画到状态栏、导航栏、刘海底下。egui/eframe 只在
iOS 上填 `safe_area_insets`，Android 这边自己问 Java 侧
（`getRootWindowInsets()` + `WindowInsets.Type.ime()`），把上下左右与键盘高度以**物理像素**
交给 `Platform::insets`。界面在 `eframe::App::raw_input_hook` 里把它换算成逻辑点写进
`RawInput::safe_area_insets`，于是 `content_rect()`、`Modal`、`Popup` 都会自动避开；
主体仍把根 `Ui` 缩进安全区。最多每 150 ms 问一次：键盘、导航栏、旋转屏幕都不是应用能
直接收到的事件，而帧本来就跟着事件走。

**键盘不参与布局**：`MainActivity.onCreate` 里把窗口设成
`SOFT_INPUT_ADJUST_NOTHING`，底部缩进只取 `WindowInsets.Type.systemBars()`（导航栏），
不把 `Type.ime()` 算进去。效果是键盘「浮」在界面之上——底栏、列表、输入框都不移动，
打字时不会因为键盘弹出/收起而整屏跳动。代价是键盘会盖住底栏；三个查询页都是
「边打边查」，所以打字过程中不需要底栏，点一下结果区收键盘即可回到可操作状态。

想改回「界面收缩到键盘上方」，把 `android/src/lib.rs` 里的 `SHRINK_FOR_IME` 改成 `true`
（同时要把 `ADJUST_NOTHING` 去掉或改成 `ADJUST_RESIZE`）。

**触摸屏上第一次点进输入框会全选原来的字**（`query_field`）：接着打字就是替换，原文还
看得见；再点一次才是把光标挪到某个字上改。以前是点一下就清空（连结果一起没了），
打字途中点一下框想挪光标也会把整串清掉。鼠标端不动，还是普通的点击定位光标。

**软键盘动作键按焦点字段给**（`ImeAction`）：站站「出发」是「下一项」，按了把焦点交给
到达框、键盘保持；车次 / 车站 / 到达框是「搜索」，按了只收键盘（结果边打边查，
已经在下面了），不会像回车那样打开第一条详情。实现上界面在焦点变化时用
`ImeBridge::set_action` 下发 `EditorInfo.IME_ACTION_*`，Java 侧在下一次重挂连接时读取；
`performEditorAction` 单独上报 `nativeAction`，不再混进普通回车。

**站站选完出发站会接着去填到达站**：只填了出发站时也会给出发站的候选（和车站页同一套
下拉）；从候选里选完出发站、到达框还空着，就把焦点交给到达框并保持键盘。

缩进量用 `egui::epaint::MarginF32`，**不要**用 `egui::Margin`：后者字段是 `i8`，
软键盘在这台机器上是 983 px ≈ 357 点，换算时会被截断到 127——底栏就停在键盘后面不动。
`MarginF32` 自带 `sum()` 与 `Rect - MarginF32`，拼安全矩形一行就能写完。

**系统栏图标颜色要跟着深浅色走**：窗口是 edge-to-edge 的，状态栏和导航栏直接盖在界面上，
那两条栏没有背景色可设，只剩图标画白还是画黑。深色主题下系统默认的白正好；浅色主题下
不改就是白字白底，状态栏上的时间、信号、电量全看不见（改浅色后实测）。
界面每帧比一次 egui **实际生效**的主题（`跟随系统` 时由系统决定），变了才调
`Platform::bars`（`SystemBars`）→ `MainActivity.setLightSystemBars(light)`：API 30+
走 `WindowInsetsController.setSystemBarsAppearance(APPEARANCE_LIGHT_STATUS_BARS |
APPEARANCE_LIGHT_NAVIGATION_BARS)`，更老的系统退回 decorView 的
`SYSTEM_UI_FLAG_LIGHT_STATUS_BAR` / `..._LIGHT_NAVIGATION_BAR`（minSdk 26，都有）。
`onResume` 会按记住的值重贴一遍：息屏、切任务、系统界面重启之后系统不保证保留外观标志。

安全区直接用 `egui::SafeAreaInsets` 写进 `RawInput.safe_area_insets`（`raw_input_hook`
里每帧注入），语义就是「被系统 UI 遮住的屏幕区域」；和现有逻辑一致，只是改成 egui 官方入口，
`content_rect()` 与内部弹层都能直接消费。

**「跟随系统」的深浅色要自己读**：egui 的深浅色由 `RawInput::system_theme` 决定，而这个值
由 `egui-winit` 从 winit 的 `Window::theme()` 取——**winit 的 Android 后端恒返回 `None`**
（0.30 里还是空实现）。于是「跟随系统」退到 egui 的兜底主题（默认深色）：系统明明是浅色，
界面还是深色（真机实测）。所以 `android/src/theme.rs` 自己读
`resources.getConfiguration().uiMode & Configuration.UI_MODE_NIGHT_MASK`，通过
`Platform::system_theme`（`SystemTheme`）交给界面，界面在 `raw_input_hook` 里补进
`RawInput::system_theme`。系统切深浅色时 `MainActivity.onConfigurationChanged` 调
`nativeThemeChanged(boolean)`：值存进原子量（界面每帧只查一个原子量，不过 JNI）并催一帧；
启动时先读一次，所以第一帧就是对的，不会先闪一帧深色。选了「浅色 / 深色」时 egui 不看
系统主题，平台报的值不会插一脚。

### 2.4 中文字体

Android 没有 fontconfig，系统字体都在 `/system/fonts`（中文是 `NotoSansCJK-Regular.ttc`）。
`gui/src/fonts.rs` 的候选目录里补了 `/system/fonts` 与 `/product/fonts`；候选表
（`FAMILIES`）给 Android 列了四种常见的系统字体布局：`NotoSansCJK-Regular.ttc`（集合里挑
`NotoSansCJKsc-Regular`）、可变字重的 `NotoSansCJK-VF.otf.ttc`、以及预装「Noto Sans SC」
分体文件的 `NotoSansCJKsc-Regular.otf` / `NotoSansSC-Regular.otf`。**这里没有
`system_fonts` 可按需回退**（eframe 的系统字体发现只服务桌面），所以候选表必须自己覆盖到，
否则汉字就是豆腐块。

**粗体随 APK 带两份（中文 + 日文）**：系统里只有 Regular，标题、表头、车次号这些本该
加粗的地方会退化。中文粗体子集只收实际用到的字符，没有假名、`駅`/`語`/`間`
这类日文字形，不能拿来顶日文粗体。

- `llt-bold.otf`：Noto Sans SC Bold 子集（**约 0.84 MB**，3503 字符），中文界面 /
  英文数据的同族粗体；由 `scripts/data/make_bold_font.py --lang zh` 按三语 TSV +
  源码 + 库内字符 + 假名/符号范围生成；
- `llt-bold-jp.otf`：Noto Sans CJK JP Bold 子集（**约 1.45 MB**，3503 字符，
  `scripts/data/make_bold_font.py --lang ja` 生成），同样按三语 TSV / 源码 / 库内站名等字符 +
  假名/符号范围生成，汉字与假名用日文字形，做日文界面 / 日文数据的同族粗体；
  源字库缺的少量不可见控制/格式字符忽略。两份粗体都过 `i18n_check.py --fonts` cmap 检查。

两份都放在 `android/app/src/main/assets/fonts/`，启动时 `android/src/lib.rs` 的
`install_font` 把它们都解到 `files/fonts/`（大小不一致才重写），路径通过
`Platform::font_dirs` 交给 `fonts::install`；`FAMILIES_ZH` / `FAMILIES_JA` 的第二个字段分别
按文件名取对应粗体（缺 JP 粗体时退回日文常规体，不拿 SC 粗体顶日文字形）。中文粗体还挂在
两条字体链的**末尾**当符号兜底：系统 CJK 不一定有 `⇌`（交换按钮）这类符号，只有前面所有
字体都缺字时才轮到它。许可证随包放在同一个目录的 `OFL.txt`（两份均为 SIL OFL 1.1）。

> 等宽族的汉字回退：egui 默认的 `Monospace` 只有 Hack（纯 ASCII），「数据 / 路径」这类
> 等宽文字里的汉字会变豆腐块，所以把**常规**中文字体插在 `Hack` / `Ubuntu-Light` 之后
> ——ASCII 仍走 Hack 等宽对齐，汉字与正文同字重（以前接的是粗体链，等宽里的汉字是粗的）。

### 2.5 中文输入法

`NativeActivity` 的窗口里没有带 `InputConnection` 的 View，输入法只能「发按键」，
中文合成与候选整词上屏会整个丢掉。所以 `MainActivity.onCreate` 里挂一个 1×1 的透明
`ImeBridge` View 抢焦点，用自定义 `InputConnection` 收 `commitText` / `setComposingText`，
经 JNI 交给 Rust，再由界面转成 `egui::Event::Ime`。详见 `android/src/ime.rs` 与
`android/app/src/main/java/org/llt/timetable/ImeBridge.java`。

**为什么键盘会自己收起来**（已修）：egui 的 `Memory::request_focus` 在焦点变化时调
`interrupt_ime`，`TextEdit` 在已聚焦控件上的新按下也会调一次；egui-winit 于是在帧末
`set_ime_allowed(false)` + `(true)`——在 Android 上就是 `hide_soft_input` 收键盘，
而「再弹」走 `showSoftInput(DecorView)`，因为焦点在我们的桥 View 上被系统忽略。
（egui 0.38 起打字本身已不再触发这条路径，见 upstream PR #8885。）

界面里记的是**焦点控件 id**（不是「有没有焦点」），换框时标记「补弹两次」，
40 ms 后重新请求一帧、再 `showSoftInput`；`ensure_shown` 只 show、**不** `restartInput`
（后者会让键盘闪一下），且 `imeVisible` 为真时不再下发 show（重复 show 会让键盘再弹一次）。

已聚焦的输入框上再次点按（挪光标）焦点没变，但 egui 0.38 仍会在**按下**那一帧为新按下调
`interrupt_ime`（不是松手的 click 帧）：`pump_ime` 在 pressed 帧同步调 `ImeBridge::keep_shown`
记下「这次收起是抖动」，赶在帧末 winit 的开关之前；Java 随即等窗口 insets 的 IME 可见性
变化——API 36 起 `HIDE_IMPLICIT_ONLY` 已失效，这次开关会真的收起键盘——于是在
`onApplyWindowInsets` 里**立刻同步** `showSoftInput` 补回，把收起掐在动画刚起时，
不再等 40 ms 后的补弹（那会看到明显跳跃）。

#### 用户自己收起键盘（返回键 / 键盘上的「收起」）

这条路径系统只改窗口 insets：输入法不通知 `InputConnection`，egui 更不知道。于是输入框
一直保持焦点（光标还在闪），上面那套「补弹」和下一次点击又会把键盘弹回来——实测按返回
收起后 5 秒内自己弹回。

现在 `ImeBridge` 盯着窗口 insets 的 IME 可见性（API 30+ 用 `WindowInsets.Type.ime()`，
更老的系统比较 `systemWindowInsetBottom` 与 stable inset），真收起来时回调
`nativeImeHidden()`；界面收到 `ImeInput::Hidden` 就 `Memory::stop_text_input()` 放开焦点，
并把「补弹」计数清零。点回输入框（新的焦点请求）照常弹键盘。

难点是把「用户收的」和「我们自己抖的」分开，否则切个输入框键盘就再也不回来：

| logcat 现象 | 归属 |
|---|---|
| 焦点一变，22 ms 里「显示 → 收起 → 显示 → 收起」 | winit 的 `set_ime_allowed(false)+(true)` 加 `restartInput`，自己抖的 |
| 先一条 `onRequestHide … fromUser false`，1 ms 后 insets 收起 | 我们自己 `setActive(false)`（egui 焦点丢了） |
| 只有 insets 收起，前后没有任何 `onRequestHide` | 用户按的 |

判定规则：`setActive(false)` 之前先置 `hidingByUs`，这种收起不报；`setActive(true)` /
`ensureActive()` 要**同步**（不能等 `post`，insets 回调会先到 1 毫秒）把 `churnUntilMs`
推到 600 ms 之后，窗口内的收起一律算抖动。剩下没被认领的收起才算用户按的，
`dismissed = true` 之后连 `ensureActive` 也挡住，直到下一次显式 `setActive(true)`。

### 2.6 文件选择器（SAF）

`ACTION_OPEN_DOCUMENT` / `ACTION_CREATE_DOCUMENT` 的结果只在
`Activity.onActivityResult` 里回来，而 `NativeActivity` 不转发——所以入口是
`MainActivity extends NativeActivity`。字节拷贝也放在 Java 侧（`ContentResolver` 的流是
一等公民，从 Rust 逐块过 JNI 慢一个数量级），Rust 只收「本地路径」/「用户选的位置」。

### 2.6.1 备份错误码

`MainActivity` 的导入 / 导出失败不再把中文提示写死在 Java 侧：`nativeBackupFailed(code, detail)`
只传 ASCII 错误码（`no_picker` / `open_picker_failed` / `no_import_dir` / `no_export_source` /
`open_failed` / `write_failed` / `import_failed` / `export_failed` / `open_save_dialog_failed`）与
平台原始异常 detail，Rust 侧 `FileErrorCode::message(locale, detail)` 按当前界面语言拼好显示；
`e.getMessage()` 仍原样保留为 detail。应用名资源有 `values`（`路路通 (NG)`）、`values-en`
（`LLT (NG)`）、`values-ja`（`路路通 (NG)`），launcher 标签跟随系统语言，不随应用内切换；
中文 / 日文保留原名「路路通」，仅英文品牌名用 LLT。

### 2.7 渲染

wgpu。`options()` 把 `device_descriptor` 改成用适配器自己上报的上限
（`adapter.limits()`）：模拟器的 SwiftShader Vulkan 只给
`max_uniform_buffer_binding_size = 16 KiB`，照抄 wgpu 默认的 64 KiB 会直接开不了设备。

## 3 打包（Gradle）

```
android/
  Cargo.toml            Rust cdylib（libllt_gui_android.so），不参与根 workspace
  src/lib.rs            android_main：目录、Insets、输入法、选择器、系统栏颜色 → llt_gui::run_with
  src/ime.rs            输入法 JNI
  src/files.rs          SAF 的 JNI
  src/bars.rs           系统栏图标颜色（深/浅）的 JNI
  build.ps1             cargo ndk → gradle 一步到位（环境探测在 _env.ps1）
  _env.ps1              SDK / NDK / JDK / Gradle 从哪找（含来源回销）
  build.gradle.kts      AGP 9.5.1 的 classpath 与仓库（国内镜像在前）
  settings.gradle.kts   插件与依赖仓库，include(":app")
  gradle.properties     非 proxy / 内存 / 守护进程超时 / 配置缓存
  gradlew、gradlew.bat、gradle/wrapper/   Gradle 9.9.3（分发包走腾讯镜像）
  stop-java.ps1         结束占着 jbr 的 java.exe（升 Studio 前用）
  app/build.gradle.kts  ABI、minSdk、ndkVersion、签名、打包
  app/src/main/AndroidManifest.xml
  app/src/main/java/org/llt/timetable/{MainActivity,ImeBridge}.java
  app/src/main/jniLibs/<abi>/libllt_gui_android.so   （cargo ndk 产物，不入库）
```

- 清单：`INTERNET`（下载）、`usesCleartextTraffic="true"`（官方接口是明文 HTTP）、
  `minSdk 26`、`compileSdk/targetSdk 36`、`hasCode=true`（因为有自己的 Java 类）。
  AGP 9.5 最高支持 API 37，36 在范围内；targetSdk ≥ 35 在 Android 15 起强制 edge-to-edge，
  36 起连 opt-out 都没了，正好与「自己问 WindowInsets」的做法一致。
- **ABI 拆分**：`arm64-v8a`（真机/发布）与 `x86_64`（模拟器测试）分别生成
  `app-arm64-v8a-<variant>.apk` / `app-x86_64-<variant>.apk`，每个包只带对应 ABI 的
  `.so`；**发布只取 arm64 包**（当前约 8.7 MB），x86_64 包仅本地模拟器测试用（约 9.3 MB）。
- `.so` 以 deflate 压缩进 APK（`jniLibs.useLegacyPackaging = true`），不压会再大十几 MB。
- 开了 **Gradle 配置缓存**（`org.gradle.configuration-cache=true`）：实测参考
  `assembleRelease` 增量 1.84s → 1.45s（配置阶段 1.5s → 1.2s）。改 `build.gradle.kts`
  或 `gradle.properties` 后第一次会重建缓存（多几秒）；怀疑缓存有问题时用
  `--no-configuration-cache` 先排除。
- 签名：`build.ps1 -Release` 首次运行用 keytool 生成 `android/keystore/llt-release.jks`
  （不进版本库）；要分发请换自己的证书。

### 为什么不继续用 cargo-apk

cargo-apk 0.10 只打 `hasCode=false` 的纯 NativeActivity：没有自己的 Java 类就没有
`onActivityResult`，SAF 接不上；而且它已经不再维护。换成 Gradle 之后 Java 源码、清单、
ABI、签名都是标准配置，`ImeBridge` 也省掉了
「assets 里的 dex + `InMemoryDexClassLoader`」那一套。

## 4 环境（Windows）

| 组件 | 要求的版本 / 推荐的位置 |
|---|---|
| Rust | 1.85+（`edition = 2024`）；`rustup target add aarch64-linux-android x86_64-linux-android` |
| Android SDK | 推荐装到惯例位置 `%LOCALAPPDATA%\Android\Sdk`（需要 platform 36、build-tools 36.0.0、platform-tools） |
| Android NDK | 版本写在 `android/app/build.gradle.kts` 的 `ndkVersion`（当前 `27.3.13750724` = r27d） |
| JDK | 17+；推荐直接用 Android Studio 自带的 `jbr`（与 Studio 同步升级，Gradle 9.9 支持 17–27） |
| Gradle | **仓库自带 wrapper**（`android/gradlew.bat`，9.9.3，分发包走腾讯镜像）；AGP 9.5.1 要求 Gradle ≥ 9.6.0 |
| cargo-ndk | `cargo install cargo-ndk` |
| 模拟器镜像 | `system-images;android-33;default;x86_64` |

```powershell
rustup target add aarch64-linux-android x86_64-linux-android
cargo install cargo-ndk
# NDK：SDK Manager 装 ndk;27.3.13750724，或解压 r27d 到 %LOCALAPPDATA%\Android\Sdk\ndk\
# Gradle：不用装，android/gradlew.bat 会自己下（离线/内网再解压到任意目录并设 $env:GRADLE_HOME）
```

### 路径从哪来（`android/_env.ps1`）

脚本**不写死任何本机路径**，一律按「显式配置 > 项目级机器配置 > 惯例位置」找，每项
都带来源，`build.ps1` 开头会连来源一起打出来（失败时不用再猜用的是哪个 JDK）：

| 组件 | 查找顺序 |
|---|---|
| SDK | `ANDROID_HOME` → `ANDROID_SDK_ROOT` → `android/local.properties` 的 `sdk.dir` → `%LOCALAPPDATA%\Android\Sdk` |
| NDK | `ANDROID_NDK_ROOT` → `local.properties` 的 `ndk.dir` → `ndkVersion` 指的那一版 → `$SDK\ndk` 下最新一版 |
| JDK | `LLT_GRADLE_JAVA_HOME` → `JAVA_HOME` → `~/.gradle/gradle.properties` 的 `org.gradle.java.home` → PATH 上的 `java`（能推出 JDK 根目录才算）→ Studio 自带的 `jbr`（注册表记的安装位置，其次 Toolbox、默认位置） |
| Gradle | `GRADLE_HOME` → PATH 上的 `gradle` → 仓库 wrapper |

- 机器级配置推荐写 `android/local.properties`（`sdk.dir` / `ndk.dir`，已 gitignore）
  和 `~/.gradle/gradle.properties`（`org.gradle.java.home`）——这两处就是 AGP 与 Gradle
  自己的约定，Studio 也会写前一个。
- 版本号只留一份：`compileSdk` / `targetSdk` / `ndkVersion` 在
  `android/app/build.gradle.kts`，Gradle 版本在 `android/gradle/wrapper/`；脚本从这两处读，
  缺平台 / build-tools / NDK 版本对不上时给警告或直接报错。

### 工具链会被 Android Studio 更新改掉

Studio 更新会替换自带的 `jbr`（JDK）、并可能顺带更新 SDK 组件。夹在仓库里的版本是
**一处一个**：AGP `9.5.1`（`android/build.gradle.kts`）、Gradle `9.9.3`
（`android/gradle/wrapper/gradle-wrapper.properties`）、`compileSdk/targetSdk 36` 与
`ndkVersion`（`android/app/build.gradle.kts`）。

| 现象 | 原因 | 处理 |
|---|---|---|
| `Unsupported class file major version ...` | Studio 的 jbr 比当前 Gradle 支持的新（Gradle 9.9 能跑 JDK 17–27，JDK 28+ 还不支持） | 升 wrapper 到支持该 JDK 的 Gradle，或用 `LLT_GRADLE_JAVA_HOME` 指定一个较旧的 JDK（只给 Gradle 用） |
| `Android Gradle plugin requires Java 17` | jbr 或 `JAVA_HOME` 低于 JDK 17 | 把 `JAVA_HOME`/`LLT_GRADLE_JAVA_HOME` 指到 JDK 17+ |
| `Failed to find Build Tools revision ...` | build-tools 被移走 | SDK Manager 装 `build-tools;36.0.0` |
| `platforms;android-36` 缺失提示 | 同上 | 装 `platforms;android-36`，或改 `app/build.gradle.kts` 的 `compileSdk` |
| `NDK not found` / `cargo ndk` 报找不到 NDK | Studio 重装时删了 NDK | 按 `app/build.gradle.kts` 的 `ndkVersion` 装回（SDK Manager 勾 `ndk;<版本>`） |
| 升级 Studio 时提示「`jbr` 被占用，无法删除」 | Gradle 守护进程是拿 `jbr` 起的 `java.exe`，它活着目录就删不掉 | 先跑 `pwsh -File android/stop-java.ps1`（先试 `gradle --stop`，不行就按路径结束进程），再升级 |
| `gradle --stop` 报 `could not open .../jbr/lib/jvm.cfg` | 升级已经把 `jbr` 删了一半，Gradle 自己都起不来 | 同上，用 `stop-java.ps1` 兜底 |
| 满屏 `Configuration.setVisible(boolean) has been deprecated` | Gradle 9.9 报的是 **Kotlin Gradle Plugin** 的弃用（AGP 9 默认带内置 Kotlin，即使是纯 Java 工程也会应用 KGP），不是本仓库的脚本 | 默认 `--warning-mode=summary` 只打 3 行汇总；想看细节再加 `--warning-mode all`。要彻底静音可 `--warning-mode none`；**不要**用 `android.builtInKotlin=false` 关内置 Kotlin——那个开关本身也已被 AGP 标记弃用 |
| 依赖下载全部失败且报 `SSL misconfiguration` | `~/.gradle/gradle.properties` 里的代理没开 | 项目里的 `android/gradle.properties` 已用 `systemProp.*.nonProxyHosts=*` 绕开；要用代理就改那两行 |

**升级前**先停掉占用 `jbr` 的守护进程，否则 Studio 会提示文件被占用删不掉：

```powershell
pwsh -File android/stop-java.ps1     # 先 gradle --stop，失败再按路径结束 java.exe
```

更新完想确认没坏，跑一遍：

```powershell
pwsh -File android/build.ps1 -Release      # 开头会打印 SDK/NDK/JDK/Gradle 版本
adb install -r android/app/build/outputs/apk/release/app-arm64-v8a-release.apk
```

真机/模拟器上再点一遍「数据 → 检查更新」，能拿到线上版本就说明网络与清单都没问题。

> **全局代理坑**：如果给 Gradle 配了代理（`~/.gradle/gradle.properties` 里的
> `127.0.0.1:7890` 这类），代理没开时 Gradle 会报 `SSL misconfiguration`。项目的
> `android/gradle.properties` 用 `systemProp.http.nonProxyHosts=*` 让它直连；依赖
> 下载优先走阿里云镜像（`settings.gradle.kts`），AGP 用 `buildscript classpath`
> 引入而不是 `plugins {}`——插件标记在部分镜像上解析不稳。

## 5 构建与安装

```powershell
pwsh -File android/build.ps1 -Release    # cargo ndk → gradle assembleRelease（按 ABI 拆包）
adb install -r android/app/build/outputs/apk/release/app-arm64-v8a-release.apk
adb logcat -s RustStdoutStderr           # Rust 侧日志（android-activity 重定向到 logcat）
```

调试包（`-Debug`，默认）会带 `.debug` 后缀的包名，可以和发布包共存；模拟器（x86_64）装
`android/app/build/outputs/apk/debug/app-x86_64-debug.apk`（release 模拟器包为
`app-x86_64-release.apk`，仅本地测试，不随 Release 发布）。

模拟器：

```powershell
avdmanager create avd -n llt -k "system-images;android-33;default;x86_64" -d pixel_5
emulator -avd llt -no-window -gpu swiftshader_indirect -no-audio -no-snapshot
adb shell screencap -p /sdcard/s.png   # 无窗口也能截屏
```

## 6 界面上的 Android 差异

- 控件高度 37、顶栏 36、列表行 30（表头 32）、详情行 28（表头 28）、滚动条 6
  （`theme::Pointer::Touch`）；表格行列与桌面同档、不再高一档，字号与触控高度保持，
  关掉 `selectable_labels` 让整行可点。
- 顶栏是**这一页的抬头**，不是应用名：`← 上一处（有回头路时）+ 页名 + 数据版本`
  （`车站查询 数据 2026-12-12`，页名用全称：站站查询 / 车次查询 / 车站查询 / 设置），
  右上是「列设置」。应用名与浅色按钮都从这里撤了——主题开关在设置页；
  「← 上一处」原先占内容区的一行，现在并进顶栏，多让出一行表格。横屏不画顶栏：那条回头路
  由内容区顶上，「列设置」回到左栏底栏（与清空并排）。

- 输入框里的文字水平、垂直居中（`TextEdit::align(CENTER_CENTER)`），只在触摸屏启用。
- 「模糊」开关贴在输入框旁边（站站在左、车站在右），不再占底栏；站站的两个输入框
  按「窗口宽 − 模糊 − ⇌」两等分，下限 96 点（站名最长 5 个汉字，5×15 点 + 内边距）。
- 横竖屏切换：`ui()` 每次比较可用尺寸，变了就 `request_repaint()` 一次，
  不然旋转后可能还显示旧宽度排的画面，得等下一次触摸才刷新。
- **横屏布局**（触摸、高 < 520 点、宽 ≥ 640 点）：三栏——最左一条竖排**入口窄栏**
  （站站 / 车次 / 车站 / 设置，`theme::LANDSCAPE_RAIL_WIDTH` 72 点宽），中间是当前页的控件
  （站站把「模糊」挪到输入框**下面**一行，两个框因此各宽 130 点左右）+ 贴底的动作行，
  右边只放结果表。入口竖排是为了省高度：横铺一行要 43 点 `bar_height` 再加一条分隔线，
  而横屏最紧的就是高度。控件列底部那行是「数据版本 + 浅色/深色 + 折叠」，
  点「折叠」只收起控件列（`landscape_collapsed`），窄栏底部换成「展开」，
  结果表从约 530 点宽变成约 930 点（1005×463 真机横屏），六列全部铺开、不用横拖。
  窗口为 851×393 时表格拿到约 290 点高（7–8 行）。平板（1024×768）不命中这套，
  仍是竖排 + 底栏。
- **表格列可自定义**（`columns.rs` + 表格旁的「列设置」按钮）：三张结果表和停站表各自一份
  「显示哪些列、按什么顺序」。配置里存的是列名（`status` / `code` / `from` …，
  `config.columns`），**顺序就是显示顺序**；认不出的名字解析时直接丢掉。
  - 入口是表格自己的「列设置」按钮（触摸屏竖屏在**顶栏右上**，横屏没有顶栏时在左栏底栏
    与清空并排；桌面在查询行右端 / 详情抬头，另可右键表头）：桌面弹在按钮下面，
    触摸屏（Android）弹一个整页窗口
    （小弹层里拖排序容易拖飞）。清单里勾选控制
    显示，按住行上下拖动换顺序（触摸时整行 44 点高，按住即拖）；「自动」勾着时按窗口
    宽度挑列（手机六列、桌面加上历时/里程/类型/区段），任何勾选/拖动都会切成自定义。
    弹窗右下角「完成」、点遮罩或系统返回键收起。
  - 勾选把列排到已显示列的末尾；取消勾选把它送到清单最后；拖动只在已显示的
    列之间换顺序。
  - 表里至少留一列：取消最后一列时忽略这次点击。
  - 四张表都走同一套渲染：列宽由 `columns::Spec` 给（自然宽度 + `grow` 权重），
    `column_widths` 把多余宽度按权重分给文本列（站名、区段），放不下就保持自然宽度、
    交给外层横向滚动；表格本体 `drag_to_scroll(Never)`、列宽用 `Column::initial` 铺
    （状态列固定，其余列可拖分隔线调整；触摸时按住列分隔线约 0.4 秒再拖动，
    没按够时间的快速滑动不会改列宽；拖动中的表头加粗、分隔线高亮；窗口尺寸变化时
    重新按可用宽度分配），
    滚动全交给外层 `scrollable_table`（一个两向 `ScrollArea`）。
  - **停站表新增「停留」「累计均速」「区间均速」三列**：停留 `dwell_min`（始发/终到没有停留，显示 `---`）；
    累计均速 = 本站里程 ÷（始发开车 → 本站到达）；区间均速 = 与上一站里程差 ÷（上一站开车 → 本站到达，
    两列统一四舍五入）；首站没有区间，显示 `---`。
  - 手机上的整页详情只有一个**两向**滚动块（`detail_page_scroll`）：纵向滚整页（手指
    按在停站表上也能滚），横向滚停站表溢出的列。以前给停站表单独套一层横向滚动区，
    那一层的拖动会把手指整段吃掉——按在表上怎么拖页面都不动。
  - 表格右侧溢出不影响杂项（用时 / 交路 / 车型 / 开行计划日历）的宽度：杂项画在
    一个摆回视口左沿的子 `Ui` 里（`extras_left = page_left + content_margin`），
    宽度始终是视口宽，横滚时也不跟着左右跑。表格内容宽度仍按列宽算，窗口尺寸变化时
    重新自适应。

- **候选站是输入框下方的下拉列表**（`candidates_popup`，车站页与站站页共用），不再是表格上方
  那排 chip。量化过：单字查询（`南`）返回 24 个候选，393 点宽的模拟器上 4 行约 151 点，
  347 点的真机上 5 行约 190 点——竖屏结果区只有 620 点左右，等于吃掉两到三成；
  桌面窗口宽，24 个候选约 1.5 行（60 点/700 点），影响小得多，但同样没必要一直占着。
  现在：点输入框或打字时展开、选完/点别处/Esc 收起，高度上限 `content × 0.35`
  （4–8 行，键盘弹起时也不会顶到键盘上沿），超出的部分自己滚。选完会顺手
  `stop_text_input()`：键盘收起、列表收起，否则新查询又会带出 1 个候选。
  列表用 `Popup::from_response` + `CloseOnClickOutside`，行是整行可点的
  `Button::selected(…)`（未选中不画框，悬停/选中才有底色）。
- **同城组那一行 chip 删掉了**（2026-11，车站页与站站页都删）：它其实只是「把城市名替我打进输入框」——
  `refresh_station` 里点 chip 就是 `station_query = city` 再查一次，而模糊模式下
  输入完整城市名本来就会 `same_city_selection` 精确命中同一个组（实测「成都」→
  成都东/成都南/成都西/犀浦 全部铺进「筛选」）。它白白占一行，还只在模糊模式下出现。
  站站页原来也有一排同城组 chip，同样删掉（见下一条）。
- **站站页的两个输入框各挂一个下拉**：出发/到达哪个没解析出来（`od_missing`）就贴在哪个
  下面，列表是 `od_suggestions`（同一个 `candidates_popup`）。点候选填进对应那一格、重查、
  列表与键盘一起收起。原来这里是解析失败才出现的**两排 chip**（同城组 + 候选站），
  现在结果区不会被它们往下压。模糊模式下想查同城全组，把城市名输全即可
  （`same_city_selection` 精确命中）。
- 站站输入行的宽度由「剩余宽度 − ⇌ − 间距 − `TextEdit` 自身内边距」现算：
  之前用固定常量，算出来刚好等于可用宽度，最后 8 点间距就把「到达」挤到了下一行。
- **底栏**（`body()` 里的 `tab_bar_bottom` + `action_bar`）：标签页四等分放最底下，
  上面一行是当前页的动作与计数。三个查询页统一成同一个格式——**左边「清空」、
  后面跟开行统计**（`● 当日开行 ○ 当日不开行`）：`清空 ●31 ○6`。
  没有单独的「查询 / 刷新」按钮：三个页都是边打边查，那个兜底按钮已经删掉；
  输入为空时两样都没有，整条动作行就不画（`action_bar_needed`）。
  （「交换」不在这里：它是两个输入框中间的 `⇌`；「模糊」贴在自己的输入框旁边。）
  数据页不画动作行。
- 头部只剩一行 `标题 + 日期 + 主题`（桌面仍是标题行 + 标签行 + 日期行）。
- 筛选 chip（站站的车站筛选、车站的同城车站勾选）用 `theme::chip_height()`：触摸 30 点、
  桌面 22 点，一行能放更多个，也少占一行高。
- 站站竖屏：`出发 ⇌ 到达` 一行，日期与「模糊站名」同一行（在输入框下、筛选上）。
- 所有表格的滚动条都是**浮动细条**（`ScrollStyle::floating()`，触摸 6 点）：平时不占位、
  几乎看不见，滚动时才浮出来——粗滚动条在手机上要吃掉十几点宽度。
- 底栏按钮比普通控件再高 6 点（`theme::bar_height()`），拇指更好点。
- **站站与车站的结果表用同一套滚动结构**（`app/table.rs` 的 `scrollable_table`）：
  外层一个横竖都能滚的 `ScrollArea::both` 负责滚动，表格自身
  `drag_to_scroll(Never)`、列宽由 `Column::initial` 铺（可拖动分隔线调整），
  外层 `scrollable_table` 才知道内容有多宽。两个理由：
  1. `TableBuilder` 自带的滚动区**只有纵向**，列宽溢出时它把右边直接裁掉，手指也拖不出
     横向滚动——车站表在手机上「发车」那一列就是这样消失的；
  2. 「外层横向 + 内层纵向」两个 ScrollArea 也不行：内层会把手指拖动整段吃掉。

  初始列宽是算出来的（`状态 车次 车站 到达 发车` ≈ 400 点，站站六列 ≈ 428 点），
  比视口宽就横向滚，末列（车站的「始发 → 终到」、站站的「到达时间」）吃掉剩余宽度，
  所以横屏右栏、平板上不会在右边留一条空；用户拖动分隔线后以拖动结果为准。
  代价是表头跟着内容一起上下滚
  （不再钉在顶部）——和站站一直以来的行为一致，换来的是「一个容器同时管两个方向」。
- **拖到边界就停，没有橡皮筋**：egui 0.37 起 `KineticScrollStyle::rubber_band` 默认开着
  （iOS 那种越过边界有阻尼、松手弹回）。表格上的表现是「往右/往下拖出一片空白、松手
  回弹」，看起来像 Android 系统的 overscroll，实际是 `ScrollArea` 自己算的——
  `theme::apply_spacing` 里把它关掉，每帧末尾偏移被夹回 `0..=max`，越过边界一格都不动。
  惯性滑行（`decay_time`）保留。
  > 注意：任何**新建**的 `ScrollStyle`（比如 `ScrollStyle::floating()`）都会把
  > `kinetic` 拉回默认值（含 `rubber_band: true`）。改滚动条粗细时要继承
  > `ui.spacing().scroll` 再改，否则橡皮筋会悄悄回来（`scrollable_table` 里踩过）。
- 站站结果在竖屏用六列表：`状态 车次 出发站 出发时间 到达站 到达时间`。初始列宽固定、
  允许横向溢出；滚动条改成浮动的细条（`ScrollStyle::floating()`，平时不占位、
  几乎看不见）。
- 经由入口写成 `经由 61 途经点 · 1463 km …… 查看 ▸`：入口收起时点数和里程是最有用的
  两个量，所以只留这两项，「车站 N」省掉（那要看「只看车站」勾上以后的条数）。
  经由页抬头里不再重复这一行——那里的点数/里程从表里数得出来，写上去只是把表格往下压。
  入口上下各一条细线（由入口自己画，调用方不要再补 `ui.separator()`，否则双线且留白不等）。
- 桌面与手机统一：开行计划月历直接**内嵌在杂项（餐车等）下方**，不画入口、不弹窗；
  抬头下面已经写过开行区间，月历抬头里不再重复。桌面上宽屏入口条只留经由一格
  （`entry_bar_ui`），窄屏和手机整页仍是标题下面一行经由。
- 经由页（Android）：和车次详情一样是**整页**——点「经由」后由 `body` 直接替换详情（不叠
  `Modal`、不留遮罩与圆角边框），顶部「返回」/ 系统返回键 / Esc 退回详情，转屏时随新尺寸重排；
  桌面窄窗和宽屏分栏放不下时仍用居中弹窗。抬头只留粗体车次（`返回 D6709 ☐只看车站`），路由与「经由」二字
  在手机上省掉；图例（`● 停站 ● 换线 ● 非办客`）优先并进这一行，放不下（手机竖屏）
  才另起一行，那一行按一行小字取高。桌面弹窗同理，图例通常直接跟在抬头右端。
  线路列遇到 `A/B` 这种跨线站时按 `/` 拆成多行、每条线占一行，
  行高按段数放大（桌面仍是一行 + 省略号，悬停看全）。
  多行用一个带 `
` 的 Label 渲染，**不要**用 `ui.vertical` + 多个 Label：后者在
  表格单元格里会贴顶，上下内边距一多一少（实测 30/58 px，改成单 Label 后与
  普通行一致：上 51、下 46 px）。
- 车次详情是**整页**（列表被替换），而且**手机上看详情时连 App 顶栏都不画**
  （`touch_page`：触摸 + 窄屏；竖屏横屏都一样）——这一页自己有「车次 + 返回」，
  上面再顶一条抬头只是白占一行（实测竖屏多出约 44 点，停站表从 8 行变 13 行）。标题栏与「经由」窄条固定在上面，下面只有一个滚动块
  （时刻表 → 杂项）。经由不跟着滚——它是一条入口+摘要，翻长停站表时滑走就得先滚回顶部
  才找得回来。经由页本身也是**整页**（不是模态）：打开时替换详情，返回回到详情原来的滚动位置。
- 「设置」页是第四个标签页（原「数据」页）：宽屏为左侧栏目导航 + 右侧内容，窄屏 / 手机
  为单列整页滚动（外观 → 表格 → 启动 → 搜索历史 → 数据 → 关于）。手机上没有桌面专属的
  「渲染后端」选择；「外观」保留深浅色 / 界面缩放 / 表格行高。
- 设置页每行共用同一套排版：左边标签列固定宽（`theme::SETTING_LABEL_WIDTH`），
  右边是控件，各行才对得齐。深浅色三个选项用 `Button` + `frame_when_inactive(true)`：
  `Button::selectable` 只在选中时画边框，未选中的三个字看起来是正文，不像能点。
  站站 / 车站的模糊开关在各自的查询行末尾，设置页不再重复。
- 「当前数据」的五条信息统一成「标签 + 等宽值」（`data.rs` 的 `info_row`）：标签列等宽、
  行高一致，路径在值列里换行。原来「数据 / 构建于」是等宽白字连排、「大小 / 位置」是
  灰色小字，读起来像五段互不相干的东西。
- 深浅色（跟随系统 / 浅色 / 深色）存在配置的 `ui.theme` 里，头部按钮与设置页共用同一入口。
- 标签页名称：站站 / 车次 / 车站 / 设置（桌面同一套）。

## 7 验证记录

| 项 | 结果 |
|---|---|
| 首启无数据 | 落在恢复页，显示「还没有时刻表数据」+ 下载/导入入口 |
| 旧结构的库（桌面验证，同一份 `data.rs`） | 把库的 `meta.schema_version` 改成 7 → 恢复页「数据需要重建 / 库结构版本 7，当前工具是 8」+ 主按钮；点「下载并重建」→ 2.4 MB 下载 · 解码 · 写入，末了自动重开库回到查询页（表头变「数据 2026-12-12」，`G531` 查出 5 条）|
| 应用内下载 | 2.3 MB → 数据 20261114 · 车站 3330 · 车次 15131，42.1 MB，约 3 秒 |
| 重开数据库 | 下载完成后自动切回查询页，`G12` 查出 68 条 |
| 导出备份 | 系统「保存到」→ Downloads，`llt-timetable-20261114-20261108-0250.sqlite`（42.1 MB）|
| 导入备份 | 系统选择器选中同一份 → 校验通过 → 「已导入 …（数据 20261114）」|
| 系统栏 / 软键盘 | 状态栏 136 px、导航栏 132 px、键盘 912 px 三种缩进都正确让开了 |
| 系统栏图标颜色 | 真机切「浅色」：状态栏时间/信号/电量立刻变黑（导航栏外观一并切）；浅色下杀进程重启（配置里存的就是浅色）第一帧就是黑图标；深色回去变白；浅色下按 Home 再回来仍是黑 |
| 打字后键盘 | 车次页打一个字母、站站按 Enter 跳到到达框，键盘都保持弹出 |
| 键盘弹出时的布局 | 键盘浮在界面之上，底栏与列表**原位不动**（`ADJUST_NOTHING` + 只算 systemBars） |
| 返回手势 / 返回键 | 列清单 → 经由 → 车次详情 → 「← 站站 / 车次」那一跳 → 退出应用，逐层后退；左右边缘滑动与返回键等价（真机实测） |
| 横竖屏 | 旋转后自动重绘一次（比较可用尺寸），宽屏布局立刻生效 |
| 输入法 | 中文合成、`G12` 输入、回车触发查询都正常 |
| 同城组（删除后） | 模糊 + 输入「成都」：不出现任何 chip 行，筛选里直接给出 成都东/成都南/成都西/犀浦，结果表满高；非模糊 + 「南京」仍只查单站 |
| 表格自定义列 | 模拟器：设置页关掉「自动」、给站站加上「里程」→ 站站表出现 7 列并按列宽横滚；停站表勾「停留」「累计均速」「区间均速」→ 详情页出现三列（首站/终到 `---`，G547 累计均速 224 km/h 与 1318 km / 5h53 吻合），整页横滚时杂项、日历不跟着走 |
| 手机详情页不画顶栏 | 真机 + 模拟器：竖屏、横屏打开车次详情，页首直接是「车次 + 返回」；关掉详情后列表页的顶栏照旧（横屏本来就不画，改由左栏底部给版本/主题） |
| 站站候选站（下拉） | 出发「北京朝」/到达「南」：不出现任何 chip 行；点哪个输入框就在它下面弹候选（8 个、可滚），点「北京朝阳」填进出发、重查、列表与键盘收起；同一套代码也验证了到达侧 |
| 车站候选站（下拉） | 查询「南」时 24 个候选：点输入框在下方展开（最多 8 行、超出滚动、不压结果表），点「南京」后列表收起、键盘收起、结果表满高；点别处收起；结果为空时提示语改为「点输入框从候选站里挑一个」。桌面 1400×830 上同一套列表贴在输入框下方、宽度跟随输入框 |
| 收起键盘（真机 + 模拟器） | 打字时按返回 / 键盘上的「收起」：键盘不再自己弹回（等 5 秒仍收着），输入框放开焦点（不再有聚焦边框），文字保留；再点输入框键盘照常弹出。切输入框（出发 → 到达）键盘不丢 |
| 真机（vivo / Android 17 / arm64） | 覆盖安装保留原库；查询、详情、经由、底栏、输入法均正常；检查更新 20261108 → 20261114；状态栏 140 px 让开正确 |
| 工具链升级后（JDK 25 / Gradle 9.9 / AGP 9.5.1 / compileSdk 36） | 真机与模拟器都重新安装验证通过；targetSdk 36 的强制 edge-to-edge 下缩进仍然正确；明文 HTTP 的版本接口照常可用 |
| 底栏 | 标签页 + 动作行落在底部；车次页从「输入 + 计数 + 表格」变成「输入 + 表格」，多出约 2 行 |
| 输入框第一次点按（模拟器） | 已有文字保留并全选、结果不清空；再点一次定位光标；键盘不丢 |
| 键盘弹出时再点同一输入框（真机 vivo / Android 17 + 模拟器 Android 13） | 改前真机第二次点按有多次 `onRequestHide`/`onRequestShow`（约 470 ms 后才 `onShown`）、模拟器多下发两次 `ImeBridge.showSoftInput()`；改后按下帧同步 `keepShown`，真机在 insets 报收起时立刻补回（1 次 show、hide 在动画起时被取消），模拟器 0 次重复 show，`mInputShown` 始终为 true。切框 / 打字 / 返回收起 / 再点均正常，打字后立刻按返回也能收起 |
| 软键盘动作键（模拟器） | 站站「出发」显示「下一项」（→），按了焦点到到达框、键盘保持；车次 / 到达框显示「搜索」（🔍），按了收键盘、结果列表留在原页（不再打开第一条详情） |
| 站站出发候选（模拟器） | 只填出发站也会展开候选（「北京朝」→「北京朝阳」）；点选或按「下一项」后焦点到到达框、键盘保持 |
| 紧凑头部 | 一行头部（标题 + 日期 + 主题），比原来三行多出约 2 行列表空间 |
| 开行计划 | 整页详情尾部（餐车后）内嵌月历：G531（`t.rule=(7,15)`）11-01/02 开行、11-03~05 停开、11-06 起再开行，与 `tools/runchart.py` 逐日一致 |
| 站站结果表滚动（真机 + 模拟器） | 竖屏六列 428 点 > 视口，横着拖能一路拖到「到达时间」；竖着拖能翻到底；到边界后往同方向再拖，表格**一格不动**、不出现空白、松手也不弹 |
| 车站结果表滚动（真机 + 模拟器） | 改前：宽度溢出时直接裁掉「发车」列、且完全不能横向滚（旧版实测截图）。改后：竖屏可横拖到「发车」+`+N天`，竖拖翻 1196 行；两个方向到边界都硬停（`ScrollArea` 的 `content=400 / inner=360.7 → max_offset=39.3`，拖到底后偏移就是 39.3）|
| 横屏 | 站站六列（≈428）在右栏里放得下，末列吃掉剩余宽度，不用横拖；车站五列同样铺满；旋转后旧偏移被夹回合法范围 |
| 经由页（触屏整页） | 竖屏 / 横屏打开后铺满内容区、不压暗背景；点「返回」回到详情原处；转屏不自动关闭，按新尺寸重排（桌面弹窗才按 `via_page_size` 自动关闭并给 `Area` id 编尺寸） |
| 开行计划翻月 | `‹ 2026 年 11 月 ›` 两个按钮 37×37、箭头 19 点加粗；区间文字只在标题下面写一次（日历抬头里不再重复） |
| 设置页 | 深浅色三个选项都是按钮形状（选中带底色），与界面缩放、表格行高同在「外观」；“当前数据”五行为同一格式、行高一致，路径换行 |
| 移动端弹窗点遮罩关闭（真机 vivo / Android 17） | 筛选弹层、定制中转弹层、列清单整页弹窗均能打开且不会首帧误关；点弹窗外遮罩收起（定制弹层条件为默认时一并退出定制模式），点内容和「完成」行为不变 |
| APK 体积 | 13.2 MB（不含数据库）|

## 8 已知限制与后续

1. **只验过一台真机**（vivo / Android 17）。其它 ROM 的字体、刘海、手势导航
   `getRootWindowInsets()` 返回值，以及明文 HTTP 是否被运营商劫持，仍需实测。
2. **返回是「收到后台」而不是退出进程**：`activity.finish()` 会销毁 Activity 但进程还活着，
   而 winit 的事件循环一个进程只能建一次，再从桌面进来接不上新窗口，界面就是黑的（实测）。
   现在调 `moveTaskToBack(true)`：看起来退出、事件循环保留；系统真把进程杀了，下次启动
   会走完整的 `onCreate` → `android_main`。
3. **横屏左栏会滚动**：控件多的页面（站站的「出发/到达」筛选）在 393 点高的横屏里
   放不进一屏，需要滑一下左栏；没有再把筛选压成一行（会挤掉输入框的宽度）。
4. **剪贴板**：Android 侧没有开 eframe 的 `clipboard`（arboard 无 Android 后端），
   输入框里不能长按粘贴。
5. **键盘盖住底栏**：为了让布局不跳动，键盘是「浮层」而不是挤压布局，打字时看不到
   底栏（按右下角的「搜索 / 下一项」或点结果区收键盘即可）。
6. **结果表的表头会跟着滚**：改用「外层 `ScrollArea::both` + 固定列宽」的副作用——
   表头成了内容的一部分，竖向拖动时一起滑走。想要钉住表头，就只能在「横向可拖」和
   「纵向自带滚动区（带固定表头）」之间二选一；后者横向只能拖滚动条，手机上基本不可用。
7. **字体覆盖有限**：随包的 `llt-bold.otf` / `llt-bold-jp.otf` 是按库内字符 + 源码文案 +
   三语译表 + 假名/符号范围做的子集（见 §2.4，不整包收录 GB2312 / JIS X 0208）。桌面端缺字还有 eframe 的
   `system_fonts` 兜底，Android 没有：系统 CJK 里没有、子集里也没有的字（生僻字、罕见符号）
   会退化成系统字体（常规字重）或豆腐块；数据 / 译表新增大量新字符后用
   `py scripts/data/make_bold_font.py` 重新生成并用 `py scripts/data/i18n_check.py --fonts`
   检查。另外 `⇌`（交换按钮）这类符号在部分 ROM 的系统 CJK 里缺失，靠随包字体挂在字体链末尾
   兜底（§2.4）——目前只在 vivo / Android 17 上验过。
8. **备份校验只到结构层**：查 `application_id`、结构版本、必需表；不做内容哈希。
9. **下载失败只能整份重来**：没有断点续传；镜像只有明文 HTTP，被劫持/不可达时
   只能靠「导入备份」兜底。
10. **没有应用图标**，也没有 32 位 ABI（`armeabi-v7a` / `x86`）；发布包只含 `arm64-v8a`，
    `x86_64` 仅作本地模拟器测试包。
11. **数据页的日志只有 3 行**：够看「下载 / 解包 / 解码 / 写入」，不做滚动日志。
