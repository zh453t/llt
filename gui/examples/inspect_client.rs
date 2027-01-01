//! 连接运行中的 `llt-gui`（需以 `--features inspection` 构建并带 `EGUI_INSPECTION`），
//! 通过 egui inspection 协议读界面树、注入输入、改窗口尺寸与截图。
//!
//! 给 `scripts/debug/scenario.ps1` 与 agent 临时调试用：不依赖 `egui-mcp` 或合成鼠标，
//! 远程会话里也能走。协议与本工具都只读 / 驱动进程内界面，不会写数据库或联网。
//!
//! 用法：
//! ```text
//! inspect_client --addr 127.0.0.1:5719 info
//! inspect_client --addr 127.0.0.1:5719 tree [--grep 文本] [--all]
//! inspect_client --addr 127.0.0.1:5719 shot out/shot.png [--scale 1.0]
//! inspect_client --addr 127.0.0.1:5719 resize 1280 800
//! inspect_client --addr 127.0.0.1:5719 click "路线" [--clickable] [--exact]
//! inspect_client --addr 127.0.0.1:5719 scroll 400 [--at X,Y]
//! inspect_client --addr 127.0.0.1:5719 type "北京南"
//! inspect_client --addr 127.0.0.1:5719 key enter
//! inspect_client --addr 127.0.0.1:5719 smoke --out out/agent/smoke
//! ```

use std::fmt::Write as _;
use std::fs;
use std::io::BufReader;
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use egui_inspection::protocol::read_handshake;
use egui_inspection::{Request, Response, read_message, write_message};
use llt_gui::egui::{
    Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase, Vec2,
    accesskit,
};

const DEFAULT_ADDR: &str = "127.0.0.1:5719";
const DEFAULT_WAIT: Duration = Duration::from_secs(15);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

struct Client {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Client {
    /// 连上运行中的 app；启动初期端口可能还没就绪，重试到 `wait` 结束。
    fn connect(addr: &str, wait: Duration) -> Result<Self> {
        let deadline = Instant::now() + wait;
        let stream = loop {
            match TcpStream::connect(addr) {
                Ok(stream) => break stream,
                Err(err) if Instant::now() < deadline => {
                    let _ = err;
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(err) => {
                    return Err(err).with_context(|| {
                        format!("连不上 {addr}（GUI 没启动或没开 inspection？）")
                    });
                }
            }
        };
        stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
        stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
        let writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);
        let version = read_handshake(&mut reader).context("读 inspection 握手失败")?;
        if version != egui_inspection::PROTOCOL_VERSION {
            bail!(
                "协议版本不匹配：GUI 是 v{version}，客户端是 v{}",
                egui_inspection::PROTOCOL_VERSION
            );
        }
        Ok(Self { reader, writer })
    }

    fn request(&mut self, req: Request) -> Result<Response> {
        write_message(&mut self.writer, &req).context("发送 inspection 请求失败")?;
        let response: Response =
            read_message(&mut self.reader).context("读 inspection 响应失败")?;
        if let Response::Error { message } = &response {
            bail!("inspection 请求失败：{message}");
        }
        Ok(response)
    }

    fn info(&mut self) -> Result<Response> {
        self.request(Request::GetInfo)
    }

    fn tree(&mut self) -> Result<TreeSnapshot> {
        let response = self.request(Request::GetTree)?;
        let Response::Tree {
            step,
            pixels_per_point,
            accesskit,
        } = response
        else {
            bail!("GetTree 的响应类型不对：{}", response_name(&response));
        };
        let update = accesskit.context("界面还没产出 AccessKit 树")?;
        Ok(TreeSnapshot {
            step,
            _pixels_per_point: pixels_per_point,
            nodes: update.nodes,
        })
    }

    fn settle(&mut self, max_steps: u64) -> Result<()> {
        let response = self.request(Request::Settle { max_steps })?;
        let Response::Settled { settled, .. } = response else {
            bail!("Settle 的响应类型不对：{}", response_name(&response));
        };
        // 焦点落在输入框时光标闪烁会持续请求重绘，`Settle` 可能报「未停下」；
        // 对场景验证来说已经跑够步数、状态稳定即可，不把它当成失败。
        if !settled {
            eprintln!("提示：界面在 {max_steps} 帧内仍在重绘（已继续）");
        }
        Ok(())
    }

