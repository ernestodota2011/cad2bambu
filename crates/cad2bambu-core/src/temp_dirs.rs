//! Carpetas temporales que borra el siguiente trabajo si este proceso muere sin hacerlo.

use crate::threemf::io_err;
use crate::{CoreError, state};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};
use tempfile::Builder;
use uuid::Uuid;

const RECORDS_DIR: &str = "temp";
/// Extensión de una ficha a medio escribir.
const DRAFT: &str = "nueva";
/// Un programa que acaba de morir, o el antivirus, puede retener un archivo un momento.
const REMOVAL_TIMEOUT: Duration = Duration::from_secs(3);

/// Carpeta temporal anotada en una ficha de la carpeta de estado. El proceso tiene la ficha
/// bloqueada mientras vive y Windows la suelta si muere: una ficha suelta es de una carpeta
/// abandonada.
#[derive(Debug)]
pub(crate) struct TrackedDir {
    path: PathBuf,
    /// La ficha y su candado, que dura lo que el archivo abierto.
    record: Option<(PathBuf, File)>,
}

impl TrackedDir {
    pub fn create(prefix: &str, parent: &Path) -> Result<Self, CoreError> {
        Self::create_in(&state::dir()?, prefix, parent)
    }

    pub fn create_in(state: &Path, prefix: &str, parent: &Path) -> Result<Self, CoreError> {
        let path = Builder::new()
            .prefix(prefix)
            .tempdir_in(parent)
            .map_err(io_err)?
            .keep();
        let mut dir = Self { path, record: None };
        dir.record = Some(write_record(state, &dir.path).map_err(io_err)?);
        Ok(dir)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// La ficha, bloqueada mientras viva este proceso o hasta que se suelte la carpeta.
    pub fn record(&self) -> Option<&Path> {
        self.record.as_ref().map(|(path, _)| path.as_path())
    }

    /// Deja la carpeta en su sitio; la recoge el siguiente trabajo.
    pub fn abandon(mut self) {
        self.record = None;
        self.path = PathBuf::new();
    }
}

impl Drop for TrackedDir {
    fn drop(&mut self) {
        if self.path.as_os_str().is_empty() {
            return;
        }
        let started = Instant::now();
        while !removed(&self.path) {
            if started.elapsed() > REMOVAL_TIMEOUT {
                return;
            }
            sleep(Duration::from_millis(50));
        }
        if let Some((record, lock)) = self.record.take() {
            drop(lock);
            let _ = fs::remove_file(record);
        }
    }
}

/// Espera a que quien tiene bloqueada la ficha la suelte o muera.
pub(crate) fn wait_for_release(record: &Path) -> io::Result<()> {
    match OpenOptions::new().read(true).write(true).open(record) {
        Ok(file) => file.lock(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Si algún trabajo de cad2bambu sigue en marcha, de este proceso o de otro.
pub fn is_job_running() -> Result<bool, CoreError> {
    has_live_record(&state::dir()?).map_err(io_err)
}

/// Cuenta también los borradores: son de un trabajo que está empezando.
fn has_live_record(state: &Path) -> io::Result<bool> {
    let records = match fs::read_dir(state.join(RECORDS_DIR)) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        records => records?,
    };
    for record in records {
        // Una ficha que se borra entre medias es de un trabajo que acaba de terminar.
        let Ok(file) = File::open(record?.path()) else {
            continue;
        };
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(true),
            Err(TryLockError::Error(e)) => return Err(e),
        }
    }
    Ok(false)
}

/// Borra la carpeta. También es cierto si ya no existía.
pub(crate) fn removed(dir: &Path) -> bool {
    match fs::remove_dir_all(dir) {
        Ok(()) => true,
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

fn write_record(state: &Path, dir: &Path) -> io::Result<(PathBuf, File)> {
    let records = state.join(RECORDS_DIR);
    fs::create_dir_all(&records)?;
    let record = records.join(Uuid::new_v4().to_string());
    // Quien limpia no mira los borradores: así nunca ve una ficha nuestra sin bloquear.
    let draft = record.with_extension(DRAFT);
    let mut file = File::create_new(&draft)?;
    file.lock()?;
    file.write_all(dir.to_string_lossy().as_bytes())?;
    fs::rename(&draft, &record)?;
    Ok((record, file))
}

/// Pasa a `clean` cada carpeta abandonada. Mientras no responda que ya está limpia, su ficha queda
/// para el siguiente intento.
pub(crate) fn for_each_abandoned(state: &Path, mut clean: impl FnMut(&Path) -> bool) {
    let Ok(records) = fs::read_dir(state.join(RECORDS_DIR)) else {
        return;
    };
    for record in records.flatten().map(|entry| entry.path()) {
        if record.extension().is_some() {
            continue;
        }
        let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&record) else {
            continue;
        };
        if file.try_lock().is_err() {
            continue;
        }
        let mut dir = String::new();
        if file.read_to_string(&mut dir).is_ok() && clean(Path::new(&dir)) {
            drop(file);
            let _ = fs::remove_file(&record);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn abandoned(state: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for_each_abandoned(state, |dir| {
            found.push(dir.to_path_buf());
            false
        });
        found
    }

    #[test]
    fn only_the_folders_of_a_dead_process_are_offered_for_cleaning() {
        let root = TempDir::new().unwrap();
        let state = root.path().join("estado ñ");
        let alive = TrackedDir::create_in(&state, "cad2bambu-", root.path()).unwrap();
        let dead = TrackedDir::create_in(&state, "cad2bambu-", root.path()).unwrap();
        let left_behind = dead.path().to_path_buf();
        fs::write(left_behind.join("resto"), "x").unwrap();
        // Lo que queda cuando Windows cierra los archivos de un proceso que murió.
        dead.abandon();

        assert_eq!(abandoned(&state), [left_behind.as_path()]);
        assert_eq!(abandoned(&state).len(), 1, "sin limpiar, no se olvida");
        for_each_abandoned(&state, removed);
        assert!(!left_behind.exists());
        assert!(abandoned(&state).is_empty());

        assert!(alive.path().is_dir());
        let path = alive.path().to_path_buf();
        drop(alive);
        assert!(!path.exists());
        assert_eq!(fs::read_dir(state.join(RECORDS_DIR)).unwrap().count(), 0);
    }

    #[test]
    fn a_job_counts_as_running_only_while_its_process_holds_the_record() {
        let root = TempDir::new().unwrap();
        let state = root.path().join("estado");
        assert!(!has_live_record(&state).unwrap(), "nunca hubo trabajos");

        let job = TrackedDir::create_in(&state, "cad2bambu-", root.path()).unwrap();
        assert!(has_live_record(&state).unwrap());
        job.abandon();
        assert!(!has_live_record(&state).unwrap(), "el proceso murió");
        assert_eq!(abandoned(&state).len(), 1, "preguntar no limpia");

        let draft = state.join(RECORDS_DIR).join("otra").with_extension(DRAFT);
        let starting = File::create_new(draft).unwrap();
        starting.lock().unwrap();
        assert!(has_live_record(&state).unwrap(), "está empezando");
        drop(starting);
        assert!(!has_live_record(&state).unwrap());
    }
}
