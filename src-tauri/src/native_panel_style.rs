use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, Response, Sense, Stroke, Ui};


fn language_id() -> egui::Id {
    egui::Id::unique("native-panel-zh-CN")
}

pub(crate) fn set_chinese(ctx: &egui::Context, enabled: bool) {
    ctx.data_mut(|data| data.insert_temp(language_id(), enabled));
}

pub(crate) fn is_chinese(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(language_id()).unwrap_or_default())
}

pub(crate) fn translator(ctx: &egui::Context) -> fn(&str) -> &str {
    if is_chinese(ctx) { translate_chinese } else { |text| text }
}

pub(crate) fn tr<'a>(ctx: &egui::Context, text: &'a str) -> &'a str {
    translator(ctx)(text)
}

/// Interface text size taken from the Display settings font, offset by `delta` points.
pub(crate) fn text_size(ui: &Ui, delta: f32) -> f32 {
    let base = ui.style().text_styles.get(&egui::TextStyle::Body).map_or(13.0, |font| font.size);
    (base + delta).max(8.0)
}

fn translate_chinese(text: &str) -> &str {
    match text {
        "0 repeats until stopped" => "输入 0 将重复发送，直到手动停止",
        "All sessions" => "所有会话",
        "Ascending" => "升序",
        "Authentication" => "身份验证",
        "Auto" => "自动",
        "Automatic" => "自动",
        "Backspace" => "退格键",
        "Baud rate" => "波特率",
        "Browse saved commands" => "浏览已保存的命令",
        "Calculate Size" => "计算大小",
        "Calculating size…" => "正在计算大小…",
        "Cancel" => "取消",
        "Cancel edit" => "取消编辑",
        "Cancel transfer" => "取消传输",
        "Choose a port" => "选择串口",
        "Clear command" => "清空命令",
        "Close" => "关闭",
        "Collapse Sender" => "折叠命令发送器",
        "Color" => "颜色",
        "Command history" => "命令历史",
        "Command · Enter sends · Shift+Enter inserts a line" => "输入命令 · Enter 发送 · Shift+Enter 换行",
        "Connect" => "连接",
        "Continue editing" => "继续编辑",
        "Copy Path" | "Copy Paths" => "复制路径",
        "Copy Folder Path" => "复制文件夹路径",
        "Copy Name" | "Copy Names" => "复制名称",
        "Count" => "次数",
        "Create" => "创建",
        "Current session" => "当前会话",
        "Custom color" => "自定义颜色",
        "Data bits" => "数据位",
        "Default" => "默认",
        "Default shell" => "默认 Shell",
        "Delete" => "删除",
        "Delete (^?)" => "删除（^?）",
        "Delete Command" => "删除命令",
        "Delete Group" => "删除分组",
        "Delete Session" => "删除会话",
        "Delete group…" => "删除分组…",
        "Delete…" => "删除…",
        "Descending" => "降序",
        "Detected port" => "检测到的串口",
        "Direct connection" => "直接连接",
        "Directory path" => "目录路径",
        "Download {count} items" => "下载 {count} 个项目",
        "Download file or folder" => "下载文件或文件夹",
        "Download…" => "下载…",
        "Duplicate" => "复制会话",
        "Edit Group" => "编辑分组",
        "Edit Session" => "编辑会话",
        "Edit command" => "编辑命令",
        "Edit…" => "编辑…",
        "Encoding" => "编码",
        "Enter a locale name such as en_US.UTF-8 or C.UTF-8." => "区域设置必须是有效名称，例如 en_US.UTF-8 或 C.UTF-8。",
        "Enter a positive baud rate." => "请输入正整数波特率。",
        "Enter the host or serial port to connect" => "请输入要连接的主机或串口",
        "Even" => "偶校验",
        "Every" => "间隔",
        "Expand Sender" => "展开命令发送器",
        "FILER" => "文件管理器",
        "FTP connection" => "FTP 连接",
        "Filter commands" => "筛选命令",
        "Filter files" => "筛选文件",
        "Filter history" => "筛选历史记录",
        "Filter sessions" => "筛选会话",
        "Find" => "查找",
        "Find in Selection" => "在选区中查找",
        "Flow control" => "流控制",
        "file" => "文件",
        "files" => "文件",
        "folder" => "文件夹",
        "folders" => "文件夹",
        "Global" => "全局",
        "Group" => "分组",
        "Group name" => "分组名称",
        "Hardware" => "硬件",
        "Hex or palette name" => "十六进制颜色或调色板名称",
        "Host" => "主机",
        "Jump host" => "跳板主机",
        "Key passphrase" => "密钥口令",
        "Label (optional)" => "标签（可选）",
        "Load into composer" => "载入命令编辑器",
        "link" => "链接",
        "links" => "链接",
        "Loading…" => "正在加载…",
        "Local" => "本地",
        "Local Shell" => "本地 Shell",
        "Local shell" => "本地 Shell",
        "Locale (LANG)" => "区域设置 (LANG)",
        "MODIFIED" => "修改时间",
        "Missing group" => "分组不存在",
        "Missing profile" => "会话配置不存在",
        "Modified" => "修改时间",
        "More" => "更多",
        "Ending" => "行尾",
        "Targets" => "目标",
        "Type a command" => "输入命令",
        "Shift+Enter adds a line" => "Shift+Enter 换行",
        "Save and list under" => "保存并归类到",
        "Update and list under" => "更新并归类到",
        "Tag name (optional)" => "标签（可选）",
        "Session" => "会话",
        "Protocol" => "协议",
        "Identity and protocol" => "身份与协议",
        "Server and authentication" => "服务器和身份验证",
        "Command and directory" => "命令和工作目录",
        "Device and data format" => "设备和数据格式",
        "Remote shell" => "远程 Shell",
        "File transfer" => "文件传输",
        "Device port" => "设备端口",
        "No host yet" => "尚未填写主机",
        "Move to" => "移动到",
        "Move to Group" => "移动到分组",
        "Match Case" => "区分大小写",
        "Match Whole Word" => "全字匹配",
        "Enter to confirm · Esc to cancel" => "Enter 确认 · Esc 取消",
        "NAME" => "名称",
        "Name" => "名称",
        "Name is required, cannot be . or .., and cannot contain /, \\, or NUL." => "名称不能为空，不能是 . 或 ..，也不能包含 /、\\ 或 NUL。",
        "New" => "新建",
        "New File" => "新建文件",
        "New File…" => "新建文件…",
        "New Folder…" => "新建文件夹…",
        "New Folder" => "新建文件夹",
        "New Group" => "新建分组",
        "New Session" => "新建会话",
        "New command" => "新建命令",
        "New file" => "新建文件",
        "New folder" => "新建文件夹",
        "New group" => "新建分组",
        "New group…" => "新建分组…",
        "New session" => "新建会话",
        "New session…" => "新建会话…",
        "New subgroup…" => "新建子分组…",
        "Next match" => "下一个匹配项",
        "No directory is open" => "尚未打开文件夹",
        "No files match the filter" => "没有匹配的文件",
        "No group" => "未分组",
        "{section} (no group)" => "{section}（未分组）",
        "No groups yet" => "还没有分组",
        "No results" => "没有结果",
        "No saved commands" => "没有已保存的命令",
        "No saved commands for this session" => "此会话没有可用的已保存命令",
        "No selection" => "没有选区",
        "No sessions match the filter" => "没有匹配的会话",
        "None" => "无",
        "0 items" => "0 个项目",
        "Previous match" => "上一个匹配项",
        "Odd" => "奇校验",
        "Open" => "打开",
        "Open With" => "打开方式",
        "Open With…" => "打开方式…",
        "Other…" => "其他…",
        "Import OpenSSH Config…" => "导入 OpenSSH 配置…",
        "Parent folder" => "上级文件夹",
        "Parent group" => "上级分组",
        "Parity" => "校验位",
        "Password" => "密码",
        "Port" => "端口",
        "Port name" => "串口名称",
        "Private key file" => "私钥文件",
        "Public key" => "公钥",
        "Record session output" => "录制会话输出",
        "Recording folder" => "录制文件夹",
        "Refresh" => "刷新",
        "Refresh serial ports" => "刷新串口",
        "Remove this command from the Sender library?" => "要从命令库中删除此命令吗？",
        "Rename" => "重命名",
        "Rename Group…" => "重命名分组…",
        "Rename or move…" => "重命名或移动…",
        "Rename…" => "重命名…",
        "Repeat settings" => "重复发送设置",
        "Repeat…" => "重复发送…",
        "Run" => "运行",
        "SENDER" => "命令发送器",
        "SESSION" => "会话",
        "SFTP connection" => "SFTP 连接",
        "SIZE" => "大小",
        "SSH agent" => "SSH 代理",
        "SSH connection" => "SSH 连接",
        "Save" => "保存",
        "Save a command to add it here." => "保存命令后会显示在这里。",
        "selected" => "已选",
        "Send" => "发送",
        "Sender" => "命令发送器",
        "Sends per Run click" => "每次点击运行时发送的次数",
        "Serial" => "串口",
        "Serial connection" => "串口连接",
        "Session type" => "会话类型",
        "Shell command" => "Shell 命令",
        "Size" => "大小",
        "Software" => "软件",
        "Sort by" => "排序：",
        "Sort files" => "排序文件",
        "Start repeat" => "开始重复发送",
        "Stop" => "停止",
        "Stop bits" => "停止位",
        "Stop repeat" => "停止重复发送",
        "Stop sending" => "停止发送",
        "Telnet connection" => "Telnet 连接",
        "Terminal folder" => "终端当前目录",
        "Terminal options" => "终端选项",
        "This PC" => "此电脑",
        "This folder is empty" => "此文件夹为空。",
        "This removes its subgroups, sessions and saved commands." => "此操作会删除其子分组、会话和已保存的命令。",
        "This removes the saved profile, credentials and its saved commands." => "此操作会删除已保存的会话配置、凭据和命令。",
        "Transfer" => "传输",
        "Update" => "更新",
        "Upload files or folders" => "上传文件或文件夹",
        "Upload Files…" => "上传文件…",
        "Upload Folder…" => "上传文件夹…",
        "Use Regular Expression" => "使用正则表达式",
        "Username" => "用户名",
        "Working directory" => "工作目录",
        "blue" => "蓝色",
        "green" => "绿色",
        "orange" => "橙色",
        "pink" => "粉色",
        "purple" => "紫色",
        "red" => "红色",
        "teal" => "青色",
        "yellow" => "黄色",
        _ => text,
    }
}

