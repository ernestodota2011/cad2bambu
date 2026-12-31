use crate::threemf::{io_err, write_atomic};
use crate::{CoreError, ErrorCode, tr};
use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::{env, fs, io};

pub(crate) const CONFIG_FILE: &str = "config.json";

/// La ventana puede guardar dos ajustes a la vez: sin turno, uno borraría el otro.
static SAVING: Mutex<()> = Mutex::new(());

/// `config.json` vive junto al ejecutable: ahí lo deja el instalador.
pub fn config_path() -> Option<PathBuf> {
    Some(env::current_exe().ok()?.parent()?.join(CONFIG_FILE))
}

pub(crate) fn read_config(path: &Path) -> Result<Map<String, Value>, String> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(e.to_string()),
    };
    let text = raw.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    serde_json::from_str(text).map_err(|e| e.to_string())
}

pub(crate) fn unreadable(path: &Path, why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "No se pudo leer {}: {why}", en: "Could not read {}: {why}", path.display()),
        tr!(
            es: "Corrige el archivo o bórralo y repite.",
            en: "Fix the file, or delete it, and try again.",
        ),
    )
}

/// Cambia solo una clave de `config.json`; las demás se conservan.
pub(crate) fn save_key(
    path: &Path,
    key: &str,
    value: Value,
    not_saved: impl FnOnce(&str) -> String,
) -> Result<(), CoreError> {
    let _turn = SAVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut config = read_config(path).map_err(|why| unreadable(path, &why))?;
    config.insert(key.into(), value);
    write_atomic(path, |file| {
        writeln!(file, "{:#}", Value::Object(config)).map_err(io_err)
    })
    .map_err(|e| CoreError::new(e.code, not_saved(&e.message), e.remedy))
}
