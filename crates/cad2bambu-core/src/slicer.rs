use crate::cad_cli::decode_output;
use crate::threemf::io_err;
use crate::{CoreError, ErrorCode, tr};
use std::env;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::{Builder, TempDir};
use tokio::process::Command;

const SLICER_TIMEOUT: Duration = Duration::from_secs(600);

/// Carpeta de trabajo para los laminadores. Aceptan cualquier carácter en la entrada, la salida y
/// el nombre, pero fallan con -13 si `TEMP` lleva alguno que no cabe en la página de códigos de
/// Windows (un usuario «Łukasz» en un Windows en español), y eso cambia de una PC a otra.
pub(crate) fn work_dir() -> Result<TempDir, CoreError> {
    let shared = env::var_os("ProgramData").map(PathBuf::from);
    work_dir_in(&env::temp_dir(), shared.as_deref())
}

fn work_dir_in(temp: &Path, shared: Option<&Path>) -> Result<TempDir, CoreError> {
    let create = |parent: &Path| Builder::new().prefix("cad2bambu-").tempdir_in(parent);
    if !is_ascii(temp)
        && let Some(shared) = shared.filter(|dir| is_ascii(dir))
        && let Ok(dir) = create(shared)
    {
        return Ok(dir);
    }
    create(temp).map_err(io_err)
}

fn is_ascii(path: &Path) -> bool {
    path.to_str().is_some_and(str::is_ascii)
}

/// Fallo al laminar. `exit_code` es el del laminador, si llegó a terminar.
#[derive(Debug)]
pub(crate) struct SlicerError {
    pub exit_code: Option<i32>,
    pub error: CoreError,
}

impl From<CoreError> for SlicerError {
    fn from(error: CoreError) -> Self {
        Self {
            exit_code: None,
            error,
        }
    }
}

impl From<SlicerError> for CoreError {
    fn from(failure: SlicerError) -> Self {
        failure.error
    }
}

/// Ejecuta un laminador dentro de `dir`, que debe salir de [`work_dir`].
pub(crate) async fn run(
    exe: &Path,
    args: &[String],
    dir: &Path,
    label: &str,
) -> Result<(), SlicerError> {
    if !exe.is_file() {
        return Err(CoreError::new(
            ErrorCode::ToolNotFound,
            tr!(
                es: "No existe el ejecutable de {label} en {}",
                en: "The {label} executable does not exist at {}",
                exe.display(),
            ),
            tr!(
                es: "Reinstala cad2bambu y Bambu Studio, o corrige las variables CAD2BAMBU_*_EXE.",
                en: "Reinstall cad2bambu and Bambu Studio, or fix the CAD2BAMBU_*_EXE variables.",
            ),
        )
        .into());
    }
    let mut command = Command::new(exe);
    command.args(args).current_dir(dir).kill_on_drop(true);
    for name in ["TEMP", "TMP", "TMPDIR"] {
        command.env(name, dir);
    }

    let output = tokio::time::timeout(SLICER_TIMEOUT, command.output())
        .await
        .map_err(|_| {
            CoreError::new(
                ErrorCode::ProcessTimeout,
                tr!(
                    es: "{label} excedió {} s.",
                    en: "{label} took longer than {} s.",
                    SLICER_TIMEOUT.as_secs(),
                ),
                tr!(
                    es: "Cierra procesos huérfanos del laminador o simplifica el modelo.",
                    en: "Close any leftover slicer processes or simplify the model.",
                ),
            )
        })?
        .map_err(|e| {
            CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(es: "No se pudo iniciar {label}: {e}", en: "Could not start {label}: {e}"),
                tr!(
                    es: "Verifica la instalación del laminador.",
                    en: "Check that the slicer is installed correctly.",
                ),
            )
        })?;
    if output.status.success() {
        return Ok(());
    }
    let error = CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(
            es: "{label} falló (código {:?}): {} {}",
            en: "{label} failed (code {:?}): {} {}",
            output.status.code(),
            decode_output(&output.stdout).trim(),
            decode_output(&output.stderr).trim(),
        ),
        tr!(
            es: "Revisa los perfiles P2S y la geometría del modelo.",
            en: "Check the P2S profiles and the geometry of the model.",
        ),
    );
    Err(SlicerError {
        exit_code: output.status.code(),
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn slicers_never_work_in_a_temp_folder_with_special_characters() {
        let root = TempDir::new().unwrap();
        let temp = root.path().join("設計 Łódź");
        let shared = root.path().join("shared");
        fs::create_dir_all(&temp).unwrap();
        fs::create_dir_all(&shared).unwrap();

        let dir = work_dir_in(&temp, Some(&shared)).unwrap();
        assert_eq!(dir.path().parent(), Some(shared.as_path()));
        let dir = work_dir_in(&shared, Some(&temp)).unwrap();
        assert_eq!(dir.path().parent(), Some(shared.as_path()));
        let dir = work_dir_in(&temp, Some(&root.path().join("no existe"))).unwrap();
        assert_eq!(dir.path().parent(), Some(temp.as_path()));
    }
}
