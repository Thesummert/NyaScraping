use crate::{watch_list::SavedWatch, AppWindow};
use serde::{Deserialize, Serialize};
use slint::Model;
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
pub struct Project {
    pub format: u32,
    pub firmware: String,
    pub source: String,
    #[serde(default)]
    pub source_directory: String,
    #[serde(default)]
    pub source_recorded_prefix: String,
    pub gdb: String,
    pub target: String,
    pub interface: String,
    #[serde(default)]
    pub transport_index: i32,
    pub port: String,
    pub external_server: bool,
    #[serde(default)]
    pub wireless: crate::wireless::Settings,
    pub backend_kind: i32,
    pub backend_version: String,
    pub acquisition_endpoint: String,
    #[serde(default)]
    pub refresh_rate_index: i32,
    pub live_interval_index: i32,
    pub live_custom_hz: String,
    #[serde(default)]
    pub watch_column_widths: [i32; 4],
    pub watches: Vec<SavedWatch>,
}

impl Project {
    pub fn capture(ui: &AppWindow, watches: Vec<SavedWatch>) -> Self {
        let tools = ui.get_tools();
        let backend_version = (0..tools.row_count())
            .filter_map(|i| tools.row_data(i))
            .find(|row| row.active)
            .map(|row| row.version.to_string())
            .unwrap_or_default();
        Self {
            format: 1,
            firmware: ui.get_firmware_path().to_string(),
            source: ui.get_source_path().to_string(),
            source_directory: ui.get_source_directory().to_string(),
            source_recorded_prefix: ui.get_source_recorded_prefix().to_string(),
            gdb: ui.get_gdb_path().to_string(),
            target: ui.get_debug_target().to_string(),
            interface: ui.get_debug_interface().to_string(),
            transport_index: ui.get_debug_transport_index(),
            port: ui.get_debug_port().to_string(),
            external_server: ui.get_external_server(),
            wireless: crate::wireless::Settings::capture(ui),
            backend_kind: ui.get_backend_kind(),
            backend_version,
            acquisition_endpoint: ui.get_acquisition_endpoint().to_string(),
            refresh_rate_index: ui.get_refresh_rate_index(),
            live_interval_index: ui.get_live_interval_index(),
            live_custom_hz: ui.get_live_custom_hz().to_string(),
            watch_column_widths: [
                ui.get_watch_name_override(),
                ui.get_watch_type_override(),
                ui.get_watch_value_override(),
                ui.get_watch_waveform_override(),
            ],
            watches,
        }
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        if fs::metadata(path).map_err(|e| e.to_string())?.len() > 4 * 1024 * 1024 {
            return Err("项目文件超过 4 MiB".into());
        }
        let data = fs::read(path).map_err(|e| e.to_string())?;
        if data.len() > 4 * 1024 * 1024 {
            return Err("项目文件超过 4 MiB".into());
        }
        let project: Self = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        if project.format != 1 {
            return Err("不支持的项目文件版本".into());
        }
        Ok(project)
    }