    fn resize(&mut self, width: u32, height: u32) -> Result<()> {
        match self.request(Request::Resize { width, height })? {
            Response::Done => {}
            other => bail!("Resize 的响应类型不对：{}", response_name(&other)),
        }
        self.settle(40)?;
        Ok(())
    }

    fn apply_events(&mut self, events: Vec<Event>) -> Result<()> {
        match self.request(Request::ApplyEvents { events })? {
            Response::Done => {}
            other => bail!("ApplyEvents 的响应类型不对：{}", response_name(&other)),
        }
        self.settle(40)?;
        Ok(())
    }

    fn screenshot(&mut self, path: &Path, scale: f32) -> Result<()> {
        let response = self.request(Request::GetScreenshot {
            pixels_per_point: Some(scale),
        })?;
        let Response::Screenshot(png) = response else {
            bail!("GetScreenshot 的响应类型不对：{}", response_name(&response));
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .with_context(|| format!("建截图目录失败：{}", parent.display()))?;
        }
        fs::write(path, &png.bytes).with_context(|| format!("写截图失败：{}", path.display()))?;
        println!(
            "截图 {}（{}×{}，{} 字节）",
            path.display(),
            png.size[0],
            png.size[1],
            png.bytes.len()
        );
        Ok(())
    }

    fn click_node(&mut self, pos: Pos2) -> Result<()> {
        // 按下、松手各走一帧：egui 的点击判定跨帧，跟真实鼠标一样。
        self.apply_events(vec![Event::PointerMoved(pos)])?;
        self.apply_events(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }])?;
        self.apply_events(vec![Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }])?;
        Ok(())
    }

    fn type_text(&mut self, text: &str) -> Result<()> {
        self.apply_events(vec![Event::Text(text.to_owned())])
    }

    fn key(&mut self, key: Key) -> Result<()> {
        self.apply_events(vec![Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])?;
        self.apply_events(vec![Event::Key {
            key,
            physical_key: None,
            pressed: false,
            repeat: false,
            modifiers: Modifiers::NONE,
        }])
    }

    /// 把指针移到 `pos` 上滚轮滚动 `dy` 逻辑点（正值向下滚，显示更下方的内容）。
    fn scroll(&mut self, dy: f32, pos: Pos2) -> Result<()> {
        self.apply_events(vec![Event::PointerMoved(pos)])?;
        // egui 的 delta 表示「内容移动方向」：内容往上移才是向下翻页，所以取负。
        self.apply_events(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: Vec2::new(0.0, -dy),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        }])
    }
}

struct TreeSnapshot {
    step: u64,
    _pixels_per_point: f32,
    nodes: Vec<(accesskit::NodeId, accesskit::Node)>,
}

impl TreeSnapshot {
    fn text(node: &accesskit::Node) -> String {
        match (node.label(), node.value()) {
            (Some(label), Some(value)) if !value.is_empty() && value != label => {
                format!("{label} | {value}")
            }
            (Some(label), _) if !label.is_empty() => label.to_owned(),
            (_, Some(value)) if !value.is_empty() => value.to_owned(),
            _ => node.placeholder().unwrap_or("").to_owned(),
        }
    }

    fn find_text(&self, needle: &str, exact: bool) -> Option<&accesskit::Node> {
        self.nodes.iter().map(|(_, node)| node).find(|node| {
            let text = Self::text(node);
            if exact {
                text == needle
            } else {
                text.contains(needle)
            }
        })
    }

    fn find_placeholder(&self, text: &str) -> Option<&accesskit::Node> {
        self.nodes
            .iter()
            .map(|(_, node)| node)
            .find(|node| node.placeholder() == Some(text))
    }

    fn find_clickable(&self, needle: &str) -> Option<&accesskit::Node> {
        self.nodes.iter().map(|(_, node)| node).find(|node| {
            Self::text(node).contains(needle)
                && node.role() != accesskit::Role::Label
                && node.role() != accesskit::Role::TextInput
        })
    }