pub(crate) const HEADER_HEIGHT: f32 = 36.0;
pub(crate) const ROW_HEIGHT: f32 = 26.0;

#[derive(Clone, Copy)]
pub(crate) enum Icon {
    Server,
    Send,
    Folder,
    FolderOpen,
    NewFolder,
    NewFile,
    Search,
    Plus,
    Refresh,
    Up,
    Down,
    Upload,
    Download,
    Sort,
    Trash,
    Check,
    Alert,
    Close,
    Edit,
    Clock,
    History,
    Target,
    Terminal,
    CircuitBoard,
    Info,
    RunCompact,
    DebugStop,
    Watch,
    CaseSensitive,
    WholeWord,
    Regex,
    ListSelection,
    Copy,
    Paste,
    ClearAll,
    ExternalLink,
    PieChart,
    Tag,
    Move,
    Plug,
}

pub(crate) fn title(ui: &mut Ui, icon: Icon, label: &str, badge: Option<&str>) {
    let (dark, light) = match icon {
        Icon::Server => (0x6ea8fe, 0x2563eb),
        Icon::Send => (0xff9f66, 0xc2410c),
        Icon::Folder => (0x59d6b2, 0x087f6b),
        _ => (0xff9f66, 0xc2410c),
    };
    let accent = color(if ui.visuals().dark_mode { dark } else { light });
    let font = FontId::proportional(text_size(ui, -2.0));
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), accent);
    let badge_font = FontId::proportional(text_size(ui, -3.0));
    let badge = badge.map(|text| {
        ui.painter().layout_no_wrap(text.to_owned(), badge_font, ui.visuals().weak_text_color())
    });
    let badge_width = badge.as_ref().map_or(0.0, |text| text.size().x + 18.0);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(38.0 + galley.size().x + badge_width, HEADER_HEIGHT), Sense::hover());
    let pill = Rect::from_center_size(rect.center(), egui::vec2(rect.width(), 24.0));
    ui.painter().rect_filled(pill, 8.0, accent.gamma_multiply(0.12));
    draw_icon(ui, egui::pos2(rect.left() + 16.0, rect.center().y), icon, accent);
    let label_width = galley.size().x;
    ui.painter().galley(egui::pos2(rect.left() + 30.0, rect.center().y - galley.size().y / 2.0), galley, accent);
    if let Some(badge) = badge {
        let text = ui.visuals().weak_text_color();
        let center = egui::pos2(rect.left() + 42.0 + label_width + badge.size().x / 2.0, rect.center().y);
        ui.painter().rect_filled(Rect::from_center_size(center, badge.size() + egui::vec2(12.0, 2.0)), 8.0, text.gamma_multiply(0.14));
        ui.painter().galley(center - badge.size() / 2.0, badge, text);
    }
}