    pub fn write(&self, path: &Path) -> Result<(), String> {
        let data = serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?;
        let parent = path.parent().ok_or("无效的项目路径")?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
        tmp.write_all(&data).map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.error.to_string())?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_round_trip_and_version_validation() {
        let dir = std::env::temp_dir().join(format!("nya-project-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("test.nyaproj");
        let project = Project {
            format: 1,
            firmware: "firmware.elf".into(),
            source: "".into(),
            source_directory: "source".into(),
            source_recorded_prefix: "Z:/build".into(),
            gdb: "gdb".into(),
            target: "chip".into(),
            interface: "probe.cfg".into(),
            transport_index: 2,
            port: "3333".into(),
            external_server: false,
            wireless: crate::wireless::Settings {
                enabled: true,
                device_id: "phone-id".into(),
                target: "chip".into(),
                ..Default::default()
            },
            backend_kind: 0,
            backend_version: "system".into(),
            acquisition_endpoint: "127.0.0.1:6666".into(),
            refresh_rate_index: 0,
            live_interval_index: 5,
            live_custom_hz: "10".into(),
            watch_column_widths: [120, 180, 90, 50],
            watches: vec![SavedWatch {
                expression: "counter".into(),
                scope: Some("main.c:1".into()),
                function: None,
                waveform: true,
                waveform_members: vec![],
            }],
        };
        project.write(&path).unwrap();
        let loaded = Project::read(&path).unwrap();
        assert_eq!(loaded.target, "chip");
        assert_eq!(loaded.source_recorded_prefix, "Z:/build");
        assert_eq!(loaded.transport_index, 2);
        assert_eq!(loaded.refresh_rate_index, 0);
        assert!(loaded.wireless.enabled);
        assert_eq!(loaded.wireless.device_id, "phone-id");
        let mut legacy = serde_json::to_value(&loaded).unwrap();
        legacy.as_object_mut().unwrap().remove("refresh_rate_index");
        legacy.as_object_mut().unwrap().remove("transport_index");
        legacy.as_object_mut().unwrap().remove("source_directory");
        legacy.as_object_mut().unwrap().remove("source_recorded_prefix");
        legacy
            .as_object_mut()
            .unwrap()
            .remove("watch_column_widths");
        legacy.as_object_mut().unwrap().remove("wireless");
        let legacy: Project = serde_json::from_value(legacy).unwrap();
        assert_eq!(legacy.refresh_rate_index, 0);
        assert_eq!(legacy.transport_index, 0);
        assert!(legacy.source_directory.is_empty());
        assert!(legacy.source_recorded_prefix.is_empty());
        assert_eq!(legacy.watch_column_widths, [0; 4]);
        assert_eq!(loaded.watch_column_widths, [120, 180, 90, 50]);
        assert_eq!(legacy.wireless, crate::wireless::Settings::default());
        assert!(loaded.watches[0].waveform);
        assert_eq!(loaded.watches[0].scope.as_deref(), Some("main.c:1"));
        let mut future = loaded;
        future.format = 2;
        future.write(&path).unwrap();
        assert!(Project::read(&path).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}

pub(crate) fn config_dir() -> Option<PathBuf> {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
    }?;
    Some(base.join("NyaScraping"))
}

fn history_path() -> Option<PathBuf> {
    Some(config_dir()?.join("projects.json"))
}

pub fn fps_enabled() -> bool {
    config_dir()
        .and_then(|dir| fs::read_to_string(dir.join("fps.txt")).ok())
        .is_some_and(|value| value.trim() == "true")
}

pub fn set_fps_enabled(enabled: bool) -> Result<(), String> {
    let dir = config_dir().ok_or("无法确定设置目录")?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(|e| e.to_string())?;
    write!(tmp, "{enabled}").map_err(|e| e.to_string())?;
    tmp.persist(dir.join("fps.txt"))
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

pub fn hardware_rendering_enabled() -> bool {
    config_dir().map_or(true, |dir| read_renderer_setting(&dir))
}

fn read_renderer_setting(dir: &Path) -> bool {
    fs::read_to_string(dir.join("renderer.txt"))
        .map(|value| value.trim() != "software")
        .unwrap_or(true)
}

pub fn set_hardware_rendering_enabled(enabled: bool) -> Result<(), String> {
    let dir = config_dir().ok_or("无法确定设置目录")?;
    write_renderer_setting(&dir, enabled)
}

fn write_renderer_setting(dir: &Path, enabled: bool) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    write!(tmp, "{}", if enabled { "hardware" } else { "software" }).map_err(|e| e.to_string())?;
    tmp.persist(dir.join("renderer.txt"))
        .map_err(|e| e.error.to_string())?;
    Ok(())
}

#[cfg(test)]
mod renderer_tests {
    use super::*;

    #[test]
    fn renderer_preference_defaults_to_hardware_and_round_trips() {
        let dir = tempfile::tempdir().unwrap();
        assert!(read_renderer_setting(dir.path()));
        write_renderer_setting(dir.path(), false).unwrap();
        assert!(!read_renderer_setting(dir.path()));
        write_renderer_setting(dir.path(), true).unwrap();
        assert!(read_renderer_setting(dir.path()));
    }
}

pub fn history() -> Vec<PathBuf> {
    history_path()
        .and_then(|path| fs::read(path).ok())
        .and_then(|data| serde_json::from_slice(&data).ok())
        .unwrap_or_default()
}

pub fn remember(path: &Path) -> Result<(), String> {
    let path = fs::canonicalize(path).map_err(|e| e.to_string())?;
    let mut items = history();
    items.retain(|item| item != &path);
    items.insert(0, path);
    items.truncate(30);
    let target = history_path().ok_or("无法确定历史记录目录")?;
    fs::create_dir_all(target.parent().ok_or("无效的历史记录目录")?).map_err(|e| e.to_string())?;
    fs::write(
        target,
        serde_json::to_vec_pretty(&items).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())
}
