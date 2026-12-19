use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct SourcePaths {
    pub directory: String,
    pub recorded_prefix: String,
}

impl SourcePaths {
    pub fn from_ui(ui: &crate::AppWindow) -> Self {
        Self {
            directory: ui.get_source_directory().trim().into(),
            recorded_prefix: ui.get_source_recorded_prefix().trim().into(),
        }
    }

    pub fn resolve(&self, recorded: &str) -> PathBuf {
        let original = Path::new(recorded);
        if self.directory.is_empty() {
            return original.to_path_buf();
        }

        let root = Path::new(&self.directory);
        if !self.recorded_prefix.is_empty() {
            return nya_domain::mapped_debug_suffix(&self.recorded_prefix, recorded)
                .map(|suffix| root.join(suffix))
                .filter(|candidate| candidate.is_file())
                .unwrap_or_else(|| original.to_path_buf());
        }

        let normalized = recorded.replace('\\', "/");
        let local_file = |suffix: &str| {
            let parts = suffix.split('/').filter(|part| !part.is_empty());
            let mut candidate = root.to_path_buf();
            for part in parts {
                if matches!(part, "." | "..") || part.contains(':') {
                    return None;
                }
                candidate.push(part);
            }
            candidate.is_file().then_some(candidate)
        };

        // Try the longest suffix first when only the local folder is set.
        if let Some(candidate) = local_file(&normalized) {
            return candidate;
        }
        for (separator, _) in normalized.match_indices('/') {
            if let Some(candidate) = local_file(&normalized[separator + 1..]) {
                return candidate;
            }
        }
        original.to_path_buf()
    }
    pub fn recorded_file(&self, local: &Path) -> Option<String> {
        if self.recorded_prefix.is_empty() || self.directory.is_empty() {
            return None;
        }
        let root = std::fs::canonicalize(&self.directory).ok()?;
        let suffix = local.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
        let prefix = self.recorded_prefix.trim_end_matches(['/', '\\']);
        Some(format!("{prefix}/{suffix}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_wine_paths_to_local_sources() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src")).unwrap();
        std::fs::write(root.path().join("src/main.c"), "").unwrap();
        std::fs::write(root.path().join("main.c"), "").unwrap();
        let mut paths = SourcePaths {
            directory: root.path().to_str().unwrap().into(),
            ..Default::default()
        };
        assert_eq!(
            paths.resolve(r"Z:\Build\src\main.c"),
            root.path().join("src/main.c")
        );
        paths.recorded_prefix = r"Z:\Build\".into();
        for recorded in [
            r"z:\build\src\main.c",
            "Z:/Build/src/main.c",
            r"Z:\Build\Objects\..\src\main.c",
            r"/gdb/cwd/Z:\Build\src\main.c",
        ] {
            assert_eq!(paths.resolve(recorded), root.path().join("src/main.c"));
        }
        for recorded in [
            "Z:/Build-old/src/main.c",
            "Z:/Build/../main.c",
            "Z:/Build/deleted/main.c",
            "C:/Other/main.c",
        ] {
            assert_eq!(paths.resolve(recorded), PathBuf::from(recorded));
        }
    }
}
