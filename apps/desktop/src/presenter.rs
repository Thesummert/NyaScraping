use crate::{
    acquisition::{sampling_interval_micros, Acquisition, MemorySource, CAPACITY},
    firmware_browser::FirmwareBrowser,
    watch_list::WatchList,
    waveform_view::{self, COLORS, PLOT_WIDTH},
    AppWindow, BreakpointRow, FirmwareTreeRow, FrameRow, PackRow, SourceBreakpoint, SourceTab,
    TargetRow, ToolRow, WatchRow, WaveformPath, WaveformRow, WirelessDeviceRow,
};
use nya_application::Event;
use nya_domain::{
    firmware::FirmwareImage, DebugSnapshot, DebugTarget, Document, EvaluatedWatch, SessionState,
    TargetCatalog, ToolKind, ToolState, WatchRequest, WatchValue,
};
use slint::{Model, ModelRc, VecModel};
use std::{
    collections::HashMap,
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

fn apply_wireless_devices(
    ui: &AppWindow,
    devices: Vec<nya_domain::WirelessDevice>,
    selected: Option<String>,
    message: String,
) {
    let change_selection = selected.is_some();
    let mut id = selected.unwrap_or_else(|| ui.get_wireless_device_id().to_string());
    if id.is_empty() {
        id = devices
            .first()
            .map(|device| device.id.clone())
            .unwrap_or_default();
    }
    if let Some(device) = devices.iter().find(|device| device.id == id) {
        if change_selection || ui.get_wireless_endpoint().is_empty() {
            ui.set_wireless_endpoint(device.endpoint.as_str().into());
        }
    }
    let labels: Vec<slint::SharedString> = devices
        .iter()
        .map(|device| {
            format!(
                "{} · {}",
                device.name,
                device.id.chars().take(12).collect::<String>()
            )
            .into()
        })
        .collect();
    let rows: Vec<_> = devices
        .into_iter()
        .map(|device| WirelessDeviceRow {
            id: device.id.into(),
            name: device.name.into(),
            endpoint: device.endpoint.into(),
        })
        .collect();
    ui.set_wireless_devices(ModelRc::new(VecModel::from(rows)));
    ui.set_wireless_device_labels(ModelRc::new(VecModel::from(labels)));
    ui.set_wireless_device_id(id.into());
    let selected = ui
        .get_wireless_devices()
        .iter()
        .position(|device| device.id == ui.get_wireless_device_id());
    ui.set_wireless_device_index(selected.map(|i| i as i32).unwrap_or(-1));
    ui.set_wireless_message(message.as_str().into());
    ui.set_status(message.into());
}

const PLOT_INTERVAL: Duration = Duration::from_nanos(16_666_667);

fn plot_due(last: Option<Instant>, now: Instant, force: bool) -> bool {
    force || last.is_none_or(|last| now.duration_since(last) >= PLOT_INTERVAL)
}

fn update_ticks(
    model: ModelRc<slint::SharedString>,
    ticks: Vec<slint::SharedString>,
) -> Option<ModelRc<slint::SharedString>> {
    if model.iter().eq(ticks.iter().cloned()) {
        None
    } else {
        Some(ModelRc::from(Rc::new(VecModel::from(ticks))))
    }
}

fn watch_display_value<'a>(
    halted: bool,
    runtime: Option<&'a WatchValue>,
    sampled: Option<&'a str>,
) -> &'a str {
    (if halted {
        runtime
            .filter(|value| value.error.is_none())
            .map(|value| value.display_value.as_str())
    } else {
        None
    })
    .or(sampled)
    .or_else(|| runtime.map(|value| value.display_value.as_str()))
    .unwrap_or("—")
}

pub fn update_watch_widths(ui: &AppWindow) {
    // Match the file tree's conservative allowance for ASCII and wide glyphs.
    let text_width = |text: &str| {
        text.chars().fold(0i32, |width, ch| {
            width.saturating_add(if ch.is_ascii() { 10 } else { 16 })
        })
    };
    let (mut name, mut type_name, mut value) = (72, 76, 68);
    for row in ui.get_watches().iter() {
        name = name.max(
            text_width(&row.expression)
                .saturating_add(row.depth.max(0).saturating_mul(12))
                .saturating_add(24),
        );
        type_name = type_name.max(text_width(&row.type_name).saturating_add(8));
        value = value.max(text_width(&row.value).saturating_add(8));
    }
    // A changing number of digits must not resize the entire list every frame.
    if ui.get_acquisition_active() {
        value = value.max(ui.get_watch_value_width());
    }
    if ui.get_watch_name_override() == 0 {
        ui.set_watch_name_width(name);
    }
    if ui.get_watch_type_override() == 0 {
        ui.set_watch_type_width(type_name);
    }
    if ui.get_watch_value_override() == 0 {
        ui.set_watch_value_width(value);
    }
    if ui.get_watch_waveform_override() == 0 {
        ui.set_watch_waveform_width(40);
    }
}

#[derive(Default)]
pub struct Presenter {
    browser: Option<FirmwareBrowser>,
    source_documents: Vec<Document>,
    source_selected: Option<usize>,
    breakpoints: Vec<nya_domain::Breakpoint>,
    execution_position: Option<(std::path::PathBuf, u32)>,
    executable_lines: HashMap<std::path::PathBuf, Vec<u32>>,
    mapped_lines: HashMap<std::path::PathBuf, Vec<u32>>,
    recorded_paths: HashMap<std::path::PathBuf, Option<std::path::PathBuf>>,
    pub source_paths: Arc<Mutex<crate::source_paths::SourcePaths>>,
    watches: WatchList,
    pub acquisition: Arc<Acquisition>,
    last_sequence: Option<u64>,
    last_plot_sequence: Option<u64>,
    last_plot_at: Option<Instant>,
    plot_renderer: waveform_view::PlotRenderer,
    watch_revision: u64,
    sample_count: u64,
    chart_assignments: HashMap<usize, usize>,
    waveform_window_seconds: Option<f64>,
    waveform_y_zoom: Option<f64>,
    values: HashMap<String, EvaluatedWatch>,
    targets: Vec<DebugTarget>,
    probes: Vec<DebugTarget>,
}

/// Plain Rust data prepared on the worker, before entering the Slint event loop.
pub enum PreparedEvent {
    Internal,
    WirelessAcquisitionStarted(u64),
    WirelessAcquisitionStopped(u64, String),
    Wireless(Vec<nya_domain::WirelessDevice>, Option<String>, String),
    Tools(ToolState, String),
    Targets(TargetCatalog),
    Debug(DebugSnapshot, bool),
    Source(Document),
    Firmware(Box<FirmwareView>),
    Failed(String),
}

pub struct FirmwareView {
    title: String,
    metadata: String,
    report: String,
    details: String,
    status: String,
    reloaded: bool,
    pub(crate) browser: FirmwareBrowser,
    executable_lines: HashMap<std::path::PathBuf, Vec<u32>>,
}

fn executable_lines(
    info: &nya_domain::firmware::FirmwareDebugInfo,
) -> HashMap<std::path::PathBuf, Vec<u32>> {
    let mut result: HashMap<std::path::PathBuf, Vec<u32>> = HashMap::new();
    // Resolve each source path once, rather than once for every executable line.
    let paths: Vec<_> = info
        .files
        .iter()
        .map(|file| Presenter::source_key(std::path::Path::new(&file.path)))
        .collect();
    for location in &info.executable_lines {
        if let (Some(file), Some(line)) = (
            paths.get(location.file),
            location.line.and_then(|n| u32::try_from(n).ok()),
        ) {
            result.entry(file.clone()).or_default().push(line);
        }
    }
    for lines in result.values_mut() {
        lines.sort_unstable();
        lines.dedup();
    }
    result
}

