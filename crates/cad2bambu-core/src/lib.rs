use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

mod brim;
pub mod cad;
mod cad_cli;
pub mod cad_guard;
mod cad_server;
mod cad_watch;
mod callouts;
pub mod config;
pub mod converter;
mod dfm;
pub mod engine;
mod expected;
pub mod extruders;
pub mod filaments;
mod fit_test;
mod fits;
pub mod handoff;
pub mod history;
pub mod job;
pub mod lang;
mod local_path;
mod logo;
pub mod manifest;
mod materials;
mod measure;
mod mesh;
pub mod notifier;
mod overlap;
mod part;
mod person_files;
mod placement;
mod pockets;
mod prepare;
mod process;
pub mod profiles;
pub mod progress;
pub mod settings;
mod slicer;
mod state;
mod strength;
mod temp_dirs;
mod threemf;
pub mod toolchain;
#[cfg(windows)]
pub mod update;
mod validation;

pub use cad::{GeometryInspection, build_and_validate_script, inspect_3mf_geometry};
pub use cad_server::{CadServerStop, guard_cad_job, stop_owned_cad_server};
pub use callouts::{PartMeasure, Side, View};
pub use converter::{convert_for_printer, parse_slice_summary, validate_layer_height};
pub use engine::{ConversionEngine, LocalConversionEngine};
pub use expected::validate_expected_geometry;
pub use extruders::{ItemExtruders, plan_item_extruders};
pub use fit_test::{
    FitConditions, FitFeel, FitRecord, FitTest, FitTestPlan, KnownFit, plan_fit_test,
    record_fit_test, save_fit_result,
};
pub use fits::{ExpectedDistance, ExpectedFit};
pub use job::{JobLease, unless_cancelled, validate_job_name};
pub use lang::Language;
pub use local_path::local_path;
pub use logo::{LogoReport, LogoRequest, LogoZone, inspect_logo};
pub use manifest::{JobManifest, MANIFEST_SCHEMA_VERSION, ManifestFiles, ManifestPrinter};
pub use materials::MATERIALS;
pub use measure::{FitShape, Profile};
pub use notifier::{
    NoopNotifier, Notice, NoticeKind, Notifier, WindowsToastNotifier, deliver_notice,
    select_notifier,
};
pub use part::{InspectedPart, PartRequest, PartUnit, inspect_part};
pub use prepare::{CAD_FIRST_USE_MB, is_cad_prepared, prepare_cad};
pub use profiles::{FlattenedBambuProfiles, flatten_bambu_profiles, validate_filament_colors};
pub use strength::Strength;
pub use temp_dirs::is_job_running;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ErrorCode {
    InvalidInput,
    /// Otro trabajo usa la misma carpeta.
    Busy,
    ToolNotFound,
    ProcessFailed,
    ProcessTimeout,
    ValidationFailed,
    ArchiveError,
    ConfigError,
    IoError,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CoreError {
    pub code: ErrorCode,
    pub message: String,
    pub remedy: String,
}

impl CoreError {
    pub fn new(code: ErrorCode, message: impl Into<String>, remedy: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            remedy: remedy.into(),
        }
    }
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&tr!(
            es: "{} (Acción sugerida: {})",
            en: "{} (Suggested action: {})",
            self.message,
            self.remedy,
        ))
    }
}

impl std::error::Error for CoreError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrinterSpec {
    pub model_name: String,
    pub nozzle_mm: f64,
    pub bed_width_mm: f64,
    pub bed_depth_mm: f64,
    pub bed_height_mm: f64,
    pub machine_profile_name: String,
    pub process_profile_name: String,
    pub filament_profile_name: String,
    pub plate_name: String,
}

