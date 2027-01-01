use crate::cad_cli::{CAD_TIMEOUT, run_cad};
use crate::job::WORK_PREFIX;
use crate::temp_dirs::TrackedDir;
use crate::threemf::io_err;
use crate::{
    CoreError, ErrorCode, ModelBuildRequest, ModelValidationReport, PrinterSpec, ToolchainPaths,
    build_and_validate_script, tr,
};
use serde_json::Value;
use std::{env, fs};

/// Los entornos que usa `build`, con el nombre que les da `cad doctor`: el núcleo geométrico, que
/// piden `cad run` y las vistas, y trimesh, que pide `cad threemf dfm`.
const ENVIRONMENTS: [&str; 2] = ["kernel", "trimesh"];

/// Lo que baja `cad` en su primer uso, para avisar antes.
pub const CAD_FIRST_USE_MB: u32 = 240;

const SAMPLE_MODEL: &str = "\
import build123d as bd
from cad import model


@model
def preparacion():
    return bd.Box(10, 10, 10)


preparacion()
";

/// Si `cad` no contesta lo esperado, cuenta como no preparado: preparar de más no repite descargas.
pub async fn is_cad_prepared() -> bool {
    let Ok(toolchain) = ToolchainPaths::discover_cad() else {
        return false;
    };
    run_cad(
        &toolchain,
        &["doctor", "--json"],
        &env::temp_dir(),
        CAD_TIMEOUT,
    )
    .await
    .is_ok_and(|out| environments_are_made(&out.stdout))
}

fn environments_are_made(doctor: &str) -> bool {
    let report: Value = serde_json::from_str(doctor).unwrap_or_default();
    ENVIRONMENTS.iter().all(|name| {
        report["checks"].as_array().is_some_and(|checks| {
            checks
                .iter()
                .any(|check| check["name"] == *name && check["status"] == "ok")
        })
    })
}

/// Descarga lo que `cad` baja en su primer uso compilando un modelo mínimo igual que `build`. No
/// necesita Bambu Studio, que puede faltar durante la instalación.
pub async fn prepare_cad() -> Result<(), CoreError> {
    let toolchain = ToolchainPaths::discover_cad()?;
    prepare_with(async |request| build_and_validate_script(&toolchain, &request).await).await
}

async fn prepare_with(
    build: impl AsyncFnOnce(ModelBuildRequest) -> Result<ModelValidationReport, CoreError>,
) -> Result<(), CoreError> {
    let dir = TrackedDir::create(WORK_PREFIX, &env::temp_dir())?;
    let script_path = dir.path().join("preparacion.py");
    fs::write(&script_path, SAMPLE_MODEL).map_err(io_err)?;
    let report = build(ModelBuildRequest {
        script_path,
        output_dir: dir.path().to_path_buf(),
        job_name: "preparacion".into(),
        printer: PrinterSpec::bambu_p2s_default(),
        expected_size_mm: None,
        expected_bodies: None,
        expected_fits: Vec::new(),
        expected_distances: Vec::new(),
    })
    .await?;
    if !report.passed {
        return Err(CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "cad está instalado, pero la pieza de prueba no pasó la validación: {}",
                en: "cad is installed, but the test part did not pass validation: {}",
                report.findings.join(" "),
            ),
            tr!(
                es: "Reinstala cad2bambu con su instalador y repite.",
                en: "Reinstall cad2bambu with its installer and try again.",
            ),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn cad_is_prepared_only_when_both_environments_are_made() {
        let doctor = |kernel: &str, trimesh: &str| {
            format!(
                r#"{{"ok": true, "checks": [
                    {{"name": "kernel", "status": "{kernel}", "detail": "x"}},
                    {{"name": "kicad", "status": "info", "detail": "x"}},
                    {{"name": "trimesh", "status": "{trimesh}", "detail": "x"}}]}}"#
            )
        };
        assert!(environments_are_made(&doctor("ok", "ok")));
        for report in [
            doctor("info", "ok"),
            doctor("ok", "info"),
            doctor("failed", "ok"),
            r#"{"ok": true, "checks": []}"#.into(),
            String::new(),
        ] {
            assert!(!environments_are_made(&report), "{report}");
        }
    }

    #[tokio::test]
    async fn preparing_builds_a_model_in_a_folder_that_is_always_removed() {
        for (fails, passed) in [(false, true), (true, true), (false, false)] {
            let mut used = PathBuf::new();
            let result = prepare_with(async |request| {
                used.clone_from(&request.output_dir);
                let script = fs::read_to_string(&request.script_path).unwrap();
                assert!(script.contains("@model"), "{script}");
                if fails {
                    return Err(CoreError::new(ErrorCode::ProcessFailed, "sin red", ""));
                }
                Ok(ModelValidationReport {
                    passed,
                    object_count: 1,
                    object_names: Vec::new(),
                    body_count: 1,
                    bounds_mm: None,
                    fits_bed: true,
                    snapshot_paths: Vec::new(),
                    measures: Vec::new(),
                    unlettered: 0,
                    findings: vec!["malla abierta".into()],
                    source_3mf: PathBuf::new(),
                })
            })
            .await;
            assert_eq!(result.is_ok(), !fails && passed);
            if !passed {
                assert!(result.unwrap_err().message.contains("malla abierta"));
            }
            assert!(used.is_absolute() && !used.exists(), "{}", used.display());
        }
    }
}
