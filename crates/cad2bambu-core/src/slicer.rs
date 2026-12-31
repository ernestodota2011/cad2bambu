use crate::cad_cli::{decode_output, output_lost, process_failed};
use crate::job::WORK_PREFIX;
use crate::process::{self, RunError};
use crate::temp_dirs::TrackedDir;
use crate::{CoreError, ErrorCode, tr};
use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const SLICER_TIMEOUT: Duration = Duration::from_secs(600);

/// Carpeta de trabajo para Bambu Studio. Acepta cualquier carácter en la entrada, la salida y
/// el nombre, pero falla con -13 si `TEMP` lleva alguno que no cabe en la página de códigos de
/// Windows (un usuario «Łukasz» en un Windows en español), y eso cambia de una PC a otra.
pub(crate) fn work_dir() -> Result<TrackedDir, CoreError> {
    let shared = env::var_os("ProgramData").map(PathBuf::from);
    work_dir_in(&env::temp_dir(), shared.as_deref())
}

fn work_dir_in(temp: &Path, shared: Option<&Path>) -> Result<TrackedDir, CoreError> {
    let create = |parent: &Path| TrackedDir::create(WORK_PREFIX, parent);
    if !is_ascii(temp)
        && let Some(shared) = shared.filter(|dir| is_ascii(dir))
        && let Ok(dir) = create(shared)
    {
        return Ok(dir);
    }
    create(temp)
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
    run_within(exe, args, dir, label, SLICER_TIMEOUT).await
}

async fn run_within(
    exe: &Path,
    args: &[String],
    dir: &Path,
    label: &str,
    limit: Duration,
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
    command.args(args).current_dir(dir);
    for name in ["TEMP", "TMP", "TMPDIR"] {
        command.env(name, dir);
    }
    let done = process::run(command, limit).await.map_err(|e| match e {
        RunError::TimedOut => CoreError::new(
            ErrorCode::ProcessTimeout,
            tr!(
                es: "{label} no terminó en {} s y se detuvo.",
                en: "{label} did not finish in {} s and was stopped.",
                limit.as_secs(),
            ),
            tr!(
                es: "Simplifica la pieza o cierra otros programas que estén usando la PC y repite.",
                en: "Simplify the part, or close other programs that are using the PC, and try again.",
            ),
        ),
        RunError::NotLaunched(e) => CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(es: "No se pudo iniciar {label}: {e}", en: "Could not start {label}: {e}"),
            tr!(
                es: "Verifica la instalación del laminador.",
                en: "Check that the slicer is installed correctly.",
            ),
        ),
        RunError::Output(e) => output_lost(label, &e),
    })?;
    if done.code == Some(0) {
        return Ok(());
    }
    let error = process_failed(
        label,
        done.code,
        &format!(
            "{} {}",
            decode_output(&done.stdout).trim(),
            decode_output(&done.stderr).trim()
        ),
        &tr!(
            es: "Revisa los avisos de la pieza y corrígela. Si la pieza está bien, repite la operación.",
            en: "Check the notices about the part and fix it. If the part is fine, try again.",
        ),
        &tr!(
            es: "Suele pasar con paredes o detalles más finos que la boquilla, o con piezas que no apoyan en la cama: dales más grosor o gira la pieza. Si la pieza está bien, repite la operación.",
            en: "This usually happens with walls or details thinner than the nozzle, or with parts that do not rest on the bed: make them thicker or rotate the part. If the part is fine, try again.",
        ),
    );
    Err(SlicerError {
        exit_code: done.code,
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    #[cfg(windows)]
    use crate::process::tests::{endless_program, its_child_is_dead};
    use std::fs;
    use tempfile::TempDir;

    #[cfg(windows)]
    #[tokio::test]
    async fn a_slicer_that_hangs_is_stopped_with_everything_it_opened() {
        let _language = use_in_this_thread(Language::Es);
        let dir = TempDir::new().unwrap();
        let exe = endless_program(dir.path());
        let limit = Duration::from_secs(3);
        let failure = run_within(&exe, &[], dir.path(), "Bambu Studio", limit)
            .await
            .unwrap_err();
        assert_eq!(failure.exit_code, None);
        assert_eq!(failure.error.code, ErrorCode::ProcessTimeout);
        assert_eq!(
            failure.error.message,
            "Bambu Studio no terminó en 3 s y se detuvo."
        );
        assert!(its_child_is_dead(dir.path()));

        let quick = dir.path().join("rapido.cmd");
        fs::write(&quick, "@exit /b 0\r\n").unwrap();
        run_within(&quick, &[], dir.path(), "Bambu Studio", limit)
            .await
            .unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_silent_failure_says_what_to_try() {
        let _language = use_in_this_thread(Language::Es);
        let dir = TempDir::new().unwrap();
        let exe = dir.path().join("laminador.cmd");
        // Respuesta real de Bambu Studio a una pared de 0.4 mm: código -100 y ni una palabra.
        fs::write(&exe, "@exit /b -100\r\n").unwrap();
        let failure = run(&exe, &[], dir.path(), "Bambu Studio")
            .await
            .unwrap_err();
        assert_eq!(failure.exit_code, Some(-100));
        let err = failure.error;
        assert_eq!(
            err.message,
            "Bambu Studio falló sin decir por qué (código -100)."
        );
        assert!(err.remedy.contains("boquilla"), "{err}");
    }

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
