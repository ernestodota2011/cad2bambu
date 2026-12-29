use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub(crate) const CAD_TIMEOUT: Duration = Duration::from_secs(180);
/// `cad run` y `cad threemf dfm` descargan su entorno (unos 240 MB) la primera vez que se usan en
/// una PC: media hora alcanza con una conexión de 2 Mbps.
pub(crate) const CAD_FIRST_USE_TIMEOUT: Duration = Duration::from_secs(1800);

#[derive(Debug)]
pub(crate) struct CadOutput {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl CadOutput {
    /// `cad` descarga su motor en el primer uso y avisa con estas palabras si no hay conexión.
    pub fn needs_network(&self) -> bool {
        [
            "needs the network",
            "error sending request",
            "dns error",
            "tcp connect error",
            "failed to lookup address",
        ]
        .iter()
        .any(|sign| self.stderr.contains(sign) || self.stdout.contains(sign))
    }

    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn combined(&self) -> String {
        format!("{} {}", self.stdout.trim(), self.stderr.trim())
            .trim()
            .to_string()
    }
}

pub(crate) async fn run_cad(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<CadOutput, CoreError> {
    run_cad_with(toolchain, args, cwd, timeout, Vec::new()).await
}

pub(crate) async fn run_cad_with(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
    env: Vec<(&'static str, OsString)>,
) -> Result<CadOutput, CoreError> {
    if args.first().copied() == Some("plugin") {
        return Err(CoreError::new(
            ErrorCode::InvalidInput,
            tr!(
                es: "Invocar 'cad plugin' está prohibido por la política de seguridad.",
                en: "Running 'cad plugin' is forbidden by the security policy.",
            ),
            tr!(
                es: "Elimina cualquier referencia a subcomandos de plugins.",
                en: "Remove any reference to plugin subcommands.",
            ),
        ));
    }

    let (mut command, mut capture) = prepare(toolchain, args, cwd)?;
    command.envs(env);
    let mut command = tokio::process::Command::from(command);
    command.kill_on_drop(true);
    let status = tokio::time::timeout(timeout, command.status())
        .await
        .map_err(|_| timed_out(args, timeout))?
        .map_err(|e| not_launched(args, &e))?;
    capture.finish(status.code())
}

/// Versión sin runtime para `Drop`, donde no se puede esperar un futuro.
pub(crate) fn run_cad_blocking(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
    timeout: Duration,
) -> Result<CadOutput, CoreError> {
    let (mut command, mut capture) = prepare(toolchain, args, cwd)?;
    let mut child = command.spawn().map_err(|e| not_launched(args, &e))?;
    let started = std::time::Instant::now();
    loop {
        match child.try_wait().map_err(|e| not_launched(args, &e))? {
            Some(status) => return capture.finish(status.code()),
            None if started.elapsed() > timeout => {
                child.kill().map_err(|e| not_launched(args, &e))?;
                return Err(timed_out(args, timeout));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// La salida va a archivos temporales y no a tuberías: `cad server start` deja un proceso
/// desacoplado y, si heredara una tubería, la lectura no terminaría mientras el servidor viva.
struct Capture {
    stdout: File,
    stderr: File,
}

impl Capture {
    fn finish(&mut self, code: Option<i32>) -> Result<CadOutput, CoreError> {
        Ok(CadOutput {
            code,
            stdout: read_redacted(&mut self.stdout)?,
            stderr: read_redacted(&mut self.stderr)?,
        })
    }
}

fn prepare(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
) -> Result<(Command, Capture), CoreError> {
    let capture = Capture {
        stdout: tempfile::tempfile().map_err(capture_err)?,
        stderr: tempfile::tempfile().map_err(capture_err)?,
    };
    let mut command = Command::new(&toolchain.cad_exe);
    command
        .args(args)
        .current_dir(cwd)
        .env("DO_NOT_TRACK", "1")
        .env("CAD_TELEMETRY", "0")
        .env("CAD_UPDATE_CHECK", "0")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(Stdio::null())
        .stdout(capture.stdout.try_clone().map_err(capture_err)?)
        .stderr(capture.stderr.try_clone().map_err(capture_err)?);
    let uv = [
        ("UV_TOOL_DIR", &toolchain.uv_tool_dir),
        ("UV_CACHE_DIR", &toolchain.uv_cache_dir),
        ("UV_TOOL_BIN_DIR", &toolchain.uv_tool_bin_dir),
        ("UV_INSTALL_DIR", &toolchain.uv_install_dir),
        ("UV_PYTHON_INSTALL_DIR", &toolchain.uv_python_dir),
    ];
    for (name, value) in uv {
        if let Some(value) = value {
            command.env(name, value);
        }
    }
    Ok((command, capture))
}

fn read_redacted(file: &mut File) -> Result<String, CoreError> {
    let mut bytes = Vec::new();
    file.rewind().map_err(capture_err)?;
    file.read_to_end(&mut bytes).map_err(capture_err)?;
    Ok(redact_tokens(&decode_output(&bytes)))
}

/// Los hijos escriben en UTF-8, pero los mensajes que toman de Windows pueden venir en la página de
/// códigos del sistema, incluso en la misma línea. Lo que no es UTF-8 se lee como Windows-1252, la
/// de los Windows en español e inglés.
pub(crate) fn decode_output(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for chunk in bytes.utf8_chunks() {
        out.push_str(chunk.valid());
        out.extend(chunk.invalid().iter().map(|&byte| match byte {
            0x80..=0x9F => WINDOWS_1252_C1[usize::from(byte - 0x80)],
            _ => char::from(byte),
        }));
    }
    out
}

const WINDOWS_1252_C1: [char; 32] = [
    '€', '\u{FFFD}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{FFFD}', 'Ž',
    '\u{FFFD}', '\u{FFFD}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{FFFD}',
    'ž', 'Ÿ',
];

/// Único punto por el que entra texto de `cad`: el enlace `view:` lleva el token de su servidor.
fn redact_tokens(text: &str) -> String {
    const KEY: &str = "token=";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(KEY) {
        let value_at = at + KEY.len();
        out.push_str(&rest[..value_at]);
        out.push_str("***");
        let value = &rest[value_at..];
        let end = value
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '&' | '<' | '>' | ')'))
            .unwrap_or(value.len());
        rest = &value[end..];
    }
    out.push_str(rest);
    out
}

fn capture_err(e: std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(
            es: "No se pudo capturar la salida de cad: {e}",
            en: "Could not capture the output of cad: {e}",
        ),
        tr!(
            es: "Verifica permisos y espacio en la carpeta temporal.",
            en: "Check the permissions and the free space of the temporary folder.",
        ),
    )
}

fn not_launched(args: &[&str], e: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(es: "No se pudo ejecutar cad {}: {e}", en: "Could not run cad {}: {e}", args.join(" ")),
        tr!(
            es: "Verifica la instalación de text-to-cad y sus variables UV.",
            en: "Check the text-to-cad installation and its UV variables.",
        ),
    )
}

fn timed_out(args: &[&str], timeout: Duration) -> CoreError {
    CoreError::new(
        ErrorCode::ProcessTimeout,
        tr!(
            es: "cad {} excedió el tiempo límite de {} s.",
            en: "cad {} went over the time limit of {} s.",
            args.join(" "),
            timeout.as_secs(),
        ),
        tr!(
            es: "Simplifica la geometría o, si es el primer uso, revisa la conexión: cad descarga su motor una vez.",
            en: "Simplify the geometry or, if this is the first use, check your connection: cad downloads its engine once.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_windows_text_mixed_in_one_line() {
        let mut bytes = "Diseños/cajón 日本: ".as_bytes().to_vec();
        bytes.extend(b"El par\xE1metro no es v\xE1lido \x93a\xF1o\x94 \x80\r\n");
        assert_eq!(
            decode_output(&bytes),
            "Diseños/cajón 日本: El parámetro no es válido “año” €\r\n"
        );
    }

    #[test]
    fn redacts_every_token_and_keeps_the_rest() {
        let text = "  view: http://127.0.0.1:3245/abc?token=s3cr3t-1\r\n{\"url\":\"http://x/?token=s3cr3t-2\"} fin token=";
        let clean = redact_tokens(text);
        assert!(!clean.contains("s3cr3t"), "{clean}");
        assert_eq!(
            clean,
            "  view: http://127.0.0.1:3245/abc?token=***\r\n{\"url\":\"http://x/?token=***\"} fin token=***"
        );
    }
}