pub(crate) fn action(ui: &mut Ui, icon: Icon, label: &str, enabled: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(24.0, 24.0), if enabled { Sense::click() } else { Sense::hover() });
    let mut foreground = ui.visuals().weak_text_color();
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(rect, 7.0, ui.visuals().widgets.hovered.weak_bg_fill);
        foreground = ui.visuals().text_color();
    } else if !enabled {
        foreground = foreground.gamma_multiply(0.5);
    }
    let badge_background = if enabled && (response.hovered() || response.has_focus()) { ui.visuals().widgets.hovered.weak_bg_fill } else { ui.visuals().panel_fill };
    draw_icon_scaled(ui, rect.center(), icon, foreground, 1.25, badge_background);
    response.on_hover_text(label)
}

pub(crate) fn row_background(ui: &Ui, response: &Response, rect: Rect, selected: bool) {
    let visuals = ui.visuals();
    if selected {
        ui.painter().rect_filled(rect, 6.0, visuals.selection.bg_fill);
    } else if response.hovered() {
        ui.painter().rect_filled(rect, 6.0, visuals.widgets.hovered.weak_bg_fill);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(rect, 6.0, visuals.selection.stroke, egui::StrokeKind::Inside);
    }
}

pub(crate) fn row_text(ui: &Ui, rect: Rect, text: &str, size: f32, color: Color32, right: bool) {
    if rect.width() <= 0.0 || !ui.is_rect_visible(rect) {
        return;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), FontId::proportional(size), color);
    job.wrap.max_width = rect.width();
    job.wrap.max_rows = 1;
    let galley = ui.painter().layout_job(job);
    let anchor = if right { rect.right_center() } else { rect.left_center() };
    let align = if right { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
    let pos = align.anchor_size(anchor, galley.size()).min;
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
}

