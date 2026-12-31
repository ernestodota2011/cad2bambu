use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use cad2bambu_core::history::RecentPiece;
use cad2bambu_core::{CoreError, ErrorCode, tr};
use serde::Serialize;

pub const SHOWN: usize = 20;

#[derive(Debug, PartialEq, Serialize)]
pub struct PieceCard {
    /// La carpeta. La ventana la devuelve para abrir la pieza y aquí se busca en el historial.
    pub id: String,
    pub name: String,
    pub size_mm: Option<[f64; 3]>,
    pub colors: Vec<String>,
}

impl From<&RecentPiece> for PieceCard {
    fn from(piece: &RecentPiece) -> Self {
        Self {
            id: piece.folder.to_string_lossy().into_owned(),
            name: readable_name(&piece.manifest.job_name),
            size_mm: piece.manifest.bounds_mm,
            colors: piece.manifest.filament_colors.clone(),
        }
    }
}

fn readable_name(job_name: &str) -> String {
    let words = job_name.replace(['-', '_'], " ");
    let mut letters = words.trim().chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => tr!(es: "Pieza sin nombre", en: "Unnamed part"),
    }
}

/// Solo se abre lo que está en el historial: la ventana no puede pedir otra carpeta.
pub fn find(pieces: Vec<RecentPiece>, id: &str) -> Result<RecentPiece, CoreError> {
    pieces
        .into_iter()
        .find(|piece| piece.folder.to_string_lossy() == id)
        .ok_or_else(|| missing(Path::new(id)))
}

/// Un archivo que nombra `manifest.json`, siempre dentro de la carpeta de la pieza.
pub fn file_of(piece: &RecentPiece, name: &str) -> Result<PathBuf, CoreError> {
    let path = piece.folder.join(name);
    let is_plain_name = Path::new(name).file_name() == Some(OsStr::new(name));
    if is_plain_name && path.is_file() {
        Ok(path)
    } else {
        Err(missing(&path))
    }
}

fn missing(path: &Path) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "Ya no está {}.", en: "{} is no longer there.", path.display()),
        tr!(
            es: "Si moviste la carpeta, ábrela desde su nuevo lugar. Si la borraste, pide la pieza otra vez a tu IA.",
            en: "If you moved the folder, open it from its new place. If you deleted it, ask your AI for the part again.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::Language;
    use cad2bambu_core::lang::use_in_this_thread;
    use serde_json::json;

    fn piece(folder: &Path) -> RecentPiece {
        let manifest = json!({
            "schema_version": 1, "job_id": "1", "job_name": "caja_con-tapa",
            "printer": {"model_name": "", "nozzle_mm": 0.4, "plate_name": "", "process_profile_name": ""},
            "filament_colors": ["#2C4187", "#DC5327"], "is_multicolor": true, "object_names": [],
            "bounds_mm": [114.0, 35.0, 15.0],
            "summary": {"estimated_seconds": 60, "total_weight_grams": 1.0, "filament_changes": 0,
                        "filaments": [], "warnings": [], "printer_model_id": "N7", "filament_maps": "1"},
            "files": {"source_3mf": "a", "project_3mf": "caja.3mf", "sliced_gcode_3mf": "b",
                      "preview_png": null, "extra_views": []},
        });
        RecentPiece {
            folder: folder.into(),
            finished_at_unix: 1,
            manifest: serde_json::from_value(manifest).unwrap(),
        }
    }

    #[test]
    fn a_card_shows_a_readable_name() {
        let card = PieceCard::from(&piece(Path::new(r"D:\piezas\ñandú")));
        assert_eq!(card.name, "Caja con tapa");
        assert_eq!(card.id, r"D:\piezas\ñandú");
        assert_eq!(card.size_mm, Some([114.0, 35.0, 15.0]));
    }

    #[test]
    fn a_part_without_a_name_still_has_a_title() {
        for (language, title) in [
            (Language::Es, "Pieza sin nombre"),
            (Language::En, "Unnamed part"),
        ] {
            let _language = use_in_this_thread(language);
            for job_name in ["", "   ", "\t\n", "_-_"] {
                assert_eq!(readable_name(job_name), title, "{job_name:?}");
            }
            assert_eq!(readable_name(" a "), "A");
        }
    }

    #[test]
    fn only_opens_folders_in_the_history() {
        let known = || vec![piece(Path::new(r"D:\piezas\caja"))];
        assert!(find(known(), r"D:\piezas\caja").is_ok());
        assert!(find(known(), r"C:\Windows").is_err());
    }

    #[test]
    fn a_manifest_cannot_point_outside_its_folder() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("caja");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("caja.3mf"), "x").unwrap();
        std::fs::write(dir.path().join("otro.exe"), "x").unwrap();
        let piece = piece(&folder);
        let outside = dir.path().join("otro.exe");
        assert!(file_of(&piece, "caja.3mf").is_ok());
        for name in ["../otro.exe", r"..\otro.exe", "no-existe.3mf", ""] {
            assert!(file_of(&piece, name).is_err(), "{name}");
        }
        assert!(file_of(&piece, &outside.to_string_lossy()).is_err());
    }
}
