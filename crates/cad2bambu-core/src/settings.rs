//! Ajustes de la ventana en `config.json`: el tema y los avisos de pieza lista.

use crate::config::{read_config, save_key, unreadable};
use crate::{CoreError, ErrorCode, tr};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

const THEME_KEY: &str = "theme";
const NOTIFICATIONS_KEY: &str = "notifications";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    Light,
    Dark,
    System,
}

/// Sin el ajuste es `System`. Un valor que no se entiende es un error: quien llama lo muestra y usa
/// `System`.
pub fn theme(path: &Path) -> Result<Theme, CoreError> {
    let options = tr!(
        es: "\"light\", \"dark\" o \"system\"",
        en: "\"light\", \"dark\" or \"system\"",
    );
    read(path, THEME_KEY, Theme::System, &options)
}

pub fn save_theme(path: &Path, theme: Theme) -> Result<(), CoreError> {
    save_key(path, THEME_KEY, json!(theme), |why| {
        tr!(
            es: "No se pudo guardar el tema en {}. {why}",
            en: "Could not save the theme to {}. {why}",
            path.display(),
        )
    })
}

/// Sin el ajuste están activados. Un valor que no se entiende es un error: quien llama lo muestra y
/// los deja activados.
pub fn notifications(path: &Path) -> Result<bool, CoreError> {
    let options = tr!(es: "true o false", en: "true or false");
    read(path, NOTIFICATIONS_KEY, true, &options)
}

pub fn save_notifications(path: &Path, enabled: bool) -> Result<(), CoreError> {
    save_key(path, NOTIFICATIONS_KEY, Value::from(enabled), |why| {
        tr!(
            es: "No se pudo guardar el ajuste de avisos en {}. {why}",
            en: "Could not save the notification setting to {}. {why}",
            path.display(),
        )
    })
}

fn read<T: DeserializeOwned>(
    path: &Path,
    key: &str,
    by_default: T,
    options: &str,
) -> Result<T, CoreError> {
    let (path, config) = read_config(path);
    let config = config.map_err(|why| unreadable(&path, &why))?;
    let Some(value) = config.get(key) else {
        return Ok(by_default);
    };
    T::deserialize(value).map_err(|_| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "Se ignora \"{key}\": {value} en {}: usa {options}.",
                en: "Ignoring \"{key}\": {value} in {}: use {options}.",
                path.display(),
            ),
            tr!(
                es: "Corrige el valor en el archivo o vuelve a guardar el ajuste.",
                en: "Fix the value in the file, or save the setting again.",
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;
    use crate::lang::{Language, save_language, use_in_this_thread};
    use serde_json::{Value, json};
    use std::fs;
    use std::path::PathBuf;
    use std::thread;
    use tempfile::TempDir;

    fn config(dir: &TempDir, text: &str) -> PathBuf {
        let path = dir.path().join(crate::config::CONFIG_FILE);
        fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn without_a_saved_setting_the_theme_is_the_system_one_and_notifications_are_on() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-existe.json");
        for path in [missing, config(&dir, r#"{"language":"es"}"#)] {
            assert_eq!(theme(&path).unwrap(), Theme::System);
            assert!(notifications(&path).unwrap());
        }
    }

    #[test]
    fn saved_settings_are_read_back_and_keep_the_other_keys() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, r#"{"language":"es","filament_slots":4}"#);
        for (value, text) in [
            (Theme::Light, "light"),
            (Theme::System, "system"),
            (Theme::Dark, "dark"),
        ] {
            save_theme(&path, value).unwrap();
            assert_eq!(theme(&path).unwrap(), value);
            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved["theme"], text);
        }
        for enabled in [true, false] {
            save_notifications(&path, enabled).unwrap();
            assert_eq!(notifications(&path).unwrap(), enabled);
        }
        let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            saved,
            json!({"language": "es", "filament_slots": 4, "theme": "dark", "notifications": false})
        );
    }

    #[test]
    fn settings_saved_at_the_same_time_do_not_erase_each_other() {
        let dir = TempDir::new().unwrap();
        for round in 0..20 {
            let path = config(&dir, r#"{"language":"es"}"#);
            let enabled = round % 2 == 0;
            thread::scope(|scope| {
                scope.spawn(|| save_theme(&path, Theme::Light).unwrap());
                scope.spawn(|| save_notifications(&path, enabled).unwrap());
                scope.spawn(|| save_language(&path, Language::En).unwrap());
            });
            let saved: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(
                saved,
                json!({"language": "en", "theme": "light", "notifications": enabled})
            );
        }
    }

    #[test]
    fn an_unusable_value_is_an_error_that_names_it() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, r#"{"theme":"azul","notifications":"no"}"#);
        for (language, start, options) in [
            (Language::Es, "Se ignora", ["o \"system\"", "o false"]),
            (Language::En, "Ignoring", ["or \"system\"", "or false"]),
        ] {
            let _language = use_in_this_thread(language);
            let errors = [theme(&path).unwrap_err(), notifications(&path).unwrap_err()];
            let values = ["\"azul\"", "\"no\""];
            for ((err, value), options) in errors.iter().zip(values).zip(options) {
                assert_eq!(err.code, ErrorCode::ConfigError);
                assert!(err.message.starts_with(start), "{err}");
                assert!(err.message.contains(value), "{err}");
                assert!(err.message.contains(options), "{err}");
                assert!(err.message.contains("config.json"), "{err}");
            }
        }
    }

    #[test]
    fn a_config_that_cannot_be_read_is_an_error_and_is_not_destroyed() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, "{\"theme\": ");
        let code = |result: Result<(), CoreError>| result.unwrap_err().code;
        assert_eq!(code(theme(&path).map(drop)), ErrorCode::ConfigError);
        assert_eq!(code(notifications(&path).map(drop)), ErrorCode::ConfigError);
        assert_eq!(code(save_theme(&path, Theme::Dark)), ErrorCode::ConfigError);
        assert_eq!(
            code(save_notifications(&path, false)),
            ErrorCode::ConfigError
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "{\"theme\": ");
    }
}
