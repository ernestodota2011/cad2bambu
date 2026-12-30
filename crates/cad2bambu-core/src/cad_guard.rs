//! Proceso que apaga lo que un trabajo deja en marcha si cad2bambu termina a la fuerza: `cad server`
//! está desacoplado y seguiría trabajando sin que nadie lo espere.

use crate::process::run_detached;
use std::env;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::Duration;

/// Subcomando interno de cad2bambu.
pub const GUARD_COMMAND: &str = "guard-cad-job";
/// Lo que distingue al que vigila del que solo lo lanza.
pub const GUARD_WAIT: &str = "--wait";
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);

static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Lo llama el ejecutable de cad2bambu al empezar. Sin él no hay guardián: un programa que solo usa
/// esta biblioteca no conoce el subcomando.
pub fn enable() {
    if let Ok(exe) = env::current_exe() {
        let _ = PROGRAM.set(exe);
    }
}

/// Pone un guardián a esperar el final del trabajo que tiene bloqueada la ficha `record`.
pub(crate) fn launch(record: &Path) -> Result<(), String> {
    let Some(program) = PROGRAM.get() else {
        return Ok(());
    };
    let mut command = Command::new(program);
    command.arg(GUARD_COMMAND).arg(record);
    match run_detached(command, LAUNCH_TIMEOUT) {
        Ok(done) if done.code == Some(0) => Ok(()),
        Ok(done) => Err(String::from_utf8_lossy(&done.stderr).trim().to_string()),
        Err(e) => Err(format!("{e:?}")),
    }
}

/// Abre el guardián y termina. Así el guardián no cuelga de cad2bambu, y quien cierre a la fuerza
/// a cad2bambu con todos sus hijos no lo alcanza.
pub fn detach(record: &Path) -> std::io::Result<()> {
    let mut command = Command::new(env::current_exe()?);
    command.arg(GUARD_COMMAND).arg(record).arg(GUARD_WAIT);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // La carpeta del trabajo no se podría borrar mientras el guardián la tenga abierta.
        .current_dir(env::temp_dir());
    crate::process::hide_window(&mut command);
    command.spawn().map(drop)
}