pub(crate) fn empty(ui: &mut Ui, message: &str) {
    ui.add_space(8.0);
    ui.vertical_centered(|ui| { ui.weak(message); });
}

fn sized_button(ui: &mut Ui, label: &str, enabled: bool, fill: Color32, foreground: Color32, stroke: Color32) -> Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(text_size(ui, 0.0)), foreground);
    let size = egui::vec2((galley.size().x + 28.0).max(68.0), 30.0);
    let (rect, response) = ui.allocate_exact_size(size, if enabled { Sense::click() } else { Sense::hover() });
    let visuals = ui.visuals();
    let fill = if enabled { fill } else { visuals.faint_bg_color };
    ui.painter().rect_filled(rect, 5.0, fill);
    let edge = if enabled && response.hovered() { visuals.widgets.hovered.bg_stroke.color } else { stroke };
    ui.painter().rect_stroke(rect, 5.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    if response.has_focus() {
        ui.painter().rect_stroke(rect.expand(1.0), 6.0, visuals.selection.stroke, egui::StrokeKind::Outside);
    }
    let foreground = if enabled { foreground } else { visuals.weak_text_color() };
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, foreground);
    response
}

pub(crate) fn primary(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let colors = crate::native_theme::palette_for_context(ui.ctx());
    sized_button(ui, label, enabled, colors.primary_fill, colors.primary_text, colors.accent)
}

pub(crate) fn danger_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let colors = crate::native_theme::palette_for_context(ui.ctx());
    sized_button(ui, label, enabled, colors.danger_button_fill, colors.danger_button_text, colors.danger)
}

pub(crate) fn secondary_button(ui: &mut Ui, label: &str, enabled: bool) -> Response {
    let visuals = ui.visuals();
    sized_button(ui, label, enabled, visuals.widgets.inactive.weak_bg_fill, visuals.text_color(), visuals.widgets.inactive.bg_stroke.color)
}

/// Apply the shared dialog content rhythm used by native modal surfaces.
pub(crate) fn dialog_shell(ui: &mut Ui) {
    let spacing = ui.spacing_mut();
    spacing.item_spacing = egui::vec2(8.0, 10.0);
    spacing.interact_size.y = 30.0;
}

/// A right-aligned footer row that keeps the height of its contents.
///
/// A bare `ui.with_layout(right_to_left(Align::Center))` in a top-down UI stretches to the
/// whole remaining height; inside an auto-sized modal that height feeds back into the modal's
/// size and the dialog grows every frame. The surrounding `ui.horizontal` bounds the child to
/// the interaction height, so the row stays as tall as its buttons.
pub(crate) fn footer_row<R>(ui: &mut Ui, add_contents: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add_contents)).inner
}

/// A small bordered text button for the Sender's one-row quick bar.
pub(crate) fn quick_button(ui: &mut Ui, label: &str, primary: bool, enabled: bool) -> Response {
    let accent = color(if ui.visuals().dark_mode { 0xff9f66 } else { 0xc2410c });
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(text_size(ui, -2.0)), Color32::PLACEHOLDER);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(galley.size().x + 14.0, 26.0),
        if enabled { Sense::click() } else { Sense::hover() });
    let visuals = ui.visuals();
    let mut foreground = if primary { accent } else { visuals.weak_text_color() };
    let stroke = if primary { accent.gamma_multiply(0.4) } else { visuals.widgets.inactive.bg_stroke.color };
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 6.0, visuals.widgets.hovered.weak_bg_fill);
        if !primary { foreground = visuals.text_color(); }
    }
    if !enabled { foreground = foreground.gamma_multiply(0.5); }
    let stroke = if enabled { stroke } else { stroke.gamma_multiply(0.5) };
    ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, foreground);
    response
}

