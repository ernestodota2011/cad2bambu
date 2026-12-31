//! Las últimas piezas convertidas: de cada una, su carpeta y la fecha. Lo demás se lee de la carpeta.

use crate::job::{MANIFEST_FILE, absolute};
use crate::threemf::{io_err, write_atomic};
use crate::{CoreError, ErrorCode, JobManifest, state, tr};
use serde::{Deserialize, Serialize};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const HISTORY_FILE: &str = "pieces.json";
/// El candado va aparte porque `pieces.json` se reemplaza entero en cada escritura.
const LOCK_FILE: &str = "pieces.lock";
const MAX_PIECES: usize = 50;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentPiece {
    pub folder: PathBuf,
    pub finished_at_unix: u64,
    pub manifest: JobManifest,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    folder: PathBuf,
    finished_at_unix: u64,
}

pub fn record_piece(folder: &Path) -> Result<(), CoreError> {
    record_in(&state::dir()?, folder)
}

/// La más nueva primero. Las carpetas que no se pueden leer ahora se saltan sin olvidarlas.
pub fn recent_pieces(limit: usize) -> Result<Vec<RecentPiece>, CoreError> {
    recent_in(&state::dir()?, limit)
}

/// Anotar la pieza es accesorio: un fallo se informa por stderr y nunca altera el resultado del trabajo.
pub(crate) fn record_delivered(folder: &Path) {
    if let Err(err) = record_piece(folder) {
        warn(&tr!(
            es: "No se pudo anotar la pieza en el historial: {err}",
            en: "Could not add the part to the history: {err}",
        ));
    }
}

fn warn(message: &str) {
    // `eprintln!` entra en pánico si el cliente MCP ya cerró stderr.
    let _ = writeln!(io::stderr(), "cad2bambu: {message}");
}

fn record_in(state: &Path, folder: &Path) -> Result<(), CoreError> {
    let folder: PathBuf = absolute(folder)?.components().collect();
    let _lock = lock(state)?;
    let file = state.join(HISTORY_FILE);
    let mut entries = match read_entries(&file)? {
        Ok(entries) => entries,
        Err(why) => {
            let aside = state.join(format!("pieces.damaged-{}.json", Uuid::new_v4().simple()));
            fs::rename(&file, &aside).map_err(io_err)?;
            warn(&tr!(
                es: "El historial de piezas estaba dañado ({why}). Quedó en {} y se empieza uno nuevo.",
                en: "The piece history was damaged ({why}). It was kept in {} and a new one is started.",
                aside.display(),
            ));
            Vec::new()
        }
    };
    // Windows no distingue mayúsculas en los nombres de carpeta.
    let key = |folder: &Path| folder.to_string_lossy().to_lowercase();
    entries.retain(|entry| key(&entry.folder) != key(&folder));
    let finished_at_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    entries.insert(
        0,
        Entry {
            folder,
            finished_at_unix,
        },
    );
    entries.truncate(MAX_PIECES);
    write_atomic(&file, |out| {
        serde_json::to_writer_pretty(out, &entries).map_err(|e| io_err(e.into()))
    })
}

fn recent_in(state: &Path, limit: usize) -> Result<Vec<RecentPiece>, CoreError> {
    let file = state.join(HISTORY_FILE);
    // Con el candado, porque Windows no deja reemplazar un archivo mientras se está leyendo.
    let entries = {
        let _lock = lock(state)?;
        read_entries(&file)?.map_err(|why| {
            CoreError::new(
                ErrorCode::ConfigError,
                tr!(
                    es: "El historial de piezas {} está dañado: {why}",
                    en: "The history of parts in {} is damaged: {why}",
                    file.display(),
                ),
                tr!(
                    es: "Bórralo o cámbiale el nombre; la próxima conversión también lo aparta y empieza uno nuevo. Tus piezas siguen en sus carpetas.",
                    en: "Delete it or change its name; the next conversion also sets it aside and starts a new one. Your parts are still in their folders.",
                ),
            )
        })?
    };
    let pieces = entries.into_iter().filter_map(|entry| {
        let manifest = fs::read(entry.folder.join(MANIFEST_FILE)).ok()?;
        Some(RecentPiece {
            manifest: serde_json::from_slice(&manifest).ok()?,
            folder: entry.folder,
            finished_at_unix: entry.finished_at_unix,
        })
    });
    Ok(pieces.take(limit).collect())
}

