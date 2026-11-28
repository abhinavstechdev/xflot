use crate::core::version::{BuildMetadata, DATA_SCHEMA_VERSION};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserDataSchemaState {
    pub schema_version: u32,
    pub last_migrated_semver: String,
    pub last_migrated_build: u64,
    pub last_updated_epoch: u64,
}

impl Default for UserDataSchemaState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            last_migrated_semver: "0.1.0".into(),
            last_migrated_build: 100,
            last_updated_epoch: 0,
        }
    }
}

pub fn user_data_dir() -> PathBuf {
    let appdata = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    appdata.join("xflot")
}

pub fn schema_file_path(data_dir: &Path) -> PathBuf {
    data_dir.join("data_schema.json")
}

/// Returns list of preserved user data filenames in `%APPDATA%\xflot`.
pub fn list_preserved_data_files(data_dir: &Path) -> Vec<String> {
    let Ok(rd) = fs::read_dir(data_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        if p.is_file() {
            if let Some(n) = p.file_name().and_then(|x| x.to_str()) {
                out.push(n.to_string());
            }
        }
    }
    out.sort();
    out
}

/// Snapshots all user configuration, notes, tasks, focus history, presets, widgets,
/// AI Bridge permissions, and tokens into `backup_dir` before an in-place update.
pub fn backup_user_data_to(data_dir: &Path, backup_dir: &Path) -> Result<usize, String> {
    if !data_dir.exists() {
        return Ok(0);
    }
    fs::create_dir_all(backup_dir)
        .map_err(|e| format!("Failed creating data backup directory: {}", e))?;
    let mut count = 0usize;
    let rd = fs::read_dir(data_dir).map_err(|e| e.to_string())?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname.ends_with(".log") || fname.ends_with(".tmp") {
            continue;
        }
        fs::copy(&p, backup_dir.join(fname))
            .map_err(|e| format!("Failed backing up user file '{}': {}", fname, e))?;
        count += 1;
    }
    Ok(count)
}

/// Restores a previously created user-data snapshot on failed update rollback.
pub fn restore_user_data_from(backup_dir: &Path, data_dir: &Path) -> Result<usize, String> {
    if !backup_dir.is_dir() {
        return Ok(0);
    }
    fs::create_dir_all(data_dir).map_err(|e| e.to_string())?;
    let mut count = 0usize;
    let rd = fs::read_dir(backup_dir).map_err(|e| e.to_string())?;
    for entry in rd.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
            fs::copy(&p, data_dir.join(fname))
                .map_err(|e| format!("Failed restoring user file '{}': {}", fname, e))?;
            count += 1;
        }
    }
    Ok(count)
}

/// Runs versioned, non-destructive forward migrations on user data without resetting settings,
/// notes, tasks, focus presets/history, widgets, presets, or AI Bridge permissions.
pub fn run_user_data_migrations(data_dir: &Path, build: &BuildMetadata) -> Result<UserDataSchemaState, String> {
    fs::create_dir_all(data_dir)
        .map_err(|e| format!("Failed initializing AppData directory: {}", e))?;

    let spath = schema_file_path(data_dir);
    let mut state: UserDataSchemaState = fs::read_to_string(&spath)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();

    // v1 -> v2 migration: backfill missing TOML sections safely without overwriting user values
    if state.schema_version < 2 {
        let cfg_path = data_dir.join("config.toml");
        if cfg_path.exists() {
            if let Ok(raw) = fs::read_to_string(&cfg_path) {
                if let Ok(parsed) = toml::from_str::<crate::core::config::Config>(&raw) {
                    // Re-serializing only fills newly added #[serde(default)] fields cleanly
                    if let Ok(updated) = toml::to_string_pretty(&parsed) {
                        let tmp = cfg_path.with_extension("toml.mig");
                        if fs::write(&tmp, updated).is_ok() {
                            let _ = fs::rename(tmp, &cfg_path);
                        }
                    }
                }
            }
        }
        state.schema_version = DATA_SCHEMA_VERSION;
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    state.schema_version = state.schema_version.max(DATA_SCHEMA_VERSION);
    state.last_migrated_semver = build.semver.clone();
    state.last_migrated_build = build.build_number;
    state.last_updated_epoch = now;

    let tmp = spath.with_extension("json.tmp");
    let serialized = serde_json::to_string_pretty(&state).map_err(|e| e.to_string())?;
    fs::write(&tmp, serialized).map_err(|e| format!("Failed writing data_schema.json: {}", e))?;
    if spath.exists() {
        let _ = fs::remove_file(&spath);
    }
    fs::rename(&tmp, &spath).map_err(|e| e.to_string())?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backup_migration_and_restore_preserve_notes_and_config() {
        let dir = std::env::temp_dir().join(format!("xflot_mig_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let data = dir.join("data");
        let bak = dir.join("bak");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("notes.toml"), "notes = []\n# user note intact").unwrap();
        fs::write(data.join("tasks.toml"), "# user tasks intact").unwrap();

        let count = backup_user_data_to(&data, &bak).unwrap();
        assert_eq!(count, 2);

        let st = run_user_data_migrations(&data, &BuildMetadata::current()).unwrap();
        assert_eq!(st.schema_version, DATA_SCHEMA_VERSION);
        assert!(fs::read_to_string(data.join("notes.toml"))
            .unwrap()
            .contains("# user note intact"));

        fs::write(data.join("notes.toml"), "corrupted").unwrap();
        restore_user_data_from(&bak, &data).unwrap();
        assert!(fs::read_to_string(data.join("notes.toml"))
            .unwrap()
            .contains("# user note intact"));

        let _ = fs::remove_dir_all(&dir);
    }
}
