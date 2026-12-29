//! Cuántos filamentos tiene cargables la persona: el ajuste `filament_slots` de `config.json`.

use crate::config::{config_path, read_config, save_key};
use crate::{CoreError, tr};
use serde_json::Value;
use std::fmt;
use std::path::{Path, PathBuf};

/// Lo que admite la Bambu Lab P2S.
pub const MAX_FILAMENTS: usize = 20;
/// Dos AMS de 4 ranuras.
pub const DEFAULT_SLOTS: usize = 8;
const CONFIG_KEY: &str = "filament_slots";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotsSource {
    Config(PathBuf),
    Default,
}

impl fmt::Display for SlotsSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::Config(path) => path.display().to_string(),
            Self::Default => tr!(
                es: "valor por defecto (dos AMS de 4 ranuras)",
                en: "the default (two 4-slot AMS units)",
            ),
        })
    }
}

/// Ajuste guardado que no se pudo usar. El texto se arma al mostrarlo, ya elegido el idioma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotsWarning {
    UnreadableConfig(PathBuf, String),
    InvalidConfigValue(PathBuf, String),
}

impl fmt::Display for SlotsWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::UnreadableConfig(path, why) => tr!(
                es: "No se pudo leer en {} cuántos filamentos puedes cargar ({why}). Se usa {DEFAULT_SLOTS}.",
                en: "Could not read how many filaments you can load from {} ({why}). Using {DEFAULT_SLOTS}.",
                path.display(),
            ),
            Self::InvalidConfigValue(path, value) => tr!(
                es: "Se ignora \"{CONFIG_KEY}\": {value} en {}: usa un número entero de 1 a {MAX_FILAMENTS}. Se usa {DEFAULT_SLOTS}.",
                en: "Ignoring \"{CONFIG_KEY}\": {value} in {}: use a whole number from 1 to {MAX_FILAMENTS}. Using {DEFAULT_SLOTS}.",
                path.display(),
            ),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilamentSlots {
    pub count: usize,
    pub source: SlotsSource,
    pub warning: Option<SlotsWarning>,
}

/// Lee el ajuste del disco en cada llamada: un cambio vale sin reiniciar la app de IA.
pub fn detect() -> FilamentSlots {
    resolve(config_path().as_deref())
}

fn resolve(config: Option<&Path>) -> FilamentSlots {
    let by_default = |warning| FilamentSlots {
        count: DEFAULT_SLOTS,
        source: SlotsSource::Default,
        warning,
    };
    let Some(path) = config else {
        return by_default(None);
    };
    let settings = match read_config(path) {
        Ok(settings) => settings,
        Err(why) => return by_default(Some(SlotsWarning::UnreadableConfig(path.into(), why))),
    };
    let Some(value) = settings.get(CONFIG_KEY) else {
        return by_default(None);
    };
    match value.as_u64().and_then(in_range) {
        Some(count) => FilamentSlots {
            count,
            source: SlotsSource::Config(path.into()),
            warning: None,
        },
        None => by_default(Some(SlotsWarning::InvalidConfigValue(
            path.into(),
            value.to_string(),
        ))),
    }
}

fn in_range(count: u64) -> Option<usize> {
    let count = usize::try_from(count).ok()?;
    (1..=MAX_FILAMENTS).contains(&count).then_some(count)
}

pub fn slots_from_text(text: &str) -> Option<usize> {
    in_range(text.trim().parse().ok()?)
}

/// Cambia solo el ajuste de filamentos de `config.json`; las demás claves se conservan.
pub fn save_slots(path: &Path, count: usize) -> Result<(), CoreError> {
    save_key(path, CONFIG_KEY, Value::from(count), |why| {
        tr!(
            es: "No se pudo guardar el ajuste de filamentos en {}. {why}",
            en: "Could not save the filament setting to {}. {why}",
            path.display(),
        )
    })
}