    /// 界面里所有节点矩形的并集中心：没显式给 `--at` 时的滚动落点。
    fn viewport_center(&self) -> Pos2 {
        let mut rect: Option<accesskit::Rect> = None;
        for (_, node) in &self.nodes {
            let Some(bounds) = node.bounds() else {
                continue;
            };
            rect = Some(match rect {
                None => bounds,
                Some(current) => {
                    let mut merged = current;
                    merged.x0 = merged.x0.min(bounds.x0);
                    merged.y0 = merged.y0.min(bounds.y0);
                    merged.x1 = merged.x1.max(bounds.x1);
                    merged.y1 = merged.y1.max(bounds.y1);
                    merged
                }
            });
        }
        match rect {
            Some(rect) if rect.width() > 0.0 && rect.height() > 0.0 => Pos2::new(
                ((rect.x0 + rect.x1) * 0.5) as f32,
                ((rect.y0 + rect.y1) * 0.5) as f32,
            ),
            _ => Pos2::new(200.0, 200.0),
        }
    }

    fn assert_text(&self, needle: &str) -> Result<()> {
        if self.find_text(needle, false).is_some() {
            Ok(())
        } else {
            let shown = self
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let text = Self::text(node);
                    (!text.is_empty()).then_some(text)
                })
                .collect::<Vec<_>>();
            bail!(
                "界面树里找不到「{needle}」；当前有文字的节点：{}",
                shown.join(" / ")
            );
        }
    }

    fn dump(&self, grep: Option<&str>, all: bool) -> String {
        let mut out = String::new();
        writeln!(
            out,
            "step {}（pixels_per_point={}）",
            self.step, self._pixels_per_point
        )
        .ok();
        for (_, node) in &self.nodes {
            let text = Self::text(node);
            if let Some(grep) = grep
                && !text.contains(grep)
            {
                continue;
            }
            if !all && text.is_empty() {
                continue;
            }
            let bounds = node
                .bounds()
                .map(|r| {
                    format!(
                        "[{:.0},{:.0} {:.0}×{:.0}]",
                        r.x0,
                        r.y0,
                        r.x1 - r.x0,
                        r.y1 - r.y0
                    )
                })
                .unwrap_or_else(|| "[无矩形]".to_owned());
            writeln!(out, "{:?} {bounds} {text}", node.role()).ok();
        }
        out
    }
}

impl Client {
    fn click_text(&mut self, needle: &str, exact: bool, clickable: bool) -> Result<()> {
        let snapshot = self.tree()?;
        let node = if clickable {
            snapshot.find_clickable(needle)
        } else {
            snapshot.find_text(needle, exact)
        }
        .ok_or_else(|| anyhow!("界面树里找不到可点的「{needle}」"))?;
        let bounds = node
            .bounds()
            .ok_or_else(|| anyhow!("「{needle}」没有可点矩形"))?;
        let pos = Pos2::new(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        self.click_node(pos)
    }

    fn click_placeholder(&mut self, placeholder: &str) -> Result<()> {
        let snapshot = self.tree()?;
        let node = snapshot
            .find_placeholder(placeholder)
            .ok_or_else(|| anyhow!("界面树里找不到占位符「{placeholder}」的输入框"))?;
        let bounds = node
            .bounds()
            .ok_or_else(|| anyhow!("输入框「{placeholder}」没有矩形"))?;
        let pos = Pos2::new(
            ((bounds.x0 + bounds.x1) * 0.5) as f32,
            ((bounds.y0 + bounds.y1) * 0.5) as f32,
        );
        self.click_node(pos)
    }
}

fn response_name(response: &Response) -> &'static str {
    match response {
        Response::Info { .. } => "Info",
        Response::Tree { .. } => "Tree",
        Response::Screenshot(_) => "Screenshot",
        Response::Done => "Done",
        Response::Settled { .. } => "Settled",
        Response::Error { .. } => "Error",
    }
}