impl PrinterSpec {
    pub fn bambu_p2s_default() -> Self {
        Self {
            model_name: "Bambu Lab P2S".into(),
            nozzle_mm: 0.4,
            bed_width_mm: 256.0,
            bed_depth_mm: 256.0,
            bed_height_mm: 256.0,
            machine_profile_name: "Bambu Lab P2S 0.4 nozzle".into(),
            process_profile_name: "0.20mm Standard @BBL P2S".into(),
            filament_profile_name: "Bambu PLA Basic @BBL P2S".into(),
            plate_name: "Textured PEI Plate".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolchainPaths {
    pub cad_exe: PathBuf,
    /// Carpeta del `uv` empaquetado: `cad` la mira antes que cualquier otro uv de la PC.
    #[serde(default)]
    pub uv_install_dir: Option<PathBuf>,
    #[serde(default)]
    pub uv_python_dir: Option<PathBuf>,
    pub uv_tool_dir: Option<PathBuf>,
    pub uv_cache_dir: Option<PathBuf>,
    pub uv_tool_bin_dir: Option<PathBuf>,
    pub bambu_studio_exe: PathBuf,
    pub bambu_profiles_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelBuildRequest {
    pub script_path: PathBuf,
    pub output_dir: PathBuf,
    pub job_name: String,
    pub printer: PrinterSpec,
    /// Medidas y cuerpos separados que pidió la persona; `None` no se comprueba.
    #[serde(default)]
    pub expected_size_mm: Option<[f64; 3]>,
    #[serde(default)]
    pub expected_bodies: Option<usize>,
    /// Agujeros y espigas que encajan con otra pieza, uno por cada uno; vacío no se comprueba.
    #[serde(default)]
    pub expected_fits: Vec<ExpectedFit>,
    #[serde(default)]
    pub expected_distances: Vec<ExpectedDistance>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelValidationReport {
    pub passed: bool,
    pub object_count: usize,
    pub object_names: Vec<String>,
    /// Cuerpos separados de la malla, sin contar cavidades internas.
    #[serde(default)]
    pub body_count: usize,
    pub bounds_mm: Option<[f64; 3]>,
    pub fits_bed: bool,
    pub snapshot_paths: Vec<PathBuf>,
    /// Agujeros y espigas con la letra que llevan en las vistas.
    #[serde(default)]
    pub measures: Vec<PartMeasure>,
    /// Los que no caben en las vistas y se quedan sin letra.
    #[serde(default)]
    pub unlettered: usize,
    pub findings: Vec<String>,
    pub source_3mf: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConvertRequest {
    #[serde(default)]
    pub job_id: Option<String>,
    pub source_3mf: PathBuf,
    pub output_dir: PathBuf,
    pub job_name: String,
    pub filament_colors: Vec<String>,
    pub layer_height_mm: Option<f64>,
    #[serde(default)]
    pub strength: Strength,
    pub printer: PrinterSpec,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FilamentUsage {
    pub filament_id: u32,
    pub filament_type: String,
    pub hex_color: String,
    pub used_grams: f64,
    pub used_meters: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SliceSummary {
    pub estimated_seconds: u64,
    pub total_weight_grams: f64,
    pub filament_changes: u32,
    pub filaments: Vec<FilamentUsage>,
    pub warnings: Vec<String>,
    pub printer_model_id: String,
    pub filament_maps: String,
}

impl ModelValidationReport {
    /// Una línea por cada letra de las vistas.
    pub fn measure_lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self.measures.iter().map(PartMeasure::text).collect();
        if self.unlettered > 0 {
            lines.push(tr!(
                es: "Sin letra: {} agujeros o espigas más, de otras medidas",
                en: "Without a letter: {} more holes or pegs, of other sizes",
                self.unlettered,
            ));
        }
        lines
    }
}

/// Un 0 del laminado nunca es una medida: o no se pudo leer o no llega a lo que se muestra.
pub fn slice_amount_text(value: f64, unit: &str) -> String {
    if value > 0.0 {
        format!("{value:.2} {unit}")
    } else {
        tr!(es: "sin dato", en: "no data")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversionDeliverable {
    pub job_id: String,
    pub manifest_json: PathBuf,
    pub project_3mf: PathBuf,
    pub sliced_gcode_3mf: PathBuf,
    pub preview_png: Option<PathBuf>,
    pub is_multicolor: bool,
    pub summary: SliceSummary,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::use_in_this_thread;

    #[test]
    fn errors_read_as_one_sentence_in_each_language() {
        for (language, expected) in [
            (
                Language::Es,
                "job_name inválido (\"CON\"): es un nombre reservado de Windows. \
                 (Acción sugerida: Usa un nombre simple, por ejemplo 'caja_tornillos': letras, \
                 números, espacios, guiones o puntos.)",
            ),
            (
                Language::En,
                "Invalid job_name (\"CON\"): it is a name reserved by Windows. \
                 (Suggested action: Use a simple name, for example 'screw_box': letters, numbers, \
                 spaces, hyphens or periods.)",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(validate_job_name("CON").unwrap_err().to_string(), expected);
        }
    }

    #[test]
    fn default_p2s_spec_matches_bed_and_nozzle() {
        let spec = PrinterSpec::bambu_p2s_default();
        assert_eq!(spec.bed_width_mm, 256.0);
        assert_eq!(spec.bed_depth_mm, 256.0);
        assert!((spec.nozzle_mm - 0.4).abs() < f64::EPSILON);
    }
}