/// A 26x26 bordered icon button for the Sender's one-row quick bar.
pub(crate) fn quick_icon(ui: &mut Ui, icon: Icon, label: &str, enabled: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(26.0, 26.0),
        if enabled { Sense::click() } else { Sense::hover() });
    let visuals = ui.visuals();
    let stroke = visuals.widgets.inactive.bg_stroke.color;
    if enabled && response.hovered() {
        ui.painter().rect_filled(rect, 6.0, visuals.widgets.hovered.weak_bg_fill);
    }
    if !enabled { ui.painter().rect_filled(rect, 6.0, visuals.faint_bg_color); }
    ui.painter().rect_stroke(rect, 6.0, egui::Stroke::new(1.0, stroke), egui::StrokeKind::Inside);
    draw_icon(ui, rect.center(), icon, visuals.weak_text_color());
    response.on_hover_text(label)
}

/// A select-style toggle: filled pill with the current choice and a thin chevron.
pub(crate) fn select_toggle(ui: &mut Ui, label: &str, max_width: f32) -> Response {
    let galley = ui.painter().layout_no_wrap(label.to_owned(), FontId::proportional(text_size(ui, -2.0)), Color32::PLACEHOLDER);
    let width = (galley.size().x + 38.0).clamp(96.0, max_width);
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, 26.0), Sense::click());
    let visuals = ui.visuals();
    let fill = if response.hovered() { visuals.widgets.hovered.weak_bg_fill } else { visuals.widgets.inactive.weak_bg_fill };
    ui.painter().rect_filled(rect, 6.0, fill);
    ui.painter().galley(egui::pos2(rect.left() + 9.0, rect.center().y - galley.size().y / 2.0), galley,
        visuals.weak_text_color());
    let (x, y) = (rect.right() - 11.0, rect.center().y);
    ui.painter().add(egui::Shape::line(
        vec![egui::pos2(x - 4.5, y - 1.8), egui::pos2(x, y + 2.4), egui::pos2(x + 4.5, y - 1.8)],
        egui::Stroke::new(1.2, visuals.weak_text_color())));
    response
}

pub(crate) fn confirm(ctx: &egui::Context, id: &'static str, title: &str, target: &str, description: &str) -> Option<bool> {
    let modal = egui::Modal::new(egui::Id::unique(id)).show(ctx, |ui| {
        dialog_shell(ui);
        let viewport = ctx.content_rect();
        ui.set_width((viewport.width() - 40.0).clamp(160.0, 460.0));
        ui.set_max_height(viewport.height() * 0.86);
        ui.heading(title);
        ui.add_space(10.0);
        egui::ScrollArea::vertical()
            .max_height(viewport.height() * 0.58)
            .show(ui, |ui| {
                ui.add(egui::Label::new(egui::RichText::new(target).strong()).wrap());
                ui.add_space(6.0);
                ui.add(egui::Label::new(description).wrap());
            });
        ui.add_space(16.0);
        footer_row(ui, |ui| {
            let delete = danger_button(ui, tr(ctx, "Delete"), true);
            ui.add_space(2.0);
            let cancel = secondary_button(ui, tr(ctx, "Cancel"), true);
            if !delete.has_focus() && !cancel.has_focus() {
                cancel.request_focus();
            }
            let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
            if delete.clicked() || (enter && delete.has_focus()) {
                Some(true)
            } else if cancel.clicked() || (enter && cancel.has_focus()) {
                Some(false)
            } else {
                None
            }
        }).inner
    });
    modal.inner.or_else(|| modal.should_close().then_some(false))
}

pub(crate) fn color(rgb: u32) -> Color32 {
    Color32::from_rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
}

pub(crate) fn hex_color(text: &str) -> Option<Color32> {
    let hex = text.strip_prefix('#')?;
    (hex.len() == 6).then(|| u32::from_str_radix(hex, 16).ok()).flatten().map(color)
}

pub(crate) fn draw_icon(ui: &Ui, center: Pos2, icon: Icon, color: Color32) {
    draw_icon_scaled(ui, center, icon, color, 1.0, ui.visuals().panel_fill);
}