struct Parsed {
    addr: String,
    wait: Duration,
    params: Vec<String>,
    flags: Vec<(String, Option<String>)>,
}

fn parse_args(args: Vec<String>) -> Result<Parsed> {
    let mut addr = DEFAULT_ADDR.to_owned();
    let mut wait = DEFAULT_WAIT;
    let mut params = Vec::new();
    let mut flags = Vec::new();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if let Some(value) = arg.strip_prefix("--addr=") {
            addr = value.to_owned();
        } else if arg == "--addr" {
            addr = iter.next().context("--addr 后面缺地址")?;
        } else if let Some(value) = arg.strip_prefix("--wait=") {
            wait = Duration::from_millis(value.parse().context("--wait 要毫秒数")?);
        } else if arg == "--wait" {
            let value = iter.next().context("--wait 后面缺毫秒数")?;
            wait = Duration::from_millis(value.parse().context("--wait 要毫秒数")?);
        } else if arg.starts_with("--") {
            // 选项值：`--out DIR` 或裸开关 `--exact` / `--all`
            let takes_value = matches!(
                arg.as_str(),
                "--grep" | "--out" | "--scale" | "--locale" | "--at"
            );
            let value = takes_value.then(|| iter.next()).flatten();
            flags.push((arg, value));
        } else {
            params.push(arg);
        }
    }
    Ok(Parsed {
        addr,
        wait,
        params,
        flags,
    })
}

impl Parsed {
    fn flag(&self, name: &str) -> Option<Option<&str>> {
        self.flags
            .iter()
            .find(|(flag, _)| flag == name)
            .map(|(_, value)| value.as_deref())
    }

    fn has(&self, name: &str) -> bool {
        self.flags.iter().any(|(flag, _)| flag == name)
    }
}

fn run() -> Result<()> {
    let parsed = parse_args(std::env::args().skip(1).collect())?;
    let command = parsed.params.first().map(String::as_str).context(
        "缺少命令（info / tree / shot / resize / click / scroll / type / key / wait / smoke）",
    )?;
    if command == "wait" {
        // 只等端口来说话，不读别的。
        let mut client = Client::connect(&parsed.addr, parsed.wait)?;
        let _ = client.info()?;
        println!("已连接 {}", parsed.addr);
        return Ok(());
    }
    let mut client = Client::connect(&parsed.addr, parsed.wait)?;
    match command {
        "info" => {
            let info = client.info()?;
            printerr_response(&info);
        }
        "tree" => {
            let tree = client.tree()?;
            let grep = parsed
                .flag("--grep")
                .and_then(|value| value.map(str::to_owned));
            print!("{}", tree.dump(grep.as_deref(), parsed.has("--all")));
        }
        "shot" => {
            let path = parsed
                .params
                .get(1)
                .context("shot 需要输出路径：shot <path>")?;
            let scale = parsed
                .flag("--scale")
                .and_then(|value| value)
                .map(str::parse::<f32>)
                .transpose()
                .context("--scale 要数字")?
                .unwrap_or(1.0);
            client.screenshot(Path::new(path), scale)?;
        }
        "resize" => {
            let width: u32 = parsed
                .params
                .get(1)
                .context("resize 需要宽高：resize <width> <height>")?
                .parse()
                .context("宽度要整数")?;
            let height: u32 = parsed
                .params
                .get(2)
                .context("resize 需要宽高：resize <width> <height>")?
                .parse()
                .context("高度要整数")?;
            client.resize(width, height)?;
            println!("已改为 {width}×{height}");
        }
        "click" => {
            let needle = parsed
                .params
                .get(1)
                .context("click 需要文字：click <文本> [--clickable] [--exact]")?;
            client.click_text(needle, parsed.has("--exact"), parsed.has("--clickable"))?;
            println!("已点击「{needle}」");
        }
        "scroll" => {
            let dy: f32 = parsed
                .params
                .get(1)
                .context("scroll 需要滚动量：scroll <dy> [--at X,Y]")?
                .parse()
                .context("滚动量要数字")?;
            let pos = match parsed.flag("--at").and_then(|value| value) {
                Some(at) => {
                    let mut parts = at.split(',');
                    let x: f32 = parts
                        .next()
                        .context("--at 要 X,Y")?
                        .parse()
                        .context("--at 的 X 要数字")?;
                    let y: f32 = parts
                        .next()
                        .context("--at 要 X,Y")?
                        .parse()
                        .context("--at 的 Y 要数字")?;
                    Pos2::new(x, y)
                }
                None => {
                    // 也接受位置参数：scroll <dy> <x> <y>。
                    match (parsed.params.get(2), parsed.params.get(3)) {
                        (Some(x), Some(y)) => Pos2::new(
                            x.parse().context("X 要数字")?,
                            y.parse().context("Y 要数字")?,
                        ),
                        _ => client.tree()?.viewport_center(),
                    }
                }
            };
            client.scroll(dy, pos)?;
            println!("已滚动 {dy} 点（落点 {:.0},{:.0}）", pos.x, pos.y);
        }
        "type" => {
            let text = parsed.params.get(1).context("type 需要文字：type <文本>")?;
            client.type_text(text)?;
            println!("已输入「{text}」");
        }
        "key" => {
            let name = parsed
                .params
                .get(1)
                .map(String::as_str)
                .context("key 需要键名：key enter / tab / escape / up / down")?;
            let key = match name.to_ascii_lowercase().as_str() {
                "enter" | "return" => Key::Enter,
                "tab" => Key::Tab,
                "escape" | "esc" => Key::Escape,
                "up" => Key::ArrowUp,
                "down" => Key::ArrowDown,
                "left" => Key::ArrowLeft,
                "right" => Key::ArrowRight,
                "home" => Key::Home,
                "end" => Key::End,
                "pageup" => Key::PageUp,
                "pagedown" => Key::PageDown,
                other => bail!("不认识的键名：{other}"),
            };
            client.key(key)?;
            println!("已按键 {name}");
        }
        "smoke" => {
            let out = parsed
                .flag("--out")
                .and_then(|value| value)
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("out/agent/smoke"));
            let locale = parsed
                .flag("--locale")
                .and_then(|value| value)
                .unwrap_or("zh-cn");
            smoke(&mut client, &out, SmokeText::for_locale(locale))?;
        }
        other => bail!("不认识的命令：{other}"),
    }
    Ok(())
}

