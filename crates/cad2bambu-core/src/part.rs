//! Mira una pieza que ya existe antes de modificarla: medidas, cuerpos, agujeros y vistas.

use crate::cad::build_and_validate_script;
use crate::person_files::require_file;
use crate::threemf::io_err;
use crate::{CoreError, ModelBuildRequest, ModelValidationReport, PrinterSpec, ToolchainPaths, tr};
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

const JOB_NAME: &str = "pieza";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PartUnit {
    #[default]
    Millimeters,
    Centimeters,
    Meters,
    Inches,
}

impl PartUnit {
    /// Como lo escribe un script en `load_part`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Millimeters => "mm",
            Self::Centimeters => "cm",
            Self::Meters => "m",
            Self::Inches => "in",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartRequest {
    pub path: PathBuf,
    /// Solo cuenta en un STL, que no dice la suya.
    pub unit: PartUnit,
}

/// Las vistas se borran con él.
#[derive(Debug)]
pub struct InspectedPart {
    pub report: ModelValidationReport,
    _folder: Option<TempDir>,
}

impl InspectedPart {
    pub fn new(report: ModelValidationReport, folder: Option<TempDir>) -> Self {
        Self {
            report,
            _folder: folder,
        }
    }
}

pub async fn inspect_part(
    toolchain: &ToolchainPaths,
    req: &PartRequest,
) -> Result<InspectedPart, CoreError> {
    require_file(&req.path)?;
    let folder = TempDir::new().map_err(io_err)?;
    let script = folder.path().join("original.py");
    fs::write(&script, script_for(&req.path, req.unit)).map_err(io_err)?;
    let build = ModelBuildRequest {
        script_path: script,
        output_dir: folder.path().into(),
        job_name: JOB_NAME.into(),
        printer: PrinterSpec::bambu_p2s_default(),
        expected_size_mm: None,
        expected_bodies: None,
        expected_fits: Vec::new(),
        expected_distances: Vec::new(),
    };
    let mut report = build_and_validate_script(toolchain, &build).await?;
    if is_stl(&req.path) {
        report.findings.splice(0..0, wrong_unit(report.bounds_mm));
    }
    Ok(InspectedPart::new(report, Some(folder)))
}

fn script_for(path: &Path, unit: PartUnit) -> String {
    // Una cadena de JSON es también una cadena de Python.
    let path = serde_json::Value::from(path.to_string_lossy());
    let unit = unit.name();
    format!(
        "from cad import model\n\
        from cad2bambu import colored_part\n\n\n\
        @model\n\
        def {JOB_NAME}():\n\
        \x20   return colored_part({path}, unit=\"{unit}\")\n\n\n\
        if __name__ == \"__main__\":\n\
        \x20   {JOB_NAME}()\n"
    )
}

fn is_stl(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("stl"))
}

/// Un STL en pulgadas o en metros, leído en milímetros, sale diminuto.
fn wrong_unit(bounds_mm: Option<[f64; 3]>) -> Option<String> {
    let longest = bounds_mm?.into_iter().fold(0.0, f64::max);
    (longest < 10.0).then(|| {
        tr!(
            es: "Su lado más largo mide {longest:.2} mm. Un STL no dice su unidad: si es demasiado pequeña, pregunta cuánto mide de verdad y repite con unit en \"in\", \"cm\" o \"m\".",
            en: "Its longest side is {longest:.2} mm. An STL does not say its unit: if that is too small, ask for its real size and try again with unit as \"in\", \"cm\" or \"m\".",
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cad_server::tests::FakeCad;

    #[test]
    fn the_script_opens_any_path_with_its_unit() {
        let script = script_for(Path::new(r#"C:\Íñigo "3D"\asa.stl"#), PartUnit::Inches);
        assert!(
            script.contains(r#"return colored_part("C:\\Íñigo \"3D\"\\asa.stl", unit="in")"#),
            "{script}"
        );
    }

    #[test]
    fn a_tiny_part_asks_for_its_unit() {
        assert!(wrong_unit(Some([0.8, 1.2, 0.8])).is_some_and(|said| said.contains("1.20 mm")));
        assert_eq!(wrong_unit(Some([40.0, 3.0, 3.0])), None);
        assert_eq!(wrong_unit(None), None);
        assert!(is_stl(Path::new("a.STL")) && !is_stl(Path::new("a.step")));
    }

    #[tokio::test]
    async fn a_missing_file_stops_before_opening_cad() {
        let cad = FakeCad::new();
        let req = PartRequest {
            path: "no/existe.stl".into(),
            unit: PartUnit::default(),
        };
        let error = inspect_part(&cad.toolchain, &req).await.unwrap_err();
        assert!(error.message.contains("existe.stl"), "{error}");
        assert_eq!(cad.calls(""), 0);
    }
}