fn draw_icon_scaled(ui: &Ui, center: Pos2, icon: Icon, color: Color32, scale: f32, badge_background: Color32) {
    let painter = ui.painter();
    let scale = if matches!(icon, Icon::Upload | Icon::Download) { 1.0 } else { scale };
    let p = |x, y| center + egui::vec2(x * scale, y * scale);
    let stroke = Stroke::new(1.0, color);
    let badge_cutout = Stroke::new(1.0, badge_background);
    let line = |a: (f32, f32), b: (f32, f32)| painter.line_segment([p(a.0, a.1), p(b.0, b.1)], stroke);
    let cutout_line = |a: (f32, f32), b: (f32, f32)| painter.line_segment([p(a.0, a.1), p(b.0, b.1)], badge_cutout);
    let path = |points: &[(f32, f32)]| painter.line(points.iter().map(|&(x, y)| p(x, y)).collect(), stroke);
    let cutout_path = |points: &[(f32, f32)]| painter.line(points.iter().map(|&(x, y)| p(x, y)).collect(), badge_cutout);
    let frame = |a: (f32, f32), b: (f32, f32)| painter.rect_stroke(Rect::from_min_max(p(a.0, a.1), p(b.0, b.1)), 1.0 * scale, stroke, egui::StrokeKind::Inside);
    match icon {
        Icon::Server => {
            frame((-6.0, -6.0), (6.0, -1.0));
            frame((-6.0, 1.0), (6.0, 6.0));
            painter.circle_filled(p(-3.5, -3.5), 0.7, color);
            painter.circle_filled(p(-3.5, 3.5), 0.7, color);
        }
        Icon::Send => {
            path(&[(-6.5, -6.5), (6.5, 0.0), (-6.5, 6.5), (-4.5, 0.0), (-6.5, -6.5)]);
            line((-4.5, 0.0), (1.5, 0.0));
        }
        Icon::Folder | Icon::NewFolder => {
            path(&[(-6.0, 5.0), (-6.0, -5.0), (-2.0, -5.0), (0.0, -3.0), (6.0, -3.0), (6.0, 5.0), (-6.0, 5.0)]);
            if matches!(icon, Icon::NewFolder) {
                painter.circle_filled(p(3.5, 3.5), 3.6 * scale, color);
                cutout_line((2.0, 3.5), (5.0, 3.5));
                cutout_line((3.5, 2.0), (3.5, 5.0));
            }
        }
        Icon::NewFile => {
            path(&[(-5.0, 6.0), (-5.0, -6.0), (1.0, -6.0), (2.0, -5.0), (2.0, -2.0), (5.0, -2.0), (5.0, 0.0)]);
            path(&[(1.0, -6.0), (1.0, -2.0), (5.0, -2.0)]);
            path(&[(-5.0, 6.0), (-1.0, 6.0)]);
            painter.circle_filled(p(3.5, 3.5), 3.6 * scale, color);
            cutout_line((2.0, 3.5), (5.0, 3.5));
            cutout_line((3.5, 2.0), (3.5, 5.0));
        }
        Icon::Search => {
            painter.circle_stroke(p(-1.5, -1.5), 3.8 * scale, stroke);
            line((1.3, 1.3), (5.5, 5.5));
        }
        Icon::Plus => {
            line((-5.0, 0.0), (5.0, 0.0));
            line((0.0, -5.0), (0.0, 5.0));
        }
        Icon::Refresh | Icon::History => {
            let arc = |start: f32, end: f32| {
                (0..=10).map(|step| {
                    let angle = start + (end - start) * step as f32 / 10.0;
                    (5.0 * angle.cos(), 5.0 * angle.sin())
                }).collect::<Vec<_>>()
            };
            path(&arc(std::f32::consts::PI, 5.6));
            path(&arc(0.5, std::f32::consts::PI));
            path(&[(2.0, -3.0), (5.0, -3.0), (5.0, -5.5)]);
            if matches!(icon, Icon::History) {
                path(&[(0.0, -3.0), (0.0, 0.0), (2.5, 1.0)]);
            }
        }
        Icon::Up | Icon::Down => {
            let y = if matches!(icon, Icon::Up) { -1.0 } else { 1.0 };
            line((0.0, -5.5), (0.0, 5.5));
            path(&[(-4.0, 1.5 * y), (0.0, 5.5 * y), (4.0, 1.5 * y)]);
        }
        Icon::Upload | Icon::Download => {
            // Codicons combine a cloud outline with an arrow badge at the lower right.
            path(&[(4.0, -1.7), (2.8, -1.7), (2.0, -3.6), (0.1, -4.8), (-2.0, -4.2), (-3.0, -2.2), (-3.0, -1.2), (-5.0, -1.0), (-6.7, 0.5), (-6.7, 2.7), (-5.4, 4.3), (-3.5, 5.0), (-1.0, 5.0)]);
            painter.circle_filled(p(3.5, 3.5), 4.5, color);
            if matches!(icon, Icon::Upload) {
                cutout_line((3.5, 5.6), (3.5, 1.4));
                cutout_path(&[(1.8, 3.1), (3.5, 1.4), (5.2, 3.1)]);
            } else {
                cutout_line((3.5, 1.4), (3.5, 5.6));
                cutout_path(&[(1.8, 3.9), (3.5, 5.6), (5.2, 3.9)]);
            }
        }
        Icon::Sort => {
            line((-4.0, -6.5), (-4.0, 5.5));
            path(&[(-6.2, 3.5), (-4.0, 5.8), (-1.8, 3.5)]);
            frame((-2.0, -6.0), (7.0, 1.0));
            frame((-3.0, -2.0), (4.0, 5.0));
            painter.circle_filled(p(1.0, -3.5), 0.55 * scale, color);
            painter.circle_filled(p(-2.0, 1.5), 0.55 * scale, color);
        }
        Icon::Trash => {
            line((-6.0, -4.0), (6.0, -4.0));
            path(&[(-4.5, -4.0), (-3.5, 6.0), (3.5, 6.0), (4.5, -4.0)]);
            path(&[(-2.0, -4.0), (-2.0, -6.0), (2.0, -6.0), (2.0, -4.0)]);
            line((-1.5, -1.5), (-1.5, 3.5));
            line((1.5, -1.5), (1.5, 3.5));
        }
        Icon::Check => {
            painter.line(vec![p(-5.0, 0.0), p(-1.5, 3.5), p(5.5, -3.5)], Stroke::new(1.8 * scale, color));
        }
        Icon::Alert => {
            let stroke = Stroke::new(1.8 * scale, color);
            painter.line_segment([p(-4.0, -4.0), p(4.0, 4.0)], stroke);
            painter.line_segment([p(-4.0, 4.0), p(4.0, -4.0)], stroke);
        }
        Icon::Close => {
            line((-4.5, -4.5), (4.5, 4.5));
            line((4.5, -4.5), (-4.5, 4.5));
        }
        Icon::Edit => {
            path(&[(-5.0, 5.0), (-4.0, 1.0), (3.0, -6.0), (6.0, -3.0), (-1.0, 4.0), (-5.0, 5.0)]);
            line((1.0, -4.0), (4.0, -1.0));
        }
        Icon::Clock => {
            painter.circle_stroke(center, 5.6, stroke);
            path(&[(0.0, -3.4), (0.0, 0.5), (2.7, 1.6)]);
        }
        Icon::Terminal => {
            frame((-6.0, -5.0), (6.0, 5.0));
            path(&[(-3.5, -2.5), (-1.0, 0.0), (-3.5, 2.5)]);
            line((0.5, 2.5), (3.5, 2.5));
        }
        Icon::CircuitBoard => {
            frame((-4.0, -4.0), (4.0, 4.0));
            frame((-1.5, -1.5), (1.5, 1.5));
            path(&[(-4.0, -2.0), (-6.0, -2.0), (-6.0, -5.5), (-3.5, -5.5)]);
            path(&[(4.0, 2.0), (6.0, 2.0), (6.0, 5.5), (3.5, 5.5)]);
            line((-1.5, -1.5), (-3.5, -3.5));
            line((1.5, 1.5), (3.5, 3.5));
            painter.circle_filled(p(-3.5, -5.5), 0.8 * scale, color);
            painter.circle_filled(p(3.5, 5.5), 0.8 * scale, color);
        }
        Icon::Info => {
            painter.circle_stroke(center, 5.8 * scale, stroke);
            painter.circle_filled(p(0.0, -2.5), 0.75 * scale, color);
            line((0.0, 0.0), (0.0, 3.5));
        }
        Icon::FolderOpen => {
            path(&[(-6.0, -4.5), (-6.0, 4.0), (-4.5, 5.0), (4.5, 5.0), (6.0, -1.0), (-1.0, -1.0), (-2.0, -3.0), (-6.0, -3.0)]);
            path(&[(-6.0, -1.5), (-2.0, -1.5), (-0.5, -3.0), (6.0, -3.0)]);
        }
        Icon::RunCompact => {
            path(&[(-3.0, -4.5), (4.5, 0.0), (-3.0, 4.5), (-3.0, -4.5)]);
        }
        Icon::DebugStop => {
            painter.rect_filled(Rect::from_min_max(p(-4.5, -4.5), p(4.5, 4.5)), 0.5 * scale, color);
        }
        Icon::Watch => {
            path(&[(-6.0, 0.0), (-3.5, -3.0), (0.0, -4.0), (3.5, -3.0), (6.0, 0.0), (3.5, 3.0), (0.0, 4.0), (-3.5, 3.0), (-6.0, 0.0)]);
            painter.circle_filled(center, 1.7 * scale, color);
        }
        Icon::CaseSensitive => {
            path(&[(-6.0, 4.5), (-2.5, -4.5), (1.0, 4.5)]);
            line((-4.8, 1.5), (-0.2, 1.5));
            path(&[(1.5, -0.5), (3.0, -1.5), (5.0, -0.5), (5.0, 4.0)]);
            path(&[(5.0, 1.5), (2.8, 1.5), (1.8, 2.3), (2.2, 3.8), (5.0, 3.8)]);
        }
        Icon::WholeWord => {
            line((-5.5, -4.5), (-5.5, 4.5));
            line((-5.5, -4.5), (-3.5, -4.5));
            line((-5.5, 4.5), (-3.5, 4.5));
            line((5.5, -4.5), (5.5, 4.5));
            line((5.5, -4.5), (3.5, -4.5));
            line((5.5, 4.5), (3.5, 4.5));
            path(&[(-3.5, 2.5), (-1.5, -2.5), (0.5, 2.5)]);
            line((-2.8, 0.8), (-0.2, 0.8));
            path(&[(1.5, 0.0), (2.5, -0.8), (4.0, 0.0), (4.0, 2.5)]);
            line((2.0, 1.0), (4.0, 1.0));
        }
        Icon::Regex => {
            line((-4.0, -5.0), (-4.0, 5.0));
            line((-5.5, -2.0), (-2.5, 1.0));
            line((-2.5, -2.0), (-5.5, 1.0));
            path(&[(0.5, -4.5), (2.0, -5.5), (5.5, -4.5), (5.5, -1.5), (2.0, -0.5), (0.5, -1.5), (0.5, -4.5)]);
            line((0.5, 2.0), (5.5, 2.0));
            line((0.5, 4.5), (5.5, 4.5));
        }
        Icon::ListSelection => {
            path(&[(-6.0, -4.0), (-4.5, -2.5), (-2.0, -5.0)]);
            line((0.0, -4.0), (6.0, -4.0));
            frame((-6.0, -0.5), (-3.0, 2.5));
            line((0.0, 1.0), (6.0, 1.0));
            frame((-6.0, 4.0), (-3.0, 7.0));
            line((0.0, 5.5), (6.0, 5.5));
        }
        Icon::Copy => {
            frame((-2.0, -5.5), (5.0, 3.5));
            path(&[(-2.0, -2.0), (-5.0, -2.0), (-5.0, 5.5), (2.5, 5.5), (2.5, 3.5)]);
        }
        Icon::Paste => {
            path(&[(-4.5, -3.5), (-5.5, -3.5), (-5.5, 5.5), (5.5, 5.5), (5.5, -3.5), (4.5, -3.5)]);
            path(&[(-2.0, -4.5), (-2.0, -5.5), (2.0, -5.5), (2.0, -4.5), (3.5, -4.5), (3.5, -2.0), (-3.5, -2.0), (-3.5, -4.5), (-2.0, -4.5)]);
            line((-2.5, 1.0), (2.5, 1.0));
            line((-2.5, 3.0), (2.5, 3.0));
        }
        Icon::ClearAll => {
            line((-5.5, -4.0), (3.5, -4.0));
            line((-5.5, -1.0), (3.5, -1.0));
            line((-5.5, 2.0), (1.0, 2.0));
            line((2.0, 1.5), (5.5, 5.0));
            line((5.5, 1.5), (2.0, 5.0));
        }
        Icon::ExternalLink => {
            path(&[(-5.5, 0.0), (-5.5, 5.5), (1.0, 5.5), (1.0, 3.5)]);
            line((-5.0, 5.0), (1.0, -1.0));
            path(&[(0.0, -5.5), (5.5, -5.5), (5.5, 0.0)]);
            line((5.5, -5.5), (0.5, -0.5));
        }
        Icon::PieChart => {
            painter.circle_stroke(center, 5.5 * scale, stroke);
            path(&[(0.0, 0.0), (0.0, -5.5)]);
            path(&[(0.0, 0.0), (5.5, 0.0)]);
        }
        Icon::Tag => {
            path(&[(-5.5, -2.5), (-1.5, -5.5), (5.5, -5.5), (5.5, 5.5), (-1.5, 5.5), (-5.5, 2.5), (-5.5, -2.5)]);
            painter.circle_filled(p(2.5, -2.0), 0.9 * scale, color);
        }
        Icon::Move => {
            line((0.0, -5.5), (0.0, 5.5));
            line((-5.5, 0.0), (5.5, 0.0));
            path(&[(-2.0, -3.5), (0.0, -5.5), (2.0, -3.5)]);
            path(&[(-2.0, 3.5), (0.0, 5.5), (2.0, 3.5)]);
            path(&[(-3.5, -2.0), (-5.5, 0.0), (-3.5, 2.0)]);
            path(&[(3.5, -2.0), (5.5, 0.0), (3.5, 2.0)]);
        }
        Icon::Plug => {
            path(&[(-3.5, -2.0), (-3.5, 1.5), (-2.0, 3.5), (2.0, 3.5), (3.5, 1.5), (3.5, -2.0), (-3.5, -2.0)]);
            line((-2.0, -5.5), (-2.0, -2.0));
            line((2.0, -5.5), (2.0, -2.0));
            line((0.0, 3.5), (0.0, 5.5));
        }
        Icon::Target => {
            painter.circle_stroke(center, 6.5, Stroke::new(1.0, color));
            painter.circle_stroke(center, 3.5, Stroke::new(1.0, color));
            painter.circle_filled(center, 1.0, color);
        }
    }
}