impl From<Event> for PreparedEvent {
    fn from(event: Event) -> Self {
        match event {
            Event::WirelessAcquisitionStarted(generation) => Self::WirelessAcquisitionStarted(generation),
            Event::WirelessAcquisitionStopped { generation, message } => Self::WirelessAcquisitionStopped(generation, message),
            Event::WirelessDevicesUpdated { devices, selected_id, message } => Self::Wireless(devices, selected_id, message),
            Event::MemoryRead => Self::Internal,
            Event::ToolsUpdated { state, message } => Self::Tools(state, message),
            Event::TargetsUpdated(catalog) => Self::Targets(catalog),
            Event::DebugUpdated { snapshot, completes_command } => Self::Debug(snapshot, completes_command),
            Event::SourceOpened(document) => Self::Source(document),
            Event::Failed(error) => Self::Failed(error),
            Event::FirmwareOpened(ref image) | Event::FirmwareReloaded(ref image) => Self::Firmware(Box::new(FirmwareView {
                title: image.path.display().to_string(),
                metadata: format!(
                    "{} · {} · {} 位 · {} · {} · 入口 0x{:X} · {} bytes",
                    image.format, image.architecture, image.address_bits,
                    if image.little_endian { "小端" } else { "大端" },
                    image.kind, image.entry, image.file_size,
                ),
                report: firmware_report(image),
                details: format!(
                    "{} 个源文件，{} 个函数条目，{} 个变量/参数。\n\n点击目录或文件旁的箭头展开；双击文件打开源码，双击变量添加监视。函数默认隐藏，可通过开关显示。\n\n{}",
                    image.debug.files.len(), image.debug.functions.len(), image.debug.variables.len(), image.debug.warnings.join("\n"),
                ),
                status: format!(
                    "解析完成：{} 个源文件，{} 个函数，{} 个变量/参数{}",
                    image.debug.files.len(), image.debug.functions.len(), image.debug.variables.len(),
                    if image.debug.warnings.is_empty() { "" } else { "（存在调试信息提示，见详情）" },
                ),
                reloaded: matches!(event, Event::FirmwareReloaded(_)),
                browser: FirmwareBrowser::new(&image.debug, image.little_endian, image.kind == "Executable"),
                executable_lines: executable_lines(&image.debug),
            })),
        }
    }
}

impl Presenter {
    fn source_key(path: &std::path::Path) -> std::path::PathBuf {
        std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
    }

    fn mapped_source(&self, path: &str) -> std::path::PathBuf {
        let paths = self.source_paths.lock().expect("source paths lock");
        Self::source_key(&paths.resolve(path))
    }

    pub fn set_source_paths(&mut self, ui: &AppWindow) {
        let changed = {
            let paths = crate::source_paths::SourcePaths::from_ui(ui);
            let mut current = self.source_paths.lock().expect("source paths lock");
            let changed = current.directory != paths.directory
                || current.recorded_prefix != paths.recorded_prefix;
            *current = paths;
            changed
        };
        if changed {
            self.execution_position = None;
        }
        self.mapped_lines.clear();
        self.recorded_paths.clear();
        for (recorded, lines) in &self.executable_lines {
            let mapped = self.mapped_source(&recorded.to_string_lossy());
            self.mapped_lines
                .entry(mapped.clone())
                .or_default()
                .extend(lines);
            self.recorded_paths
                .entry(mapped)
                .and_modify(|entry| *entry = None)
                .or_insert_with(|| Some(recorded.clone()));
        }
        self.sync_executable_lines(ui);
        self.sync_source_breakpoints(ui);
        self.sync_execution_line(ui);
    }

    fn open_source_document(&mut self, ui: &AppWindow, document: Document) {
        let key = Self::source_key(&document.path);
        let index = self
            .source_documents
            .iter()
            .position(|item| Self::source_key(&item.path) == key)
            .unwrap_or(self.source_documents.len());
        if index == self.source_documents.len() {
            self.source_documents.push(document);
        } else {
            self.source_documents[index] = document;
        }
        self.source_selected = Some(index);
        self.sync_source_tabs(ui);
    }

    pub fn activate_source_path(&mut self, ui: &AppWindow, path: &str) -> bool {
        let key = Self::source_key(std::path::Path::new(path));
        if let Some(index) = self
            .source_documents
            .iter()
            .position(|item| Self::source_key(&item.path) == key)
        {
            self.source_selected = Some(index);
            self.sync_source_tabs(ui);
            true
        } else {
            false
        }
    }

    pub fn select_source_tab(&mut self, ui: &AppWindow, index: i32) {
        if let Ok(index) = usize::try_from(index) {
            if index < self.source_documents.len() {
                self.source_selected = Some(index);
                self.sync_source_tabs(ui);
            }
        }
    }

    pub fn close_source_tab(&mut self, ui: &AppWindow, index: i32) {
        let Ok(index) = usize::try_from(index) else {
            return;
        };
        if index >= self.source_documents.len() {
            return;
        }
        self.source_documents.remove(index);
        self.source_selected = self.source_selected.and_then(|selected| {
            if self.source_documents.is_empty() {
                None
            } else if selected == index {
                Some(index.min(self.source_documents.len() - 1))
            } else if selected > index {
                Some(selected - 1)
            } else {
                Some(selected)
            }
        });
        self.sync_source_tabs(ui);
    }

    pub fn clear_source_tabs(&mut self, ui: &AppWindow) {
        self.source_documents.clear();
        self.source_selected = None;
        self.sync_source_tabs(ui);
    }

    fn sync_source_tabs(&self, ui: &AppWindow) {
        let tabs: Vec<_> = self
            .source_documents
            .iter()
            .map(|document| SourceTab {
                name: document
                    .path
                    .file_name()
                    .unwrap_or(document.path.as_os_str())
                    .to_string_lossy()
                    .as_ref()
                    .into(),
                path: document.path.to_string_lossy().as_ref().into(),
            })
            .collect();
        ui.set_source_tabs(ModelRc::from(Rc::new(VecModel::from(tabs))));
        ui.set_source_selected_tab(self.source_selected.map_or(-1, |index| index as i32));
        if let Some(document) = self
            .source_selected
            .and_then(|index| self.source_documents.get(index))
        {
            let path = document.path.to_string_lossy();
            ui.set_source_path(path.as_ref().into());
            ui.set_source_title(path.as_ref().into());
            ui.set_source_text(document.text.as_str().into());
            ui.set_source_line_count(
                document.text.split('\n').count().min(i32::MAX as usize) as i32
            );
            ui.set_source_meta(
                format!(
                    "{}  ·  {:?}{}",
                    document.encoding,
                    document.line_ending,
                    if document.mixed_endings {
                        "  ·  混合换行"
                    } else {
                        ""
                    }
                )
                .into(),
            );
        } else {
            ui.set_source_path("".into());
            ui.set_source_title("尚未打开文件".into());
            ui.set_source_meta("".into());
            ui.set_source_text("打开一个源码文件以开始浏览。".into());
            ui.set_source_line_count(0);
        }
        self.sync_source_breakpoints(ui);
        self.sync_execution_line(ui);
        self.sync_executable_lines(ui);
        ui.invoke_highlight_source();
    }

    fn sync_execution_line(&self, ui: &AppWindow) {
        let line = self
            .execution_position
            .as_ref()
            .and_then(|(path, line)| {
                let document = self.source_documents.get(self.source_selected?)?;
                (Self::source_key(&document.path) == self.mapped_source(&path.to_string_lossy()))
                    .then_some(*line)
            })
            .unwrap_or(0);
        ui.set_source_execution_line(line.min(i32::MAX as u32) as i32);
    }

    fn sync_executable_lines(&self, ui: &AppWindow) {
        let lines = self
            .source_selected
            .and_then(|i| self.source_documents.get(i))
            .and_then(|doc| {
                self.mapped_lines
                    .get(&Self::source_key(&doc.path))
                    .map(|lines| (doc, lines))
            });
        let (model, message) = if let Some((doc, lines)) = lines {
            let count = doc.text.split('\n').count();
            let mut model = vec![false; count];
            for &line in lines {
                if let Some(index) = (line as usize).checked_sub(1) {
                    if let Some(value) = model.get_mut(index) {
                        *value = true;
                    }
                }
            }
            (
                model,
                "紫色小圆点：可执行行；橙色：待设置断点；红色：已设置断点",
            )
        } else {
            (
                Vec::new(),
                "没有此文件的可执行行信息；请解析带 DWARF 行号信息的编译产物",
            )
        };
        ui.set_source_executable_lines(ModelRc::from(Rc::new(VecModel::from(model))));
        ui.set_source_line_hint(message.into());
    }