/// 冒烟场景断言用到的界面文案（按界面语言取 `ui.tsv` 里的对应值）。
struct SmokeText {
    tabs: [&'static str; 4],
    placeholders: [&'static str; 2],
    route_view: &'static str,
    depart_after: &'static str,
    link_prefix: &'static str,
    link_contains: &'static str,
    run_plan: &'static str,
    /// 桌面详情面板的关闭按钮。
    close: &'static str,
    /// 触摸整页详情的返回按钮（`-Touch` 时没有 `close`）。
    back: &'static str,
}

impl SmokeText {
    fn for_locale(locale: &str) -> Self {
        match locale {
            "en" => Self {
                tabs: ["Journey", "Train", "Station", "Settings"],
                placeholders: ["From", "To"],
                route_view: "Route",
                depart_after: "Depart after",
                link_prefix: "Open ",
                link_contains: "train details",
                run_plan: "Running calendar",
                close: "Close",
                back: "Back",
            },
            "ja" => Self {
                tabs: ["駅間", "列車", "駅", "設定"],
                placeholders: ["出発駅", "到着駅"],
                route_view: "路線",
                // 触摸摘要里中间夹着时间（「出発は 12:01 以降」），只匹配前缀兼容桌面与触摸。
                depart_after: "出発は",
                link_prefix: "",
                link_contains: "列車詳細を開く",
                run_plan: "運転計画",
                close: "閉じる",
                back: "戻る",
            },
            _ => Self {
                tabs: ["站站", "车次", "车站", "设置"],
                placeholders: ["出发站", "到达站"],
                route_view: "路线",
                depart_after: "出发晚于",
                link_prefix: "打开 ",
                link_contains: "车次详情",
                run_plan: "开行计划",
                close: "关闭",
                back: "返回",
            },
        }
    }
}

/// 冒烟场景：站站查询 → 结果 / 路线切换 → 打开车次详情，逐步断言界面树并截图。
///
/// 依赖 `scripts/debug/scenario.ps1` 给的确定性环境：固定日期 / 钟点、全新配置、
/// 焦点在站站页。断言只看界面树里的文字和截图是否落盘，不改任何业务状态文件。
fn smoke(client: &mut Client, out: &Path, text: SmokeText) -> Result<()> {
    fs::create_dir_all(out).with_context(|| format!("建输出目录失败：{}", out.display()))?;

    // 1. 首屏：站站页与查询框都在。
    let tree = client.tree()?;
    for needle in text.tabs.iter().chain(text.placeholders.iter()).copied() {
        tree.assert_text(needle)
            .with_context(|| format!("首屏缺少「{needle}」"))?;
    }
    client.screenshot(&out.join("01-od-empty.png"), 1.0)?;

    // 2. 查北京南 → 上海虹桥（输入保留 canonical 中文；显示语言由数据语言决定）。
    client.click_placeholder(text.placeholders[0])?;
    client.type_text("北京南")?;
    client.click_placeholder(text.placeholders[1])?;
    client.type_text("上海虹桥")?;
    let tree = client.tree()?;
    tree.assert_text("北京南")
        .context("输入后出发站没显示在界面上")?;
    tree.assert_text("上海虹桥")
        .context("输入后到达站没显示在界面上")?;
    // 结果表里至少出现一趟车的车次号（G/D/C/T/K/Z… 开头）。
    let has_train = tree.nodes.iter().any(|(_, node)| {
        let text = TreeSnapshot::text(node);
        text.starts_with('G') || text.starts_with('D') || text.starts_with('C')
    });
    if !has_train {
        bail!(
            "查询后界面树里没有车次号；当前树：\n{}",
            tree.dump(None, false)
        );
    }
    client.screenshot(&out.join("02-od-table.png"), 1.0)?;

    // 3. 切路线视图：卡片上有「路线」相关文字（路线视图按钮写的是下一视图，
    //    所以先点「路线」）。
    client.click_text(text.route_view, true, true)?;
    let tree = client.tree()?;
    tree.assert_text(text.depart_after)
        .context("路线视图没有参数区")?;
    client.screenshot(&out.join("03-od-route.png"), 1.0)?;

    // 4. 点卡片上的车次链接打开详情。路线卡片可能很多，取最靠上的一条（应在首屏内）。
    let tree = client.tree()?;
    let link = tree
        .nodes
        .iter()
        .map(|(_, node)| node)
        .filter(|node| {
            let node_text = TreeSnapshot::text(node);
            node_text.starts_with(text.link_prefix)
                && node_text.contains(text.link_contains)
                && node.bounds().is_some()
        })
        .min_by_key(|node| node.bounds().map_or(i64::MAX, |r| r.y0 as i64))
        .ok_or_else(|| anyhow!("路线视图里找不到可点的车次链接"))?;
    let bounds = link.bounds().context("车次链接没有矩形")?;
    client.click_node(Pos2::new(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    ))?;
    let tree = client.tree()?;
    tree.assert_text(text.run_plan)
        .context("打开车次详情后没有开行计划月历")?;
    // 桌面详情是面板（「关闭」），触摸详情是整页（「返回」）。
    if tree.find_text(text.close, false).is_none() {
        tree.assert_text(text.back)
            .context("打开车次详情后没有关闭 / 返回按钮")?;
    }
    client.screenshot(&out.join("04-detail.png"), 1.0)?;

    println!("smoke 通过，截图在 {}", out.display());
    Ok(())
}

fn printerr_response(response: &Response) {
    match response {
        Response::Info {
            label,
            egui_version,
        } => {
            println!(
                "label={:?} egui={egui_version}",
                label.as_deref().unwrap_or("")
            );
        }
        other => println!("{}", response_name(other)),
    }
}

fn main() {
    if let Err(err) = run() {
        eprintln!("inspect_client: {err:#}");
        std::process::exit(1);
    }
}