/// El error de dentro es un archivo que se pudo leer pero no se entiende.
fn read_entries(file: &Path) -> Result<serde_json::Result<Vec<Entry>>, CoreError> {
    match fs::read(file) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Ok(Vec::new())),
        Err(e) => Err(io_err(e)),
    }
}

/// Espera a quien lo tenga. Windows lo suelta aunque ese proceso muera.
fn lock(state: &Path) -> Result<File, CoreError> {
    fs::create_dir_all(state).map_err(io_err)?;
    let file = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join(LOCK_FILE))
        .map_err(io_err)?;
    file.lock().map_err(io_err)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::JobLease;
    use crate::lang::{Language, use_in_this_thread};
    use crate::manifest::write_manifest;
    use crate::{ErrorCode, ManifestFiles, PrinterSpec, SliceSummary};
    use std::fs;
    use tempfile::TempDir;

    fn manifest(name: &str) -> JobManifest {
        JobManifest {
            schema_version: crate::MANIFEST_SCHEMA_VERSION,
            job_id: "trabajo".into(),
            job_name: name.into(),
            printer: (&PrinterSpec::bambu_p2s_default()).into(),
            filament_colors: vec!["#4A6FA5".into()],
            is_multicolor: false,
            object_names: Vec::new(),
            bounds_mm: None,
            summary: SliceSummary {
                estimated_seconds: 60,
                total_weight_grams: 1.0,
                filament_changes: 0,
                filaments: Vec::new(),
                warnings: Vec::new(),
                printer_model_id: "N7".into(),
                filament_maps: "1".into(),
            },
            files: ManifestFiles {
                source_3mf: format!("{name}.cad.3mf"),
                project_3mf: format!("{name}.3mf"),
                sliced_gcode_3mf: format!("{name}.gcode.3mf"),
                preview_png: None,
                extra_views: Vec::new(),
            },
        }
    }

    /// La carpeta que deja una conversión terminada.
    fn piece(root: &Path, name: &str) -> PathBuf {
        let folder = root.join(name);
        fs::create_dir_all(&folder).unwrap();
        write_manifest(&folder.join("manifest.json"), &manifest(name)).unwrap();
        folder
    }

    fn listed(state: &Path, limit: usize) -> Vec<String> {
        let pieces = recent_in(state, limit).unwrap();
        pieces.into_iter().map(|p| p.manifest.job_name).collect()
    }

    #[test]
    fn the_newest_comes_first_without_repeating_a_folder_and_at_most_fifty() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("estado ñ");
        assert!(listed(&state, 10).is_empty());
        for n in 0..52 {
            record_in(&state, &piece(tmp.path(), &format!("piñón{n}"))).unwrap();
        }
        let all = listed(&state, 100);
        assert_eq!(all.len(), 50);
        assert_eq!((all[0].as_str(), all[49].as_str()), ("piñón51", "piñón2"));
        assert_eq!(listed(&state, 2), ["piñón51", "piñón50"]);

        // Windows no distingue mayúsculas: es la misma carpeta.
        record_in(&state, &tmp.path().join("PIÑÓN10")).unwrap();
        let all = listed(&state, 100);
        assert_eq!(all.len(), 50);
        assert_eq!((all[0].as_str(), all[1].as_str()), ("piñón10", "piñón51"));
        assert_eq!(all.iter().filter(|name| *name == "piñón10").count(), 1);
        assert!(recent_in(&state, 1).unwrap()[0].finished_at_unix > 1_700_000_000);
    }

    #[test]
    fn a_folder_that_is_gone_or_unreadable_is_skipped_and_kept() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("estado");
        let names = ["buena", "movida", "rota"];
        let folders = names.map(|name| piece(tmp.path(), name));
        for folder in &folders {
            record_in(&state, folder).unwrap();
        }
        let elsewhere = tmp.path().join("en otro disco");
        fs::rename(&folders[1], &elsewhere).unwrap();
        fs::write(folders[2].join("manifest.json"), "{").unwrap();
        let saved = fs::read(state.join(HISTORY_FILE)).unwrap();
        assert_eq!(
            listed(&state, 1),
            ["buena"],
            "el límite cuenta las legibles"
        );
        assert_eq!(fs::read(state.join(HISTORY_FILE)).unwrap(), saved);

        fs::rename(&elsewhere, &folders[1]).unwrap();
        assert_eq!(listed(&state, 10), ["movida", "buena"]);
    }

    #[test]
    fn a_damaged_history_is_reported_when_listing_and_set_aside_when_recording() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().to_path_buf();
        let file = state.join(HISTORY_FILE);
        let folder = piece(tmp.path(), "caja");
        for damaged in [&b"[{\"folder\": "[..], b"{\"otra\": 1}"] {
            fs::write(&file, damaged).unwrap();
            for (language, start, remedy) in [
                (Language::Es, "El historial", "nombre"),
                (Language::En, "The history", "name"),
            ] {
                let _language = use_in_this_thread(language);
                let err = recent_in(&state, 10).unwrap_err();
                assert_eq!(err.code, ErrorCode::ConfigError);
                assert!(err.message.starts_with(start), "{err}");
                assert!(err.message.contains(HISTORY_FILE), "{err}");
                assert!(err.remedy.contains(remedy), "{err}");
            }
            assert_eq!(fs::read(&file).unwrap(), damaged, "listar no lo toca");
            record_in(&state, &folder).unwrap();
            assert_eq!(listed(&state, 10), ["caja"]);
        }
        let mut aside: Vec<Vec<u8>> = fs::read_dir(&state)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.to_string_lossy().contains("pieces.damaged-"))
            .map(|path| fs::read(path).unwrap())
            .collect();
        aside.sort();
        assert_eq!(aside, [&b"[{\"folder\": "[..], b"{\"otra\": 1}"]);
    }

    #[test]
    fn simultaneous_records_lose_nothing() {
        let tmp = TempDir::new().unwrap();
        let state = tmp.path().join("estado");
        let folders: Vec<_> = (0..40)
            .map(|n| piece(tmp.path(), &format!("p{n}")))
            .collect();
        // Cada hilo abre su propio candado, como haría otro proceso.
        std::thread::scope(|scope| {
            for folder in &folders {
                scope.spawn(|| record_in(&state, folder).unwrap());
                scope.spawn(|| recent_in(&state, 50).unwrap());
            }
        });
        assert_eq!(listed(&state, 100).len(), 40);
    }

    fn was_recorded(folder: &Path) -> bool {
        let state = state::dir().unwrap();
        let _lock = lock(&state).unwrap();
        let text = fs::read_to_string(state.join(HISTORY_FILE)).unwrap_or_default();
        text.contains(&serde_json::to_string(folder).unwrap())
    }

    #[tokio::test]
    async fn only_a_job_that_delivered_a_conversion_is_recorded() {
        let tmp = TempDir::new().unwrap();
        let out = tmp.path();

        let mut job = JobLease::open(out, "solo_modelo").unwrap();
        let layout = job.layout().clone();
        fs::write(job.start().unwrap().staged(&layout.cad_3mf), "modelo").unwrap();
        job.publish().await.unwrap();
        assert!(!was_recorded(&layout.dir));

        let mut job = JobLease::open(out, "a_medias").unwrap();
        let layout = job.layout().clone();
        let blocked = layout.dir.join("a_medias.png");
        fs::create_dir_all(blocked.join("x")).unwrap();
        let stage = job.start().unwrap();
        fs::write(stage.staged(&blocked), "vista").unwrap();
        write_manifest(&stage.staged(&layout.manifest_json), &manifest("a_medias")).unwrap();
        job.publish().await.unwrap_err();
        assert!(!was_recorded(&layout.dir));

        let mut job = JobLease::open(out, "entregada").unwrap();
        let layout = job.layout().clone();
        let stage = job.start().unwrap();
        write_manifest(&stage.staged(&layout.manifest_json), &manifest("entregada")).unwrap();
        assert!(!was_recorded(&layout.dir), "todavía no está publicada");
        job.publish().await.unwrap();
        assert!(was_recorded(&layout.dir));
    }
}
