use crate::cad_server::lock_within;
use crate::threemf::{io_err, write_atomic};
use crate::{CoreError, ErrorCode, state, tr};
use serde_json::{Map, Value};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{env, fs, io};

pub(crate) const CONFIG_FILE: &str = "config.json";

/// Guardar toma milisegundos: quien tarda más está colgado.
const SAVE_TIMEOUT: Duration = Duration::from_secs(5);

/// Donde se guardan los ajustes de la persona, para todas sus apps de IA.
pub fn config_path() -> Option<PathBuf> {
    Some(state::dir().ok()?.join(CONFIG_FILE))
}

/// El archivo que vale ahora: hasta que se guarda algo, el que la 0.6.4 y anteriores dejaban junto al
/// ejecutable. Si no se puede saber si está, se intenta leer: el fallo se dice, no se da por vacío.
/// Se decide en cada lectura, porque otro proceso puede guardar mientras este sigue abierto.
fn in_use(path: &Path) -> PathBuf {
    let before = || Some(env::current_exe().ok()?.parent()?.join(CONFIG_FILE));
    if config_path().as_deref() == Some(path)
        && matches!(path.try_exists(), Ok(false))
        && let Some(before) = before()
        && !matches!(before.try_exists(), Ok(false))
    {
        return before;
    }
    path.to_path_buf()
}

/// Los ajustes y el archivo del que salen, que es el que hay que nombrar si algo está mal.
pub(crate) fn read_config(path: &Path) -> (PathBuf, Result<Map<String, Value>, String>) {
    let path = in_use(path);
    let read = read_file(&path);
    (path, read)
}

fn read_file(path: &Path) -> Result<Map<String, Value>, String> {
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

/// La ventana, una app de IA y el instalador pueden guardar a la vez: sin turno, uno borraría lo del otro.
pub(crate) fn take_turn() -> Result<fs::File, CoreError> {
    let dir = state::dir()?;
    fs::create_dir_all(&dir).map_err(io_err)?;
    lock_within(&dir.join("config.lock"), SAVE_TIMEOUT)?.ok_or_else(|| {
        CoreError::new(
            ErrorCode::Busy,
            tr!(
                es: "Otro cad2bambu lleva demasiado tiempo guardando sus ajustes.",
                en: "Another cad2bambu has been saving its settings for too long.",
            ),
            tr!(
                es: "Espera un momento y repite. Si sigue igual, reinicia la PC.",
                en: "Wait a moment and try again. If nothing changes, restart the PC.",
            ),
        )
    })
}

/// Cambia solo una clave de `config.json`; las demás se conservan.
pub(crate) fn save_key(
    path: &Path,
    key: &str,
    value: Value,
    not_saved: impl FnOnce(&str) -> String,
) -> Result<(), CoreError> {
    let _turn = take_turn()?;
    let (current, config) = read_config(path);
    let mut config = config.map_err(|why| unreadable(&current, &why))?;
    config.insert(key.into(), value);
    write_atomic(path, |file| {
        writeln!(file, "{:#}", Value::Object(config)).map_err(io_err)
    })
    .map_err(|e| CoreError::new(e.code, not_saved(&e.message), e.remedy))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;
    use tempfile::TempDir;

    #[test]
    fn a_setting_saved_by_another_process_meanwhile_is_kept() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(CONFIG_FILE);
        let other_process = take_turn().unwrap();
        thread::scope(|scope| {
            let saving = scope.spawn(|| save_key(&path, "mine", 1.into(), str::to_owned));
            thread::sleep(Duration::from_millis(300));
            assert!(!saving.is_finished(), "no esperó su turno");
            fs::write(&path, r#"{"theirs": 2}"#).unwrap();
            drop(other_process);
            saving.join().unwrap().unwrap();
        });
        let saved = Value::Object(read_config(&path).1.unwrap());
        assert_eq!(saved, serde_json::json!({"theirs": 2, "mine": 1}));
    }
}
