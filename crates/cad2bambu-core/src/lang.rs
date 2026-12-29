use crate::CoreError;
use crate::config::{config_path, read_config, save_key};
use std::cell::Cell;
use std::io::Write;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::{env, fmt, io};

pub const LANGUAGE_ENV: &str = "CAD2BAMBU_LANG";
const CONFIG_KEY: &str = "language";

static SPANISH: AtomicBool = AtomicBool::new(false);

thread_local! {
    static THREAD_LANGUAGE: Cell<Option<Language>> = const { Cell::new(None) };
}

/// Texto en el idioma del usuario, con las dos versiones juntas para que no pueda faltar ninguna.
/// Acepta la misma interpolación que `format!`.
#[macro_export]
macro_rules! tr {
    (es: $es:literal, en: $en:literal $(, $($args:tt)*)?) => {
        match $crate::lang::current() {
            $crate::Language::Es => ::std::format!($es $(, $($args)*)?),
            $crate::Language::En => ::std::format!($en $(, $($args)*)?),
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Es,
    En,
}

impl Language {
    pub const ALL: [Self; 2] = [Self::Es, Self::En];

    pub fn code(self) -> &'static str {
        match self {
            Self::Es => "es",
            Self::En => "en",
        }
    }

    pub fn from_code(text: &str) -> Option<Self> {
        let text = text.trim();
        Self::ALL
            .into_iter()
            .find(|language| text.eq_ignore_ascii_case(language.code()))
    }

    fn from_locale(locale: &str) -> Option<Self> {
        Self::from_code(locale.split(['-', '_']).next().unwrap_or_default())
    }
}

impl fmt::Display for Language {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::Es => tr!(es: "español (es)", en: "Spanish (es)"),
            Self::En => tr!(es: "inglés (en)", en: "English (en)"),
        })
    }
}

/// Idioma del proceso. Hasta que [`init`] lo elige es inglés, sin mirar el de Windows.
pub fn current() -> Language {
    THREAD_LANGUAGE.get().unwrap_or_else(|| {
        if SPANISH.load(Ordering::Relaxed) {
            Language::Es
        } else {
            Language::En
        }
    })
}

pub fn set_current(language: Language) {
    SPANISH.store(language == Language::Es, Ordering::Relaxed);
}

/// Idioma de un solo hilo mientras viva este valor: las pruebas corren en paralelo y con el idioma
/// del proceso se pisarían. No llega a los hilos de `spawn_blocking`.
#[doc(hidden)]
pub struct ThreadLanguage {
    previous: Option<Language>,
    same_thread: PhantomData<*const ()>,
}

#[doc(hidden)]
pub fn use_in_this_thread(language: Language) -> ThreadLanguage {
    ThreadLanguage {
        previous: THREAD_LANGUAGE.replace(Some(language)),
        same_thread: PhantomData,
    }
}

impl Drop for ThreadLanguage {
    fn drop(&mut self) {
        THREAD_LANGUAGE.set(self.previous);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageSource {
    Environment,
    Config(PathBuf),
    Windows(String),
    Default,
}

impl fmt::Display for LanguageSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::Environment => {
                tr!(es: "la variable {LANGUAGE_ENV}", en: "the {LANGUAGE_ENV} variable")
            }
            Self::Config(path) => path.display().to_string(),
            Self::Windows(locale) => tr!(
                es: "el idioma de Windows ({locale})",
                en: "the Windows display language ({locale})",
            ),
            Self::Default => tr!(
                es: "valor por defecto, porque Windows no está en español ni en inglés",
                en: "the default, because Windows is in neither Spanish nor English",
            ),
        })
    }
}

/// Fuente que no se pudo usar. El texto se arma al mostrarlo, cuando ya se sabe en qué idioma.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LanguageWarning {
    UnknownVariable(String),
    UnreadableConfig(PathBuf, String),
    UnknownConfigValue(PathBuf, String),
}

