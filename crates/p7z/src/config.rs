use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::error::P7zError;

const SETTINGS_FILE_NAME: &str = "p7z-settings.json";

#[derive(Debug, Clone, Deserialize)]
pub struct Settings {
    #[serde(rename = "7zfm_path", default)]
    pub seven_zip_fm_path: Option<PathBuf>,
    #[serde(default)]
    pub explorer: bool,
}

pub fn load_settings() -> Result<Settings, P7zError> {
    let exe_path = std::env::current_exe()
        .map_err(|e| P7zError::Config(format!("failed to resolve current_exe: {e}")))?;
    let exe_dir = exe_path
        .parent()
        .ok_or_else(|| P7zError::Config("failed to resolve executable directory".to_string()))?;
    let settings_path = exe_dir.join(SETTINGS_FILE_NAME);
    load_settings_from_path(&settings_path)
}

pub fn load_settings_from_path(path: &Path) -> Result<Settings, P7zError> {
    let content = fs::read_to_string(path).map_err(|e| {
        P7zError::Config(format!("failed to read {}: {e}", path.display()))
    })?;
    let settings = parse_settings(&content)?;
    validate_settings(&settings)?;
    Ok(settings)
}

pub fn parse_settings(json: &str) -> Result<Settings, P7zError> {
    let settings: Settings = serde_json::from_str(json)
        .map_err(|e| P7zError::Config(format!("invalid JSON in p7z-settings.json: {e}")))?;
    if !settings.explorer {
        let Some(path) = &settings.seven_zip_fm_path else {
            return Err(P7zError::Config("7zfm_path is required when explorer is false".to_string()));
        };
        if path.as_os_str().is_empty() || path.to_string_lossy().trim().is_empty() {
            return Err(P7zError::Config("7zfm_path must not be empty".to_string()));
        }
    }
    Ok(settings)
}

pub fn validate_settings(settings: &Settings) -> Result<(), P7zError> {
    if settings.explorer {
        return Ok(());
    }
    let Some(path) = &settings.seven_zip_fm_path else {
        return Err(P7zError::Config("7zfm_path is required when explorer is false".to_string()));
    };
    if !path.is_file() {
        return Err(P7zError::Config(format!(
            "7zFM.exe not found at {}",
            path.display()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_settings() {
        let json = r#"{ "7zfm_path": "C:\\Program Files\\7-Zip\\7zFM.exe" }"#;
        let settings = parse_settings(json).unwrap();
        assert_eq!(
            settings.seven_zip_fm_path,
            Some(PathBuf::from(r"C:\Program Files\7-Zip\7zFM.exe"))
        );
        assert!(!settings.explorer);
    }

    #[test]
    fn parse_explorer_true_allows_missing_7zfm_path() {
        let json = r#"{ "explorer": true }"#;
        let settings = parse_settings(json).unwrap();
        assert!(settings.explorer);
        assert!(settings.seven_zip_fm_path.is_none());
        validate_settings(&settings).unwrap();
    }

    #[test]
    fn parse_explorer_true_allows_nonexistent_7zfm_path() {
        let json = r#"{ "7zfm_path": "C:\\nonexistent\\7zFM.exe", "explorer": true }"#;
        let settings = parse_settings(json).unwrap();
        assert!(settings.explorer);
        validate_settings(&settings).unwrap();
    }

    #[test]
    fn parse_empty_path_fails() {
        let json = r#"{ "7zfm_path": "   " }"#;
        let err = parse_settings(json).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn parse_missing_key_fails() {
        let json = r#"{}"#;
        let err = parse_settings(json).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn parse_invalid_json_fails() {
        let json = r#"{ invalid"#;
        let err = parse_settings(json).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn load_from_missing_file_fails() {
        let dir = tempfile::tempdir().unwrap();
        let err = load_settings_from_path(&dir.path().join("p7z-settings.json")).unwrap_err();
        assert_eq!(err.exit_code(), 2);
    }

    #[test]
    fn load_from_valid_file_with_existing_exe_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let dummy_exe = dir.path().join("7zFM.exe");
        fs::write(&dummy_exe, b"dummy").unwrap();

        let settings_path = dir.path().join("p7z-settings.json");
        let escaped = dummy_exe.to_string_lossy().replace('\\', "\\\\");
        fs::write(&settings_path, format!(r#"{{ "7zfm_path": "{escaped}" }}"#)).unwrap();

        let loaded = load_settings_from_path(&settings_path).unwrap();
        assert_eq!(loaded.seven_zip_fm_path, Some(dummy_exe));
        assert!(!loaded.explorer);
    }
}