/// Avisos para el resultado de una conversión que pide `requested` colores.
pub(crate) fn conversion_warnings(requested: usize, config: Option<&Path>) -> Vec<String> {
    let slots = resolve(config);
    let mut warnings: Vec<String> = slots.warning.iter().map(ToString::to_string).collect();
    if requested > slots.count {
        warnings.push(tr!(
            es: "Pediste {requested} colores y tu ajuste dice que puedes cargar {} filamento(s): el archivo se entrega igual, pero revisa cómo vas a cargarlos antes de imprimir. Si puedes cargar más, cambia el ajuste con 'cad2bambu filaments N' (de 1 a {MAX_FILAMENTS}).",
            en: "You asked for {requested} colors and your setting says you can load {} filament(s): the files are delivered anyway, but check how you will load them before printing. If you can load more, change the setting with 'cad2bambu filaments N' (1 to {MAX_FILAMENTS}).",
            slots.count,
        ));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, save_language, use_in_this_thread};
    use serde_json::{Value, json};
    use std::fs;
    use tempfile::TempDir;

    fn config(dir: &TempDir, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(crate::config::CONFIG_FILE);
        fs::write(&path, bytes).unwrap();
        path
    }

    fn read_json(path: &Path) -> Value {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn without_a_saved_setting_there_are_eight() {
        let dir = TempDir::new().unwrap();
        let missing = dir.path().join("no-existe.json");
        let without_key = config(&dir, br#"{"language":"es"}"#);
        for path in [None, Some(missing.as_path()), Some(without_key.as_path())] {
            let slots = resolve(path);
            assert_eq!(
                (slots.count, slots.source, slots.warning),
                (8, SlotsSource::Default, None)
            );
        }
    }

    #[test]
    fn a_saved_value_from_one_to_twenty_is_used() {
        let dir = TempDir::new().unwrap();
        for count in [1, 4, 8, 12, 20] {
            let path = config(&dir, format!("{{\"filament_slots\":{count}}}").as_bytes());
            let slots = resolve(Some(&path));
            assert_eq!(
                (slots.count, slots.source, slots.warning),
                (count, SlotsSource::Config(path.clone()), None)
            );
        }
    }

    #[test]
    fn an_unusable_value_is_reported_and_eight_is_used() {
        let dir = TempDir::new().unwrap();
        for value in ["0", "21", "-1", "8.5", "\"8\"", "true", "null", "[4]"] {
            let path = config(&dir, format!("{{\"filament_slots\":{value}}}").as_bytes());
            let slots = resolve(Some(&path));
            assert_eq!((slots.count, slots.source), (8, SlotsSource::Default));
            let warning = slots.warning.expect(value);
            for (language, start) in [(Language::Es, "Se ignora"), (Language::En, "Ignoring")] {
                let _language = use_in_this_thread(language);
                let text = warning.to_string();
                assert!(text.starts_with(start) && text.contains(value), "{text}");
                assert!(text.contains("config.json"), "{text}");
                assert!(text.contains('8') && text.contains("20"), "{text}");
            }
        }
    }

    #[test]
    fn a_config_that_cannot_be_read_is_reported_and_eight_is_used() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, b"{\"filament_slots\": ");
        let slots = resolve(Some(&path));
        assert_eq!((slots.count, slots.source), (8, SlotsSource::Default));
        let warning = slots.warning.unwrap();
        for (language, start) in [
            (Language::Es, "No se pudo leer"),
            (Language::En, "Could not read"),
        ] {
            let _language = use_in_this_thread(language);
            let text = warning.to_string();
            assert!(
                text.starts_with(start) && text.contains("config.json"),
                "{text}"
            );
        }
    }

    #[test]
    fn saving_the_setting_and_the_language_keep_each_other_and_foreign_keys() {
        let dir = TempDir::new().unwrap();
        let path = config(
            &dir,
            "\u{feff}{\"language\":\"es\",\"diseñador\":{\"año\":2026}}".as_bytes(),
        );
        save_slots(&path, 12).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"language": "es", "diseñador": {"año": 2026}, "filament_slots": 12})
        );
        save_language(&path, Language::En).unwrap();
        assert_eq!(
            read_json(&path),
            json!({"language": "en", "diseñador": {"año": 2026}, "filament_slots": 12})
        );
        assert_eq!(resolve(Some(&path)).count, 12);
    }

    #[test]
    fn saving_never_destroys_a_file_it_cannot_read() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, b"{\"language\": \"es\", ");
        for (language, start) in [(Language::Es, "No se pudo"), (Language::En, "Could not")] {
            let _language = use_in_this_thread(language);
            let err = save_slots(&path, 4).unwrap_err();
            assert_eq!(err.code, crate::ErrorCode::ConfigError);
            assert!(err.message.starts_with(start), "{err}");
        }
        assert_eq!(fs::read(&path).unwrap(), b"{\"language\": \"es\", ");
    }

    #[test]
    fn only_whole_numbers_from_one_to_twenty_are_accepted() {
        for (text, count) in [("1", 1), ("8", 8), (" 12 ", 12), ("20", 20)] {
            assert_eq!(slots_from_text(text), Some(count), "{text}");
        }
        for text in ["0", "21", "-1", "8.5", "ocho", "", "999999999999999999999"] {
            assert_eq!(slots_from_text(text), None, "{text}");
        }
    }

    #[test]
    fn the_source_reads_in_the_current_language() {
        for (language, text) in [(Language::Es, "por defecto"), (Language::En, "the default")] {
            let _language = use_in_this_thread(language);
            let shown = SlotsSource::Default.to_string();
            assert!(shown.contains(text) && shown.contains("AMS"), "{shown}");
        }
        let path = PathBuf::from("carpeta").join("config.json");
        let shown = SlotsSource::Config(path.clone()).to_string();
        assert_eq!(shown, path.display().to_string());
    }
}
