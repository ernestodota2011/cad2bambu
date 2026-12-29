use crate::threemf::write_atomic;
use crate::{CoreError, ErrorCode, PrinterSpec, SliceSummary, tr};
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::Path;

pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Contenido de `manifest.json`. Los archivos van por nombre relativo a la carpeta del trabajo,
/// para que la carpeta se pueda mover o subir tal cual.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JobManifest {
    pub schema_version: u32,
    pub job_id: String,
    pub job_name: String,
    pub printer: ManifestPrinter,
    pub filament_colors: Vec<String>,
    pub is_multicolor: bool,
    pub object_names: Vec<String>,
    pub bounds_mm: Option<[f64; 3]>,
    pub summary: SliceSummary,
    pub files: ManifestFiles,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManifestPrinter {
    pub model_name: String,
    pub nozzle_mm: f64,
    pub plate_name: String,
    pub process_profile_name: String,
}

impl From<&PrinterSpec> for ManifestPrinter {
    fn from(spec: &PrinterSpec) -> Self {
        Self {
            model_name: spec.model_name.clone(),
            nozzle_mm: spec.nozzle_mm,
            plate_name: spec.plate_name.clone(),
            process_profile_name: spec.process_profile_name.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFiles {
    pub source_3mf: String,
    pub project_3mf: String,
    pub sliced_gcode_3mf: String,
    pub preview_png: Option<String>,
    pub extra_views: Vec<String>,
}

pub(crate) fn write_manifest(path: &Path, manifest: &JobManifest) -> Result<(), CoreError> {
    let text = serde_json::to_string_pretty(manifest).map_err(|e| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se pudo serializar manifest.json: {e}",
                en: "Could not serialize manifest.json: {e}",
            ),
            tr!(es: "Repite la conversión.", en: "Run the conversion again."),
        )
    })?;
    write_atomic(path, |file| {
        file.write_all(text.as_bytes())
            .map_err(crate::threemf::io_err)
    })
}

pub(crate) fn relative_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}