    fn sync_source_breakpoints(&self, ui: &AppWindow) {
        let markers = self
            .source_selected
            .and_then(|i| self.source_documents.get(i))
            .map(|document| {
                let path = Self::source_key(&document.path);
                self.breakpoints
                    .iter()
                    .filter(|bp| {
                        bp.line > 0 && !bp.file.is_empty() && self.mapped_source(&bp.file) == path
                    })
                    .map(|bp| SourceBreakpoint {
                        line: bp.line.min(i32::MAX as u32) as i32,
                        id: bp.id.as_str().into(),
                        enabled: bp.enabled,
                        pending: bp.id.starts_with("pending:"),
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        ui.set_source_breakpoints(ModelRc::from(Rc::new(VecModel::from(markers))));
    }

    pub fn source_breakpoint_action(&self, line: i32) -> Option<nya_domain::DebugAction> {
        let line = u32::try_from(line).ok().filter(|line| *line > 0)?;
        let document = self
            .source_selected
            .and_then(|i| self.source_documents.get(i))?;
        let path = Self::source_key(&document.path);
        if let Some(bp) = self.breakpoints.iter().find(|bp| {
            bp.line == line && !bp.file.is_empty() && self.mapped_source(&bp.file) == path
        }) {
            Some(nya_domain::DebugAction::RemoveBreakpoint(bp.id.clone()))
        } else {
            Some(nya_domain::DebugAction::AddSourceBreakpoint {
                file: self
                    .recorded_paths
                    .get(&path)
                    .and_then(|value| value.as_ref())
                    .map(|path| path.to_string_lossy().into_owned())
                    .or_else(|| {
                        self.source_paths
                            .lock()
                            .expect("source paths lock")
                            .recorded_file(&path)
                    })
                    .unwrap_or_else(|| document.path.to_string_lossy().into_owned()),
                line,
            })
        }
    }

    pub fn clear_firmware(&mut self, ui: &AppWindow) {
        ui.set_live_enabled(false);
        self.acquisition.stop();
        self.acquisition.set_targets(Vec::new());
        self.browser = None;
        self.executable_lines.clear();
        self.mapped_lines.clear();
        self.recorded_paths.clear();
        self.sync_executable_lines(ui);
        self.watches.reset_firmware();
        self.sync_waveforms(ui);
        self.invalidate_watches(ui);
        self.refresh_tree(ui);
        ui.set_firmware_selected_node(-1);
        ui.set_firmware_title("尚未打开编译产物".into());
        ui.set_firmware_meta("".into());
        ui.set_firmware_report("解析编译产物后，在这里查看段、节与符号表。".into());
        ui.set_firmware_details("选择文件树中的函数或变量，查看类型、声明位置及存储位置。".into());
    }

    pub fn saved_watches(&self) -> Vec<crate::watch_list::SavedWatch> {
        self.watches.saved()
    }

    pub fn restore_watches(
        &mut self,
        ui: &AppWindow,
        saved: &[crate::watch_list::SavedWatch],
    ) -> usize {
        let missing = self.watches.restore(saved, self.browser.as_ref());
        self.sync_waveforms(ui);
        self.invalidate_watches(ui);
        missing
    }
    pub fn apply(&mut self, ui: &AppWindow, event: PreparedEvent) {
        if matches!(&event, PreparedEvent::Internal) {
            return;
        }
        match &event {
            PreparedEvent::Debug(snapshot, _) => {
                if snapshot.message.starts_with("操作失败：")
                    || snapshot.message.starts_with("调试连接异常：")
                {
                    ui.invoke_record_system_error(snapshot.message.as_str().into());
                }
                if let Some(error) = &snapshot.watch_sample_error {
                    ui.invoke_record_system_error(format!("自动刷新已停止：{error}").into());
                }
            }
            PreparedEvent::Failed(error) => {
                ui.invoke_record_system_error(format!("操作失败：{error}").into())
            }
            _ => {}
        }
        if !matches!(
            &event,
            PreparedEvent::Debug(_, false) | PreparedEvent::WirelessAcquisitionStopped(_, _)
        ) && !ui.get_firmware_parsing()
        {
            ui.set_busy(false);
        }
        match event {
            PreparedEvent::Internal => {}
            PreparedEvent::WirelessAcquisitionStarted(generation) => {
                self.acquisition
                    .start_source(MemorySource::WirelessSession(generation));
                self.refresh_acquisition(ui);
                ui.set_status("无线内存采集已连接，无需启动 GDB".into());
            }
            PreparedEvent::WirelessAcquisitionStopped(generation, message) => {
                let endpoint = self
                    .acquisition
                    .state
                    .lock()
                    .expect("acquisition lock")
                    .endpoint;
                if endpoint == Some(MemorySource::WirelessSession(generation)) {
                    self.acquisition.stop();
                }
                if message.contains("清理失败") {
                    ui.invoke_record_system_error(message.as_str().into());
                    ui.set_status(message.into());
                }
                self.refresh_acquisition(ui);
            }
            PreparedEvent::Wireless(devices, selected, message) => {
                apply_wireless_devices(ui, devices, selected, message);
            }
            PreparedEvent::Tools(state, message) => {
                let kind = match state.backend {
                    Some(ToolKind::OpenOcd) => 0,
                    Some(ToolKind::PyOcd) => 1,
                    Some(ToolKind::ProbeRs) => 2,
                    None => -1,
                };
                if ui.get_backend_kind() != kind {
                    ui.set_live_enabled(false);
                    self.acquisition.stop();
                    self.refresh_acquisition(ui);
                    ui.set_debug_target("".into());
                    ui.set_debug_interface("".into());
                    ui.set_target_search("".into());
                    ui.set_probe_search("".into());
                }
                ui.set_backend_kind(kind);
                let active = state.installations.iter().find(|installation| {
                    Some(installation.tool) == state.backend && installation.selected
                });
                let summary = match (state.backend, active) {
                    (_, Some(tool)) => format!("{} · {}", tool.tool.name(), tool.version),
                    (Some(tool), None) => format!("{}（不可用，请选择已安装版本）", tool.name()),
                    (None, _) => "尚未选择调试后端".into(),
                };
                let rows: Vec<_> = state
                    .installations
                    .iter()
                    .enumerate()
                    .map(|(index, tool)| {
                        let first_system = !state.installations[..index].iter().any(|previous| {
                            previous.tool == tool.tool && previous.version == "system"
                        });
                        ToolRow {
                            kind: match tool.tool {
                                ToolKind::OpenOcd => 0,
                                ToolKind::PyOcd => 1,
                                ToolKind::ProbeRs => 2,
                            },
                            name: tool.tool.name().into(),
                            version: tool.version.as_str().into(),
                            path: tool.executable.to_string_lossy().as_ref().into(),
                            selected: tool.selected,
                            active: Some(tool.tool) == state.backend && tool.selected,
                            managed: tool.version != "system"
                                && !tool.version.starts_with("local:"),
                            local: tool.version.starts_with("local:"),
                            selectable: tool.version != "system" || first_system,
                        }
                    })
                    .collect();
                ui.set_tools(ModelRc::from(Rc::new(VecModel::from(rows))));
                ui.set_backend_summary(summary.into());
                ui.set_tool_message(message.as_str().into());
                ui.set_status(message.into());
                self.apply_targets(ui, state.targets);
            }
            PreparedEvent::Targets(catalog) => {
                ui.set_status(catalog.message.as_str().into());
                self.apply_targets(ui, catalog);
            }
            PreparedEvent::Debug(snapshot, _) => {
                let keep_sample = ui.get_live_enabled()
                    && ui.get_debug_running()
                    && snapshot.state == SessionState::Running
                    && !snapshot.watch_sample
                    && snapshot.values.is_empty();
                if let Some(error) = &snapshot.watch_sample_error {
                    ui.set_live_enabled(false);
                    ui.set_watch_sample_status(format!("自动刷新已停止：{error}").into());
                } else if snapshot.watch_sample && ui.get_live_enabled() {
                    self.sample_count += 1;
                    ui.set_watch_sample_status(
                        format!(
                            "已采样 #{} · {} 项{}",
                            self.sample_count,
                            snapshot.values.len(),
                            if snapshot.state == SessionState::Running {
                                " · 运行中（最近采样值）"
                            } else {
                                " · 已暂停"
                            }
                        )
                        .into(),
                    );
                } else if ui.get_live_enabled()
                    && snapshot.state == SessionState::Running
                    && !ui.get_debug_running()
                {
                    ui.set_watch_sample_status("等待下一轮采样".into());
                } else if !matches!(snapshot.state, SessionState::Running | SessionState::Halted) {
                    ui.set_watch_sample_status(
                        if ui.get_live_enabled() {
                            "等待连接目标"
                        } else {
                            "实时刷新已关闭"
                        }
                        .into(),
                    );
                }
                ui.set_debug_halted(snapshot.state == SessionState::Halted);
                ui.set_debug_running(snapshot.state == SessionState::Running);
                ui.set_debug_connected(matches!(
                    snapshot.state,
                    SessionState::Halted
                        | SessionState::Running
                        | SessionState::Attaching
                        | SessionState::ServerReady
                ));
                ui.set_debug_state(
                    match snapshot.state {
                        SessionState::Disconnected => "未连接",
                        SessionState::Starting => "服务启动中",
                        SessionState::ServerReady => "服务就绪",
                        SessionState::Attaching => "连接中",
                        SessionState::Halted => "已暂停",
                        SessionState::Running => "运行中",
                        SessionState::Faulted => "连接异常",
                    }
                    .into(),
                );
                if !keep_sample {
                    self.values = if snapshot.watch_sample && !ui.get_live_enabled() {
                        HashMap::new()
                    } else {
                        snapshot
                            .values
                            .into_iter()
                            .map(|v| (v.id.clone(), v))
                            .collect()
                    };
                }
                self.refresh_watches(ui);
                let frames: Vec<_> = snapshot
                    .frames
                    .iter()
                    .map(|frame| FrameRow {
                        level: frame.level as i32,
                        selected: frame.level == snapshot.selected_frame,
                        label: format!(
                            "#{} {} · {}:{} {}",
                            frame.level, frame.function, frame.file, frame.line, frame.address
                        )
                        .into(),
                    })
                    .collect();
                ui.set_stack_frames(ModelRc::from(Rc::new(VecModel::from(frames))));
                self.breakpoints = snapshot.breakpoints;
                let breakpoints: Vec<_> = self
                    .breakpoints
                    .iter()
                    .map(|bp| BreakpointRow {
                        id: bp.id.as_str().into(),
                        enabled: bp.enabled,
                        pending: bp.id.starts_with("pending:"),
                        label: format!(
                            "#{} {}{}",
                            bp.id,
                            bp.location,
                            if bp.id.starts_with("pending:") {
                                if bp.enabled {
                                    "（待设置）"
                                } else {
                                    "（待设置，已禁用）"
                                }
                            } else if bp.enabled {
                                ""
                            } else {
                                "（禁用）"
                            }
                        )
                        .into(),
                    })
                    .collect();
                ui.set_breakpoints(ModelRc::from(Rc::new(VecModel::from(breakpoints))));
                self.sync_source_breakpoints(ui);
                ui.set_execution_location(
                    snapshot
                        .frames
                        .iter()
                        .find(|f| f.level == snapshot.selected_frame)
                        .map(|f| format!("当前帧 #{} {}:{}", f.level, f.file, f.line))
                        .unwrap_or_default()
                        .into(),
                );
                let position = (snapshot.state == SessionState::Halted)
                    .then(|| {
                        snapshot
                            .frames
                            .iter()
                            .find(|f| f.level == snapshot.selected_frame)
                    })
                    .flatten()
                    .filter(|frame| !frame.file.is_empty() && frame.line > 0)
                    .map(|frame| (std::path::PathBuf::from(&frame.file), frame.line));
                let navigate = position.is_some() && position != self.execution_position;
                self.execution_position = position;
                if navigate {
                    if let Some(document) = snapshot.source {
                        self.open_source_document(ui, document);
                        ui.set_current_tab(0);
                        ui.invoke_reveal_execution_line();
                    }
                }
                self.sync_execution_line(ui);
                if matches!(
                    snapshot.state,
                    SessionState::Disconnected | SessionState::Faulted
                ) && self
                    .acquisition
                    .state
                    .lock()
                    .expect("acquisition lock")
                    .endpoint
                    .is_some_and(|source| {
                        source == MemorySource::DebugSession
                            || (snapshot.state == SessionState::Faulted
                                && matches!(source, MemorySource::WirelessSession(_)))
                    })
                {
                    self.acquisition.stop();
                    ui.set_live_enabled(false);
                    self.refresh_acquisition(ui);
                    self.refresh_watches(ui);
                }
                ui.set_debug_log(snapshot.log.into());
                if !snapshot.message.is_empty() {
                    ui.set_status(snapshot.message.into());
                }
            }
            PreparedEvent::Source(document) => {
                self.open_source_document(ui, document);
                ui.set_status("源码已通过 Rust 文本后端读取".into());
            }
            PreparedEvent::Firmware(view) => {
                let saved = (view.reloaded && ui.get_firmware_title() == view.title.as_str())
                    .then(|| self.watches.saved());
                ui.set_live_enabled(false);
                self.acquisition.stop();
                self.acquisition.set_targets(Vec::new());
                self.chart_assignments.clear();
                ui.set_firmware_title(view.title.into());
                ui.set_firmware_meta(view.metadata.into());
                ui.set_firmware_report(view.report.into());
                ui.set_firmware_details(view.details.into());
                let mut browser = view.browser;
                browser.set_show_functions(ui.get_functions_visible());
                browser.set_query(
                    &ui.get_firmware_search(),
                    ui.get_search_functions(),
                    ui.get_search_variables(),
                );
                self.browser = Some(browser);
                self.executable_lines = view.executable_lines;
                self.set_source_paths(ui);
                let missing = if let Some(saved) = saved {
                    self.watches.restore(&saved, self.browser.as_ref())
                } else {
                    self.watches.reset_firmware();
                    0
                };
                self.invalidate_watches(ui);
                self.refresh_tree(ui);
                ui.set_firmware_selected_node(-1);
                let mut status = view.status;
                if view.reloaded {
                    status = format!("符号文件已自动刷新 · {status}");
                }
                if missing > 0 {
                    status.push_str(&format!(" · {missing} 个变量或波形通道未能恢复"));
                }
                ui.set_status(status.into());
            }
            PreparedEvent::Failed(error) => {
                let message = format!("操作失败：{error}");
                ui.set_tool_message(message.as_str().into());
                ui.set_status(message.into());
            }
        }
    }

    fn apply_targets(&mut self, ui: &AppWindow, catalog: TargetCatalog) {
        self.targets = catalog.targets;
        self.probes = catalog.probes;
        ui.set_probe_message(catalog.probe_message.into());
        ui.set_target_message(catalog.message.into());
        let packs: Vec<_> = catalog
            .packs
            .into_iter()
            .map(|path| PackRow {
                name: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .as_ref()
                    .into(),
                path: path.to_string_lossy().as_ref().into(),
            })
            .collect();
        ui.set_packs(ModelRc::from(Rc::new(VecModel::from(packs))));
        self.search_targets(ui, &ui.get_target_search());
        self.search_probes(ui, &ui.get_probe_search());
    }

    pub fn search_targets(&self, ui: &AppWindow, query: &str) {
        ui.set_targets(Self::config_rows(&self.targets, query));
    }

    pub fn search_probes(&self, ui: &AppWindow, query: &str) {
        ui.set_probes(Self::config_rows(&self.probes, query));
    }

    fn config_rows(configs: &[DebugTarget], query: &str) -> ModelRc<TargetRow> {
        let query = query.trim().to_lowercase();
        let rows: Vec<_> = configs
            .iter()
            .filter(|target| {
                [&target.name, &target.vendor, &target.source]
                    .iter()
                    .any(|text| text.to_lowercase().contains(&query))
            })
            .map(|target| TargetRow {
                name: target.name.as_str().into(),
                label: if target.vendor == "OpenOCD" {
                    target.source.as_str()
                } else {
                    target.name.as_str()
                }
                .into(),
                detail: format!(
                    "{} · {}",
                    target.vendor,
                    if target.vendor == "OpenOCD" {
                        &target.name
                    } else {
                        &target.source
                    }
                )
                .into(),
            })
            .collect();
        ModelRc::from(Rc::new(VecModel::from(rows)))
    }

    pub fn select_firmware(&mut self, ui: &AppWindow, index: i32) {
        let structure_changed = usize::try_from(index)
            .ok()
            .is_some_and(|index| self.browser.as_ref().is_some_and(|b| b.is_branch(index)));
        if let Some(details) = usize::try_from(index)
            .ok()
            .and_then(|index| self.browser.as_mut()?.select(index))
        {
            ui.set_firmware_details(details.into());
            ui.set_firmware_selected_node(index);
            if structure_changed {
                self.refresh_tree(ui);
            }
        }
    }

    pub fn select_firmware_file(&mut self, ui: &AppWindow, index: i32) {
        if let Some(details) = usize::try_from(index)
            .ok()
            .and_then(|index| self.browser.as_mut()?.select_without_toggle(index))
        {
            ui.set_firmware_details(details.into());
            ui.set_firmware_selected_node(index);
        }
    }

    pub fn search_firmware(&mut self, ui: &AppWindow, query: &str) {
        if let Some(browser) = &mut self.browser {
            browser.set_query(query, ui.get_search_functions(), ui.get_search_variables());
            self.refresh_tree(ui);
            ui.set_firmware_selected_node(-1);
        }
    }

    pub fn live_refresh_changed(&mut self, ui: &AppWindow) {
        self.sync_waveforms(ui);
        self.refresh_watches(ui);
        if !ui.get_live_enabled() {
            ui.set_watch_sample_status("实时刷新已关闭".into());
        }
        if !ui.get_live_enabled() && ui.get_debug_running() {
            self.values.clear();
            self.refresh_watches(ui);
        }
    }

    pub fn write_request(&self, entry: i32, node: i32) -> Option<WatchRequest> {
        self.watches
            .rows()
            .into_iter()
            .find(|row| row.entry as i32 == entry && row.node as i32 == node)
            .map(|row| WatchRequest {
                id: format!("{}:{}:{}", self.watch_revision, row.entry, row.node),
                expression: row.expression,
                function: row.function,
                address: self.watches.entries[row.entry]
                    .node_memory(row.node)
                    .map(|m| m.address),
            })
    }

    pub fn set_firmware_root(&mut self, ui: &AppWindow, row: i32) {
        if let Some(browser) = &mut self.browser {
            browser.set_root(usize::try_from(row).ok());
            self.refresh_tree(ui);
            ui.set_firmware_selected_node(-1);
        }
    }

    pub fn show_functions(&mut self, ui: &AppWindow, show: bool) {
        ui.set_functions_visible(show);
        if let Some(browser) = &mut self.browser {
            browser.set_show_functions(show);
            self.refresh_tree(ui);
            ui.set_firmware_selected_node(-1);
        }
    }

    pub fn toggle_watch(&mut self, ui: &AppWindow, entry: i32, node: i32) {
        if let (Ok(entry), Ok(node)) = (usize::try_from(entry), usize::try_from(node)) {
            self.watches.toggle(entry, node);
            self.invalidate_watches(ui);
        }
    }

    pub fn add_firmware_variable(&mut self, ui: &AppWindow, row: i32) {
        let variable = usize::try_from(row)
            .ok()
            .and_then(|row| self.browser.as_ref()?.variable_at(row));
        if let Some(variable) = variable {
            let added = self.watches.add_variable(variable);
            if added {
                self.invalidate_watches(ui);
            }
            ui.set_status(
                if added {
                    "变量已添加到右侧监视列表"
                } else {
                    "该变量已在监视列表中"
                }
                .into(),
            );
        }
    }

    pub fn add_source_variable(&mut self, ui: &AppWindow, name: &str) {
        let mut candidates = self
            .browser
            .as_ref()
            .map(|browser| browser.source_variables(name))
            .unwrap_or_default();
        if let Some(document) = self
            .source_selected
            .and_then(|index| self.source_documents.get(index))
        {
            let file = Self::source_key(&document.path);
            candidates.retain(|variable| {
                variable
                    .declaration_file
                    .as_ref()
                    .is_some_and(|path| self.mapped_source(path) == file)
            });
        } else {
            candidates.clear();
        }
        if candidates.len() > 1 {
            ui.set_status(format!("变量 {name} 有多个同名作用域，请在文件树中选择具体变量").into());
            return;
        }
        let has_debug_info = !candidates.is_empty();
        let added = match candidates.pop() {
            Some(variable) => self.watches.add_variable(variable),
            None => self.watches.add_expression(name),
        };
        if added {
            self.invalidate_watches(ui);
        }
        ui.set_status(if !added {
            "该变量已在监视列表中".into()
        } else if has_debug_info {
            format!("变量 {name} 已加入监视").into()
        } else {
            format!("{name} 已作为表达式加入监视，暂停目标后求值").into()
        });
    }

    pub fn add_expression(&mut self, ui: &AppWindow, expression: &str) {
        let variable = self
            .browser
            .as_ref()
            .and_then(|b| b.resolve_variable(expression.trim()));
        let added = match variable {
            Some(variable) => self.watches.add_variable(variable),
            None => self.watches.add_expression(expression),
        };
        if added {
            self.invalidate_watches(ui);
        }
        ui.set_status(
            if added {
                "表达式已添加，目标暂停后求值"
            } else {
                "表达式为空或已在监视列表中"
            }
            .into(),
        );
    }

    pub fn select_watch(&mut self, ui: &AppWindow, index: i32, mode: crate::WatchSelection) {
        self.watches.select(index as usize, mode);
        let model = ui.get_watches();
        for i in 0..model.row_count() {
            if let Some(mut row) = model.row_data(i) {
                let selected = self.watches.entries[row.entry_index as usize].selected;
                if row.selected != selected {
                    row.selected = selected;
                    model.set_row_data(i, row);
                }
            }
        }
    }

    pub fn remove_watch(&mut self, ui: &AppWindow, index: i32) {
        let removed = match index {
            -1 => self.watches.remove_selected(),
            _ => usize::try_from(index).is_ok_and(|index| self.watches.remove(index)),
        };
        if removed {
            self.invalidate_watches(ui);
            self.sync_waveforms(ui);
            ui.set_status("已移除监视变量".into());
        }
    }

    pub fn plot_variable(&mut self, ui: &AppWindow, row: i32) {
        let variable = usize::try_from(row)
            .ok()
            .and_then(|row| self.browser.as_ref()?.variable_at(row));
        if let Some(variable) = variable {
            match self.watches.add_waveform(variable) {
                Ok(()) => {
                    self.invalidate_watches(ui);
                    self.sync_waveforms(ui);
                    ui.set_current_tab(1);
                    ui.set_status("已加入实时波形；在波形页开始采集".into());
                }
                Err(error) => ui.set_status(error.into()),
            }
        }
    }

    pub fn toggle_waveform(&mut self, ui: &AppWindow, index: i32, node: i32) {
        let result = usize::try_from(index)
            .ok()
            .zip(usize::try_from(node).ok())
            .ok_or("监视变量不存在")
            .and_then(|(index, node)| self.watches.toggle_waveform(index, node));
        match result {
            Ok(()) => {
                let enabled = self.watches.entries[index as usize].node_waveform(node as usize);
                self.invalidate_watches(ui);
                self.sync_waveforms(ui);
                if enabled {
                    ui.set_current_tab(1);
                }
                ui.set_status(
                    if enabled {
                        "已加入实时波形"
                    } else {
                        "已从实时波形移除"
                    }
                    .into(),
                );
            }
            Err(error) => {
                self.invalidate_watches(ui);
                ui.set_status(error.into());
            }
        }
    }

    fn memory_source(ui: &AppWindow) -> Result<MemorySource, String> {
        if ui.get_wireless_enabled() {
            return if ui.get_debug_connected() {
                Ok(MemorySource::DebugSession)
            } else {
                Err("请先开始无线采集".into())
            };
        }
        if matches!(ui.get_backend_kind(), 1 | 2) {
            if !ui.get_debug_connected() {
                return Err("请先在调试页连接所选的 pyOCD / probe-rs 后端".into());
            }
            Ok(MemorySource::DebugSession)
        } else {
            ui.get_acquisition_endpoint()
                .trim()
                .parse()
                .map(MemorySource::OpenOcd)
                .map_err(|_| "请输入 OpenOCD Tcl 的 IP:端口，例如 127.0.0.1:6666".into())
        }
    }

    pub fn start_acquisition(&mut self, ui: &AppWindow) {
        if self
            .acquisition
            .state
            .lock()
            .expect("acquisition lock")
            .channels
            .is_empty()
        {
            ui.set_acquisition_status("请先添加波形通道".into());
            return;
        }
        if ui.get_wireless_enabled() && !ui.get_debug_connected() {
            ui.invoke_start_wireless_acquisition();
            return;
        }
        match Self::memory_source(ui) {
            Ok(source) => self.acquisition.start_source(source),
            Err(error) => {
                ui.set_acquisition_status(error.into());
                return;
            }
        }
        self.refresh_acquisition(ui);
    }

    pub fn stop_acquisition(&mut self, ui: &AppWindow) {
        ui.set_live_enabled(false);
        ui.set_watch_sample_status("实时刷新已关闭".into());
        self.acquisition.stop();
        self.refresh_acquisition(ui);
        self.refresh_watches(ui);
    }

    pub fn add_waveform_chart(&mut self, ui: &AppWindow) {
        let mut charts: Vec<slint::SharedString> = ui.get_waveform_charts().iter().collect();
        charts.push(format!("图表 {}", charts.len() + 1).into());
        ui.set_waveform_selected_chart((charts.len() - 1) as i32);
        ui.set_waveform_axis_index(0);
        ui.set_waveform_charts(ModelRc::from(Rc::new(VecModel::from(charts))));
        self.refresh_chart(ui);
    }

    pub fn select_waveform_chart(&mut self, ui: &AppWindow, index: i32) {
        if index >= 0 && (index as usize) < ui.get_waveform_charts().row_count() {
            ui.set_waveform_selected_chart(index);
            ui.set_waveform_axis_index(0);
            self.refresh_chart(ui);
        }
    }

    pub fn move_waveform_channel(&mut self, ui: &AppWindow, watch: i32, node: i32, chart: i32) {
        if watch < 0
            || node < 0
            || chart < 0
            || chart as usize >= ui.get_waveform_charts().row_count()
        {
            return;
        }
        if let Some(id) = self
            .watches
            .entries
            .get(watch as usize)
            .and_then(|entry| entry.channel_id(node as usize))
        {
            self.chart_assignments.insert(id, chart as usize);
            self.refresh_chart(ui);
        }
    }

    fn current_chart_channels(&self, ui: &AppWindow) -> Vec<(usize, String, String)> {
        let chart = ui.get_waveform_selected_chart();
        ui.get_waveform_channels()
            .iter()
            .filter(|row| row.chart_index == chart)
            .filter_map(|row| {
                let id = self
                    .watches
                    .entries
                    .get(row.watch_index as usize)?
                    .channel_id(row.node_index as usize)?;
                Some((id, row.name.to_string(), row.scope.to_string()))
            })
            .collect()
    }

    pub fn waveform_csv(&self, ui: &AppWindow) -> String {
        let channels = self.current_chart_channels(ui);
        let state = self.acquisition.state.lock().expect("acquisition lock");
        let mut csv = String::from("channel,scope,elapsed_seconds,value\r\n");
        for (id, name, scope) in channels {
            if let Some(channel) = state.channels.iter().find(|channel| channel.id == id) {
                let name = csv_field(&name);
                let scope = csv_field(&scope);
                for sample in channel.samples.samples() {
                    use std::fmt::Write;
                    let _ = write!(
                        csv,
                        "{name},{scope},{:.9},{}\r\n",
                        sample.elapsed.as_secs_f64(),
                        sample.value
                    );
                }
            }
        }
        csv
    }

    pub fn clear_waveform_history(&mut self, ui: &AppWindow) {
        let channels = self.current_chart_channels(ui);
        {
            let mut state = self.acquisition.state.lock().expect("acquisition lock");
            for channel in &mut state.channels {
                if channels.iter().any(|(id, _, _)| *id == channel.id) {
                    channel.samples.clear();
                    channel.invalid = 0;
                }
            }
            state.sequence = state.sequence.wrapping_add(1);
        }
        self.refresh_chart(ui);
        ui.set_acquisition_status("已清空当前图表的历史波形".into());
    }

    pub fn zoom_waveform(&mut self, ui: &AppWindow, up: bool, control: bool, alt: bool) {
        let factor = if up { 1.25 } else { 0.8 };
        if control || !alt {
            self.waveform_window_seconds =
                Some((self.waveform_window_seconds.unwrap_or(5.0) / factor).clamp(0.05, 3600.0));
        }
        if alt || !control {
            self.waveform_y_zoom =
                Some((self.waveform_y_zoom.unwrap_or(1.0) * factor).clamp(0.01, 100.0));
        }
        self.refresh_chart(ui);
    }

    pub fn select_waveform_axis(&mut self, ui: &AppWindow, index: i32) {
        if index >= 0 && (index as usize) < ui.get_waveform_axis_channels().row_count() {
            ui.set_waveform_axis_index(index);
            self.refresh_chart(ui);
        }
    }

    fn refresh_chart(&mut self, ui: &AppWindow) {
        self.last_plot_sequence = None;
        self.refresh_acquisition(ui);
    }

    fn sync_waveforms(&mut self, ui: &AppWindow) {
        let live = ui.get_live_enabled();
        let interval =
            sampling_interval_micros(ui.get_live_interval_index(), &ui.get_live_custom_hz())
                .unwrap_or(500_000);
        // Collect waveform and visible monitor channels in the same read plan.
        let mut targets = self
            .watches
            .entries
            .iter()
            .flat_map(|entry| {
                entry.waveform_nodes().filter_map(move |(node, _, memory)| {
                    Some((entry.channel_id(node)?, memory.clone(), true))
                })
            })
            .collect::<Vec<_>>();
        self.chart_assignments
            .retain(|id, _| targets.iter().any(|(target, _, _)| target == id));
        if live {
            targets.extend(self.watches.rows().into_iter().filter_map(|row| {
                let entry = &self.watches.entries[row.entry];
                if entry.node_waveform(row.node) {
                    return None;
                }
                Some((
                    entry.channel_id(row.node)?,
                    entry.node_memory(row.node)?.clone(),
                    false,
                ))
            }));
        }
        let empty = targets.is_empty();
        if empty {
            self.acquisition.stop();
        }
        self.acquisition
            .configure(targets, Duration::from_micros(interval));
        if live
            && !empty
            && self
                .acquisition
                .state
                .lock()
                .expect("acquisition lock")
                .endpoint
                .is_none()
        {
            if ui.get_wireless_enabled() && !ui.get_debug_connected() {
                ui.invoke_start_wireless_acquisition();
                self.last_sequence = None;
                self.last_plot_sequence = None;
                self.refresh_acquisition(ui);
                return;
            }
            match Self::memory_source(ui) {
                Ok(source) => self.acquisition.start_source(source),
                Err(error) => {
                    ui.set_watch_sample_status(error.as_str().into());
                    ui.set_acquisition_status(error.into());
                }
            }
        }
        self.last_sequence = None;
        self.last_plot_sequence = None;
        self.refresh_acquisition(ui);
    }

    pub fn refresh_acquisition(&mut self, ui: &AppWindow) {
        self.refresh_acquisition_inner(ui, false);
    }

    pub fn refresh_acquisition_tick(&mut self, ui: &AppWindow) {
        // Lower configured rates already pace the plot. Avoid skipping every other
        // frame at 60 Hz because of timer precision and event-loop jitter.
        self.refresh_acquisition_inner(ui, !matches!(ui.get_refresh_rate_index(), 2..=5));
    }

    fn refresh_acquisition_inner(&mut self, ui: &AppWindow, throttle: bool) {
        let now = Instant::now();
        let state = self.acquisition.state.lock().expect("acquisition lock");
        let sequence = state.sequence;
        let update_values = self.last_sequence != Some(sequence);
        let update_plot = self.last_plot_sequence != Some(sequence)
            && (!throttle || plot_due(self.last_plot_at, now, self.last_plot_sequence.is_none()))
            && (ui.get_current_tab() == 1
                || ui.get_waveform_detached()
                || self.last_plot_sequence.is_none());
        if !update_values && !update_plot {
            return;
        }
        let active = state.endpoint.is_some();
        let status = state.status.clone();
        let rate = if state.elapsed.is_zero() {
            0.0
        } else {
            state.sweeps.saturating_sub(1) as f64 / state.elapsed.as_secs_f64()
        };
        let statistics = format!("实测平均 {rate:.0} 次/秒/通道 · 累计 {} 轮 · 每通道最多 {CAPACITY} 点 · 时间戳为主机读取时刻", state.sweeps);
        let mut values = Vec::new();
        let mut plots = Vec::new();
        for (watch_index, entry) in self.watches.entries.iter().enumerate() {
            let data = entry
                .channel_id(0)
                .and_then(|id| state.channels.iter().find(|c| c.id == id));
            let latest = data
                .and_then(|c| c.samples.latest())
                .map(|sample| waveform_view::format_value(sample.value));
            if update_values
                && (entry.waveform || (ui.get_live_enabled() && entry.memory.is_some()))
            {
                let value = match latest.as_ref() {
                    Some(value) if !active => format!("{value}（已停止）"),
                    Some(value) => value.clone(),
                    None => if entry.waveform {
                        "等待采集"
                    } else {
                        "未采集"
                    }
                    .into(),
                };
                values.push((watch_index, 0, value));
            }
            if update_plot {
                for (node, name, _) in entry.waveform_nodes() {
                    let data = entry
                        .channel_id(node)
                        .and_then(|id| state.channels.iter().find(|c| c.id == id));
                    let latest = data
                        .and_then(|c| c.samples.latest())
                        .map(|sample| waveform_view::format_value(sample.value));
                    let bins = data
                        .map(|c| {
                            c.samples.envelope(
                                state.elapsed,
                                Duration::from_secs_f64(
                                    self.waveform_window_seconds.unwrap_or(5.0),
                                ),
                                PLOT_WIDTH,
                            )
                        })
                        .unwrap_or_else(|| vec![None; PLOT_WIDTH]);
                    let count = data.map(|c| c.samples.len()).unwrap_or(0);
                    let evicted = data.map(|c| c.samples.evicted()).unwrap_or(0);
                    let invalid = data.map(|c| c.invalid).unwrap_or(0);
                    plots.push((
                        watch_index,
                        node,
                        name.to_owned(),
                        entry.scope.clone(),
                        latest.unwrap_or_else(|| "—".into()),
                        bins,
                        count,
                        invalid,
                        evicted,
                    ));
                }
            }
        }
        if update_values {
            for row in self.watches.rows().into_iter().filter(|row| row.node != 0) {
                let entry = &self.watches.entries[row.entry];
                if entry.node_memory(row.node).is_none()
                    || (!ui.get_live_enabled() && !entry.node_waveform(row.node))
                {
                    continue;
                }
                let data = entry
                    .channel_id(row.node)
                    .and_then(|id| state.channels.iter().find(|channel| channel.id == id));
                let value = data
                    .and_then(|channel| channel.samples.latest())
                    .map(|sample| waveform_view::format_value(sample.value))
                    .map(|value| {
                        if active {
                            value.clone()
                        } else {
                            format!("{value}（已停止）")
                        }
                    })
                    .unwrap_or_else(|| "未采集".into());
                values.push((row.entry, row.node, value));
            }
        }
        // Release the sampler before preparing paths or updating Slint models.
        drop(state);
        ui.set_acquisition_active(active);
        ui.set_acquisition_status(status.into());
        ui.set_acquisition_statistics(statistics.into());
        if ui.get_live_enabled() {
            ui.set_watch_sample_status(
                format!(
                    "无暂停刷新 · {} 项内存变量 · {}",
                    self.acquisition
                        .state
                        .lock()
                        .expect("acquisition lock")
                        .channels
                        .len(),
                    ui.get_acquisition_status()
                )
                .into(),
            );
        }
        if update_values {
            let model = ui.get_watches();
            if let Some(model) = model.as_any().downcast_ref::<VecModel<WatchRow>>() {
                for index in 0..model.row_count() {
                    if let Some(mut row) = model.row_data(index) {
                        if let Some((_, _, value)) = values.iter().find(|(entry, node, _)| {
                            *entry as i32 == row.entry_index && *node as i32 == row.node_index
                        }) {
                            let id = format!(
                                "{}:{}:{}",
                                self.watch_revision, row.entry_index, row.node_index
                            );
                            let runtime = self.values.get(&id).map(|v| &v.value);
                            let displayed =
                                watch_display_value(ui.get_debug_halted(), runtime, Some(value));
                            if row.value.as_str() != displayed {
                                row.value = displayed.into();
                                model.set_row_data(index, row);
                            }
                        }
                    }
                }
            }
            update_watch_widths(ui);
            self.last_sequence = Some(sequence);
        }
        if update_plot {
            let mut traces = Vec::new();
            let mut axis_names: Vec<slint::SharedString> = Vec::new();
            for (index, (watch, node, name, scope, _, bins, _, _, _)) in plots.iter().enumerate() {
                let id = self.watches.entries[*watch].channel_id(*node);
                let chart = id
                    .and_then(|id| self.chart_assignments.get(&id).copied())
                    .unwrap_or(0);
                if chart == ui.get_waveform_selected_chart() as usize {
                    traces.push((bins.as_slice(), COLORS[index % COLORS.len()]));
                    axis_names.push(format!("{} · {}", name, scope).into());
                }
            }
            let current_names: Vec<_> = ui.get_waveform_axis_channels().iter().collect();
            if current_names != axis_names {
                ui.set_waveform_axis_channels(ModelRc::from(Rc::new(VecModel::from(axis_names))));
            }
            let axis_index =
                (ui.get_waveform_axis_index().max(0) as usize).min(traces.len().saturating_sub(1));
            ui.set_waveform_axis_index(axis_index as i32);
            let zoom = self.waveform_y_zoom.unwrap_or(1.0);
            let seconds = self.waveform_window_seconds.unwrap_or(5.0);
            let axis_scale = traces
                .get(axis_index)
                .and_then(|(bins, _)| waveform_view::Scale::from_bins(bins, zoom));
            let ticks: Vec<slint::SharedString> = (0..5)
                .map(|i| {
                    axis_scale
                        .as_ref()
                        .map(|scale| scale.tick(i))
                        .unwrap_or_else(|| "—".into())
                        .into()
                })
                .collect();
            if let Some(ticks) = update_ticks(ui.get_waveform_y_ticks(), ticks) {
                ui.set_waveform_y_ticks(ticks);
            }
            let times: Vec<slint::SharedString> = (0..5)
                .map(|i| {
                    format!(
                        "{} s",
                        waveform_view::format_value(-seconds * (4 - i) as f64 / 4.0)
                    )
                    .into()
                })
                .collect();
            if let Some(times) = update_ticks(ui.get_waveform_time_ticks(), times) {
                ui.set_waveform_time_ticks(times);
            }
            ui.set_waveform_zoom_label(
                format!(
                    "时窗 {} s · 纵轴 {:.2}×",
                    waveform_view::format_value(seconds),
                    zoom
                )
                .into(),
            );
            if let Some(paths) = self.plot_renderer.render_if_changed(&traces, zoom, seconds) {
                let paths: Vec<_> = paths
                    .into_iter()
                    .map(|path| WaveformPath {
                        commands: path.commands.into(),
                        tint: slint::Color::from_rgb_u8(
                            path.color[0],
                            path.color[1],
                            path.color[2],
                        ),
                    })
                    .collect();
                let existing = ui.get_waveform_paths();
                if let Some(model) = existing
                    .as_any()
                    .downcast_ref::<VecModel<WaveformPath>>()
                    .filter(|model| model.row_count() == paths.len())
                {
                    for (index, path) in paths.into_iter().enumerate() {
                        if model.row_data(index).as_ref() != Some(&path) {
                            model.set_row_data(index, path);
                        }
                    }
                } else {
                    ui.set_waveform_paths(ModelRc::from(Rc::new(VecModel::from(paths))));
                }
            }
            let rows: Vec<_> = plots
                .into_iter()
                .enumerate()
                .map(
                    |(
                        index,
                        (watch_index, node, name, scope, value, bins, count, invalid, evicted),
                    )| {
                        let color = COLORS[index % COLORS.len()];
                        let range = bins.iter().flatten().fold(None, |range, &(low, high)| {
                            Some(match range {
                                Some((min, max)) => (f64::min(min, low), f64::max(max, high)),
                                None => (low, high),
                            })
                        });
                        let (minimum, maximum) = range
                            .map(|(min, max)| {
                                (
                                    waveform_view::format_value(min),
                                    waveform_view::format_value(max),
                                )
                            })
                            .unwrap_or_else(|| ("—".into(), "—".into()));
                        let chart_index = self.watches.entries[watch_index]
                            .channel_id(node)
                            .and_then(|id| self.chart_assignments.get(&id).copied())
                            .unwrap_or(0);
                        WaveformRow {
                            watch_index: watch_index as i32,
                            node_index: node as i32,
                            name: name.into(),
                            scope: scope.into(),
                            value: value.into(),
                            minimum: minimum.into(),
                            maximum: maximum.into(),
                            statistics: format!("{count} 点 · 淘汰 {evicted} · 无效 {invalid}")
                                .into(),
                            tint: slint::Color::from_rgb_u8(color[0], color[1], color[2]),
                            chart_index: chart_index as i32,
                        }
                    },
                )
                .collect();
            let existing = ui.get_waveform_channels();
            if let Some(model) = existing
                .as_any()
                .downcast_ref::<VecModel<WaveformRow>>()
                .filter(|m| m.row_count() == rows.len())
            {
                for (index, row) in rows.into_iter().enumerate() {
                    if model.row_data(index).as_ref() != Some(&row) {
                        model.set_row_data(index, row);
                    }
                }
            } else {
                ui.set_waveform_channels(ModelRc::from(Rc::new(VecModel::from(rows))));
            }
            self.last_plot_sequence = Some(sequence);
            self.last_plot_at = Some(now);
        }
    }

    fn invalidate_watches(&mut self, ui: &AppWindow) {
        if ui.get_live_enabled() {
            ui.set_watch_sample_status("监视项已变化，等待下一轮采样".into());
        }
        self.watch_revision += 1;
        ui.set_watch_revision(self.watch_revision as i32);
        self.values.clear();
        self.sync_waveforms(ui);
        self.refresh_watches(ui);
    }

    pub fn watch_requests(&self) -> Vec<WatchRequest> {
        self.watches
            .rows()
            .into_iter()
            .map(|row| WatchRequest {
                id: format!("{}:{}:{}", self.watch_revision, row.entry, row.node),
                expression: row.expression,
                function: row.function,
                address: self.watches.entries[row.entry]
                    .node_memory(row.node)
                    .map(|m| m.address),
            })
            .collect()
    }

    fn refresh_watches(&self, ui: &AppWindow) {
        let acquisition = self.acquisition.state.lock().expect("acquisition lock");
        let mut rows: Vec<_> = self
            .watches
            .rows()
            .into_iter()
            .map(|entry| {
                let id = format!("{}:{}:{}", self.watch_revision, entry.entry, entry.node);
                let runtime = self.values.get(&id).map(|v| &v.value);
                let watch = &self.watches.entries[entry.entry];
                let memory = watch.node_memory(entry.node);
                let waveform = watch.node_waveform(entry.node);
                let waveform_value = if waveform || (ui.get_live_enabled() && memory.is_some()) {
                    watch
                        .channel_id(entry.node)
                        .and_then(|id| acquisition.channels.iter().find(|c| c.id == id))
                        .and_then(|c| c.samples.latest())
                        .map(|sample| {
                            let value = waveform_view::format_value(sample.value);
                            if acquisition.endpoint.is_none() {
                                format!("{value}（已停止）")
                            } else {
                                value
                            }
                        })
                        .or_else(|| Some("等待采集".into()))
                } else {
                    None
                };
                WatchRow {
                    selected: watch.selected,
                    subtree_end: 0,
                    waveform,
                    can_plot: memory.is_some(),
                    plot_hint: if memory.is_some() {
                        "运行中读取"
                    } else {
                        "需固定地址的数值变量"
                    }
                    .into(),
                    expression: entry.name.into(),
                    entry_index: entry.entry as i32,
                    node_index: entry.node as i32,
                    depth: entry.depth as i32,
                    branch: entry.branch,
                    expanded: entry.expanded,
                    type_name: runtime
                        .filter(|v| !v.type_name.is_empty())
                        .map(|v| v.type_name.as_str())
                        .unwrap_or(&entry.type_name)
                        .into(),
                    scope: entry.scope.into(),
                    value: watch_display_value(
                        ui.get_debug_halted(),
                        runtime,
                        waveform_value.as_deref(),
                    )
                    .into(),
                    error: if ui.get_live_enabled() && !ui.get_debug_halted() && memory.is_none() {
                        if entry.branch {
                            "展开结构体以监视数值成员"
                        } else {
                            "无法确定固定数值地址；暂停后求值"
                        }
                        .into()
                    } else {
                        runtime
                            .and_then(|v| v.error.as_deref())
                            .unwrap_or_default()
                            .into()
                    },
                }
            })
            .collect();
        let mut ancestors: Vec<usize> = Vec::new();
        for index in 0..rows.len() {
            while ancestors
                .last()
                .is_some_and(|&parent| rows[parent].depth >= rows[index].depth)
            {
                rows[ancestors.pop().unwrap()].subtree_end = index as i32;
            }
            ancestors.push(index);
        }
        for index in ancestors {
            rows[index].subtree_end = rows.len() as i32;
        }
        drop(acquisition);
        let current = ui.get_watches();
        if let Some(model) = current.as_any().downcast_ref::<VecModel<WatchRow>>() {
            // Preserve the list's scroll position and row components during value refreshes.
            if model.row_count() == rows.len()
                && rows.iter().enumerate().all(|(i, row)| {
                    model.row_data(i).is_some_and(|old| {
                        old.entry_index == row.entry_index
                            && old.node_index == row.node_index
                            && old.expression == row.expression
                            && old.depth == row.depth
                            && old.expanded == row.expanded
                    })
                })
            {
                for (index, row) in rows.into_iter().enumerate() {
                    if model.row_data(index).as_ref() != Some(&row) {
                        model.set_row_data(index, row);
                    }
                }
                update_watch_widths(ui);
                return;
            }
        }
        ui.set_watches(ModelRc::from(Rc::new(VecModel::from(rows))));
        update_watch_widths(ui);
    }

    fn refresh_tree(&mut self, ui: &AppWindow) {
        let mut rows: Vec<_> = self
            .browser
            .as_mut()
            .map(|b| b.rows())
            .unwrap_or_default()
            .into_iter()
            .map(|row| FirmwareTreeRow {
                subtree_end: 0,
                label: row.label.into(),
                type_name: row.type_name.into(),
                depth: row.depth as i32,
                branch: row.branch,
                expanded: row.expanded,
                variable: row.variable,
                can_plot: row.can_plot,
                source_path: row.source_path.unwrap_or_default().into(),
                directory: row.directory,
            })
            .collect();
        let mut ancestors: Vec<usize> = Vec::new();
        for index in 0..rows.len() {
            while ancestors
                .last()
                .is_some_and(|&parent| rows[parent].depth >= rows[index].depth)
            {
                rows[ancestors.pop().unwrap()].subtree_end = index as i32;
            }
            ancestors.push(index);
        }
        for index in ancestors {
            rows[index].subtree_end = rows.len() as i32;
        }
        // Leave enough room for the indentation and both text columns, including
        // wide glyphs, so scrolling exposes names instead of truncating them.
        let text_width = |text: &str| {
            text.chars().fold(0usize, |width, ch| {
                width.saturating_add(if ch.is_ascii() { 10 } else { 16 })
            })
        };
        let label_width = rows
            .iter()
            .map(|row| {
                32usize
                    .saturating_add((row.depth.max(0) as usize).saturating_mul(14))
                    .saturating_add(text_width(&row.label))
            })
            .max()
            .unwrap_or(0);
        let type_width = rows
            .iter()
            .map(|row| text_width(&row.type_name))
            .max()
            .unwrap_or(0);
        ui.set_firmware_tree_label_width(label_width.min(i32::MAX as usize) as i32);
        ui.set_firmware_tree_content_width(
            label_width
                .saturating_add(type_width)
                .saturating_add(24)
                .min(i32::MAX as usize) as i32,
        );
        ui.set_firmware_tree(ModelRc::from(Rc::new(VecModel::from(rows))));
    }
}

fn firmware_report(image: &FirmwareImage) -> String {
    use std::fmt::Write;
    // Bound the desktop text model; the backend retains the complete metadata.
    const PREVIEW_LIMIT: usize = 1000;
    let mut report = format!(
        "DWARF 调试信息节：{}（函数、变量与声明位置见文件树）\n符号地址为静态地址；可重定位文件中的地址通常为节内偏移。\n每类最多预览 {PREVIEW_LIMIT} 条。符号表可能为空，或包含同名的普通/动态符号。\n",
        if image.has_debug_info { "存在" } else { "未检测到" },
    );
    report.push_str("\n段 / Segments（虚拟地址、内存大小、文件偏移、文件大小、对齐、标志）\n");
    for segment in image.segments.iter().take(PREVIEW_LIMIT) {
        let _ = writeln!(
            report,
            "0x{:016X}  0x{:X}  0x{:X}  0x{:X}  0x{:X}  {}",
            segment.address,
            segment.memory_size,
            segment.file_offset,
            segment.file_size,
            segment.alignment,
            segment.flags
        );
    }
    report.push_str("\n节 / Sections（索引、名称、地址、大小、文件范围、类型、标志）\n");
    for section in image.sections.iter().take(PREVIEW_LIMIT) {
        let range = section.file_range.map_or_else(
            || "无文件数据".into(),
            |(offset, size)| format!("0x{offset:X}+0x{size:X}"),
        );
        let _ = writeln!(
            report,
            "[{}] {:?}  0x{:016X}  0x{:X}  {}  {}  {}",
            section.index,
            section.name,
            section.address,
            section.size,
            range,
            section.kind,
            section.flags
        );
    }
    report.push_str("\n符号 / Symbols（地址、大小、类型、作用域、节、标志、名称）\n");
    for symbol in image.symbols.iter().take(PREVIEW_LIMIT) {
        let _ = writeln!(
            report,
            "0x{:016X}  0x{:X}  {}  {}  {:?}  {}{}{}  {:?}",
            symbol.address,
            symbol.size,
            symbol.kind,
            symbol.scope,
            symbol.section_index,
            if symbol.undefined { "undefined " } else { "" },
            if symbol.weak { "weak " } else { "" },
            if symbol.dynamic { "dynamic" } else { "" },
            symbol.name
        );
    }
    report
}

fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

#[cfg(test)]
mod plot_tests {
    use super::*;

    #[test]
    fn plot_frames_are_coalesced_but_interactions_are_immediate() {
        let now = Instant::now();
        assert!(plot_due(None, now, false));
        for milliseconds in 0..17 {
            assert!(!plot_due(
                Some(now),
                now + Duration::from_millis(milliseconds),
                false
            ));
        }
        assert!(plot_due(Some(now), now + PLOT_INTERVAL, false));
        assert!(plot_due(Some(now), now, true));
    }
}
