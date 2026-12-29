use cad2bambu_core::tr;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::preflight::CommandOutput;

const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Ejecuta `command` sin entrada interactiva y lo detiene, con todos sus hijos, al vencer `limit`.
/// La salida va a archivos temporales y no a tuberías: un proceso que el instalador deje abierto
/// hereda la tubería y la lectura no terminaría nunca aunque el instalador ya hubiera salido.
pub fn output_with_limit(command: &mut Command, limit: Duration) -> Result<CommandOutput, String> {
    let program = command.get_program().to_string_lossy().into_owned();
    let mut stdout = capture_file()?;
    let mut stderr = capture_file()?;
    let mut child = command
        .stdin(Stdio::null())
        .stdout(share(&stdout)?)
        .stderr(share(&stderr)?)
        .spawn()
        .map_err(|e| {
            tr!(es: "No se pudo ejecutar '{program}': {e}", en: "Could not run '{program}': {e}")
        })?;

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => sleep(POLL_INTERVAL),
            Ok(None) => {
                stop_tree(&mut child);
                return Err(tr!(
                    es: "'{program}' no terminó en {} y se detuvo. {}",
                    en: "'{program}' did not finish within {} and was stopped. {}",
                    describe_limit(limit),
                    read_back(&mut stderr),
                )
                .trim_end()
                .to_string());
            }
            Err(e) => {
                stop_tree(&mut child);
                return Err(tr!(
                    es: "No se pudo esperar a '{program}': {e}",
                    en: "Could not wait for '{program}': {e}",
                ));
            }
        }
    };

    Ok(CommandOutput {
        success: status.success(),
        status_code: status.code(),
        stdout: read_back(&mut stdout),
        stderr: read_back(&mut stderr),
    })
}

pub fn run_powershell(script: &str, limit: Duration) -> Result<CommandOutput, String> {
    output_with_limit(
        Command::new("powershell").args(utf8_powershell_args(script)),
        limit,
    )
}

/// Argumentos de PowerShell con la consola en UTF-8. Por defecto PowerShell y los programas que lanza
/// escriben en la página de códigos de Windows (437, 850...) y los acentos llegarían rotos.
pub fn utf8_powershell_args(script: &str) -> [String; 4] {
    [
        "-NoProfile".into(),
        "-NonInteractive".into(),
        "-Command".into(),
        format!("[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false); {script}"),
    ]
}

pub fn describe_limit(limit: Duration) -> String {
    match limit.as_secs() {
        secs if secs >= 60 => format!("{} min", secs / 60),
        secs => format!("{secs} s"),
    }
}

fn capture_file() -> Result<File, String> {
    tempfile::tempfile().map_err(|e| {
        tr!(
            es: "No se pudo crear el archivo temporal de salida: {e}",
            en: "Could not create the temporary output file: {e}",
        )
    })
}

fn share(file: &File) -> Result<Stdio, String> {
    file.try_clone().map(Stdio::from).map_err(|e| {
        tr!(
            es: "No se pudo preparar la captura de salida: {e}",
            en: "Could not prepare the output capture: {e}",
        )
    })
}

fn read_back(file: &mut File) -> String {
    let mut raw = Vec::new();
    let read = file
        .seek(SeekFrom::Start(0))
        .and_then(|_| file.read_to_end(&mut raw));
    match read {
        Ok(_) => String::from_utf8_lossy(&raw).into_owned(),
        Err(e) => tr!(
            es: "(no se pudo leer la salida: {e})",
            en: "(could not read the output: {e})",
        ),
    }
}

fn stop_tree(child: &mut Child) {
    // `Child::kill` solo cierra el proceso directo y dejaría vivo al instalador que lanzó winget.
    let _ = Command::new("taskkill")
        .args(["/PID", &child.id().to_string(), "/T", "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}