impl fmt::Display for LanguageWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&match self {
            Self::UnknownVariable(value) => tr!(
                es: "Se ignora {LANGUAGE_ENV}={value}: usa es o en.",
                en: "Ignoring {LANGUAGE_ENV}={value}: use es or en.",
            ),
            Self::UnreadableConfig(path, why) => tr!(
                es: "Se ignora el idioma de {}: {why}.",
                en: "Ignoring the language in {}: {why}.",
                path.display(),
            ),
            Self::UnknownConfigValue(path, value) => tr!(
                es: "Se ignora \"{CONFIG_KEY}\": {value} en {}: usa \"es\" o \"en\".",
                en: "Ignoring \"{CONFIG_KEY}\": {value} in {}: use \"es\" or \"en\".",
                path.display(),
            ),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageChoice {
    pub language: Language,
    pub source: LanguageSource,
    pub warnings: Vec<LanguageWarning>,
}

/// Elige el idioma del proceso y avisa por stderr de las fuentes que no se pudieron usar.
pub fn init() {
    let choice = detect();
    set_current(choice.language);
    for warning in &choice.warnings {
        // `eprintln!` entra en pánico si el cliente MCP ya cerró stderr.
        let _ = writeln!(io::stderr(), "cad2bambu: {warning}");
    }
}

pub fn detect() -> LanguageChoice {
    let variable = env::var_os(LANGUAGE_ENV).map(|value| value.to_string_lossy().into_owned());
    resolve(
        variable.as_deref(),
        config_path().as_deref(),
        sys_locale::get_locale().as_deref(),
    )
}

fn resolve(variable: Option<&str>, config: Option<&Path>, locale: Option<&str>) -> LanguageChoice {
    let mut warnings = Vec::new();
    let (language, source) = from_variable(variable, &mut warnings)
        .or_else(|| from_config(config?, &mut warnings))
        .or_else(|| {
            let locale = locale?;
            let language = Language::from_locale(locale)?;
            Some((language, LanguageSource::Windows(locale.to_string())))
        })
        .unwrap_or((Language::En, LanguageSource::Default));
    LanguageChoice {
        language,
        source,
        warnings,
    }
}

fn from_variable(
    value: Option<&str>,
    warnings: &mut Vec<LanguageWarning>,
) -> Option<(Language, LanguageSource)> {
    let value = value.filter(|value| !value.trim().is_empty())?;
    let language = Language::from_code(value);
    if language.is_none() {
        warnings.push(LanguageWarning::UnknownVariable(value.to_string()));
    }
    Some((language?, LanguageSource::Environment))
}

fn from_config(
    path: &Path,
    warnings: &mut Vec<LanguageWarning>,
) -> Option<(Language, LanguageSource)> {
    let config = match read_config(path) {
        Ok(config) => config,
        Err(why) => {
            warnings.push(LanguageWarning::UnreadableConfig(path.to_path_buf(), why));
            return None;
        }
    };
    let value = config.get(CONFIG_KEY)?;
    let language = value.as_str().and_then(Language::from_code);
    if language.is_none() {
        let value = value.to_string();
        warnings.push(LanguageWarning::UnknownConfigValue(
            path.to_path_buf(),
            value,
        ));
    }
    Some((language?, LanguageSource::Config(path.to_path_buf())))
}

/// Cambia solo el idioma de `config.json`; las demás claves se conservan.
pub fn save_language(path: &Path, language: Language) -> Result<(), CoreError> {
    save_key(path, CONFIG_KEY, language.code().into(), |why| {
        tr!(
            es: "No se pudo guardar el idioma en {}. {why}",
            en: "Could not save the language to {}. {why}",
            path.display(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;
    use crate::config::CONFIG_FILE;
    use serde_json::Value;
    use std::fs;
    use tempfile::TempDir;

    fn config(dir: &TempDir, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(CONFIG_FILE);
        fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn variable_then_config_then_windows_then_english() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, br#"{"language":"es"}"#);
        let missing = dir.path().join("no-existe.json");
        let windows = |locale: &str| LanguageSource::Windows(locale.into());
        let file = LanguageSource::Config(path.clone());
        for (variable, config, locale, language, source) in [
            (
                Some("en"),
                &path,
                Some("es-MX"),
                Language::En,
                LanguageSource::Environment,
            ),
            (
                Some(" ES "),
                &missing,
                Some("en-US"),
                Language::Es,
                LanguageSource::Environment,
            ),
            (None, &path, Some("en-US"), Language::Es, file.clone()),
            (Some(""), &path, Some("en-US"), Language::Es, file),
            (
                None,
                &missing,
                Some("es-419"),
                Language::Es,
                windows("es-419"),
            ),
            (None, &missing, Some("es"), Language::Es, windows("es")),
            (
                None,
                &missing,
                Some("en-GB"),
                Language::En,
                windows("en-GB"),
            ),
            (
                None,
                &missing,
                Some("fr-FR"),
                Language::En,
                LanguageSource::Default,
            ),
            (None, &missing, None, Language::En, LanguageSource::Default),
        ] {
            let choice = resolve(variable, Some(config), locale);
            assert_eq!((choice.language, choice.source), (language, source));
            assert_eq!(choice.warnings, []);
        }
        assert_eq!(resolve(None, None, Some("es")).language, Language::Es);
    }

    #[test]
    fn a_source_that_cannot_be_used_is_reported_and_the_next_one_decides() {
        let dir = TempDir::new().unwrap();
        for (bytes, clue) in [
            (&b"{\"language\": \"fr\"}"[..], "\"fr\""),
            (b"{\"language\": 7}", "7"),
            (b"{language: es}", "line 1"),
            (b"[\"es\"]", "map"),
            (b"{\"language\": \"es\xF1\"}", "UTF-8"),
        ] {
            let path = config(&dir, bytes);
            let choice = resolve(None, Some(&path), Some("es-ES"));
            assert_eq!(choice.language, Language::Es);
            assert_eq!(choice.source, LanguageSource::Windows("es-ES".into()));
            let [warning] = &choice.warnings[..] else {
                panic!("un aviso para {bytes:?}: {:?}", choice.warnings);
            };
            for (language, start) in [(Language::Es, "Se ignora"), (Language::En, "Ignoring")] {
                let _language = use_in_this_thread(language);
                let text = warning.to_string();
                assert!(text.starts_with(start) && text.contains(clue), "{text}");
                assert!(text.contains(CONFIG_FILE), "{text}");
            }
        }

        let path = config(&dir, br#"{"language":"en"}"#);
        let choice = resolve(Some("francés"), Some(&path), Some("es-ES"));
        assert_eq!(choice.language, Language::En);
        assert_eq!(
            choice.warnings,
            [LanguageWarning::UnknownVariable("francés".into())]
        );
    }

    #[test]
    fn a_config_without_language_is_not_an_error() {
        let dir = TempDir::new().unwrap();
        for bytes in [&b"{\"otra\": 1}"[..], b"", b"\xEF\xBB\xBF"] {
            let choice = resolve(None, Some(&config(&dir, bytes)), Some("es-ES"));
            assert_eq!(choice.source, LanguageSource::Windows("es-ES".into()));
            assert_eq!(choice.warnings, []);
        }
        let with_bom = config(&dir, b"\xEF\xBB\xBF{\"language\":\"es\"}");
        assert_eq!(
            resolve(None, Some(&with_bom), Some("en-US")).language,
            Language::Es
        );
    }

    #[test]
    fn saving_keeps_the_other_keys_and_writes_utf8_without_bom() {
        let dir = TempDir::new().unwrap();
        let path = config(
            &dir,
            "\u{feff}{\"language\":\"en\",\"diseñador\":{\"año\":2026}}".as_bytes(),
        );
        save_language(&path, Language::Es).unwrap();
        let bytes = fs::read(&path).unwrap();
        assert_eq!(bytes[0], b'{', "sin BOM");
        let saved: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"language": "es", "diseñador": {"año": 2026}})
        );
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1, "sin restos");

        let new = dir.path().join("nuevo.json");
        save_language(&new, Language::En).unwrap();
        assert_eq!(resolve(None, Some(&new), None).language, Language::En);
    }

    #[test]
    fn saving_never_destroys_a_file_it_cannot_read() {
        let dir = TempDir::new().unwrap();
        let path = config(&dir, b"{\"language\": \"es\", ");
        for (language, start) in [(Language::Es, "No se pudo"), (Language::En, "Could not")] {
            let _language = use_in_this_thread(language);
            let err = save_language(&path, language).unwrap_err();
            assert_eq!(err.code, ErrorCode::ConfigError);
            assert!(err.message.starts_with(start), "{err}");
        }
        assert_eq!(fs::read(&path).unwrap(), b"{\"language\": \"es\", ");
    }

    #[test]
    fn tr_interpolates_in_both_languages_and_keeps_every_accent() {
        let name = "Cajón";
        let text = |language| {
            let _language = use_in_this_thread(language);
            tr!(
                es: "¿{name}? ¡{0} listo! áéíóúñ {1:.1}",
                en: "{name} ready: {0} {1:.1}",
                "ñandú",
                1.25,
            )
        };
        assert_eq!(text(Language::Es), "¿Cajón? ¡ñandú listo! áéíóúñ 1.2");
        assert_eq!(text(Language::En), "Cajón ready: ñandú 1.2");
        assert_eq!(current(), Language::En, "el idioma del hilo se restaura");
    }
}
