use crate::prepare::CAD_FIRST_USE_MB;
use crate::process::{self, Finished, RunError};
use crate::{CoreError, ErrorCode, ToolchainPaths, tr};
use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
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

    let command = prepare(toolchain, args, cwd, env);
    cad_output(args, timeout, process::run(command, timeout).await)
}

/// Como [`run_cad_with`], pero bloquea y lo que `cad` deje abierto sigue vivo. Es para encender,
/// consultar y apagar su servidor: ninguna de las tres puede quedar a medias, y la última corre en
/// `Drop`.
pub(crate) fn run_cad_blocking(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
    env: Vec<(&'static str, OsString)>,
    timeout: Duration,
) -> Result<CadOutput, CoreError> {
    let command = prepare(toolchain, args, cwd, env);
    cad_output(args, timeout, process::run_detached(command, timeout))
}

fn cad_output(
    args: &[&str],
    timeout: Duration,
    result: Result<Finished, RunError>,
) -> Result<CadOutput, CoreError> {
    match result {
        Ok(done) => Ok(CadOutput {
            code: done.code,
            stdout: redact_tokens(&decode_output(&done.stdout)),
            stderr: redact_tokens(&decode_output(&done.stderr)),
        }),
        Err(RunError::NotLaunched(e)) => Err(not_launched(args, &e)),
        Err(RunError::TimedOut) => Err(timed_out(args, timeout)),
        Err(RunError::Output(e)) => Err(output_lost("cad", &e)),
    }
}

fn prepare(
    toolchain: &ToolchainPaths,
    args: &[&str],
    cwd: &Path,
    env: Vec<(&'static str, OsString)>,
) -> Command {
    let mut command = Command::new(&toolchain.cad_exe);
    // La pieza puede guardarse dentro de una carpeta descargada. `cad run` busca hacia arriba un
    // `pyproject.toml` y lo instala, y con eso ejecuta código que nadie pidió; un `uv.toml` cambia de
    // dónde se descargan los paquetes.
    match args {
        ["run", rest @ ..] => command.args(["run", "--no-project"]).args(rest),
        _ => command.args(args),
    };
    // Solo ahí: con esta variable `cad` prepara otro entorno, que es un minuto más en la primera pieza.
    let configures_uv =
        |dir: &Path| dir.join("uv.toml").exists() || dir.join("pyproject.toml").exists();
    if cwd.ancestors().any(configures_uv) {
        command.env("UV_NO_CONFIG", "1");
    }
    command
        .current_dir(cwd)
        .env("DO_NOT_TRACK", "1")
        .env("CAD_TELEMETRY", "0")
        .env("CAD_UPDATE_CHECK", "0")
        .env("PYTHONUTF8", "1")
        .env("PYTHONIOENCODING", "utf-8")
        .envs(env);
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
    command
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

pub(crate) fn output_lost(program: &str, e: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(
            es: "No se pudo leer lo que respondió {program}: {e}",
            en: "Could not read the answer of {program}: {e}",
        ),
        tr!(
            es: "Verifica permisos y espacio en la carpeta temporal.",
            en: "Check the permissions and the free space of the temporary folder.",
        ),
    )
}

pub(crate) fn cad_failed(what: &str, out: &CadOutput, remedy: &str) -> CoreError {
    if out.needs_network() {
        return CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "Falta conexión a internet: en el primer uso, cad descarga una sola vez sus componentes (unos {CAD_FIRST_USE_MB} MB). {what} respondió: {}",
                en: "An internet connection is needed: on first use, cad downloads its components once (about {CAD_FIRST_USE_MB} MB). {what} answered: {}",
                out.combined(),
            ),
            tr!(
                es: "Conecta la PC a internet, revisa el proxy o el cortafuegos y repite.",
                en: "Connect the PC to the internet, check the proxy or the firewall, and try again.",
            ),
        );
    }
    process_failed(
        what,
        out.code,
        &without_internal_frames(&out.combined()),
        remedy,
        &tr!(
            es: "Repite la operación. Si vuelve a pasar, reinicia la PC y revisa que el antivirus no bloquee cad.",
            en: "Try again. If it happens again, restart the PC and check that your antivirus is not blocking cad.",
        ),
    )
}

/// `silent_remedy` es qué probar si el programa falló sin escribir nada.
pub(crate) fn process_failed(
    what: &str,
    code: Option<i32>,
    said: &str,
    remedy: &str,
    silent_remedy: &str,
) -> CoreError {
    let code = match code {
        Some(code) => tr!(es: "código {code}", en: "code {code}"),
        None => tr!(es: "se interrumpió", en: "it was interrupted"),
    };
    let said = said.trim();
    if said.is_empty() {
        return CoreError::new(
            ErrorCode::ProcessFailed,
            tr!(
                es: "{what} falló sin decir por qué ({code}).",
                en: "{what} failed without saying why ({code}).",
            ),
            silent_remedy,
        );
    }
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(es: "{what} falló ({code}): {said}", en: "{what} failed ({code}): {said}"),
        remedy,
    )
}

/// En la traza de un script solo sirven sus propias líneas, no las de `cad` que lo ejecuta.
fn without_internal_frames(trace: &str) -> String {
    let mut internal = false;
    let kept: Vec<&str> = trace
        .lines()
        .filter(|line| {
            if let Some(file) = line.strip_prefix("  File \"") {
                let file = file.replace('\\', "/");
                internal = file.starts_with("<frozen ") || file.contains("/site-packages/cad/");
            } else if !line.starts_with("    ") {
                internal = false;
            }
            !internal
        })
        .collect();
    kept.join("\n")
}

fn not_launched(args: &[&str], e: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::ProcessFailed,
        tr!(es: "No se pudo ejecutar cad {}: {e}", en: "Could not run cad {}: {e}", args.join(" ")),
        tr!(
            es: "Ejecuta 'cad2bambu setup' para reparar la instalación de cad y revisa que el antivirus no lo bloquee.",
            en: "Run 'cad2bambu setup' to repair the cad installation, and check that your antivirus is not blocking it.",
        ),
    )
}

fn timed_out(args: &[&str], timeout: Duration) -> CoreError {
    CoreError::new(
        ErrorCode::ProcessTimeout,
        tr!(
            es: "cad {} no terminó en {} s y se detuvo.",
            en: "cad {} did not finish in {} s and was stopped.",
            args.join(" "),
            timeout.as_secs(),
        ),
        tr!(
            es: "Simplifica la pieza o, si es el primer uso, revisa la conexión: cad descarga su motor una vez.",
            en: "Simplify the part or, if this is the first use, check your connection: cad downloads its engine once.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};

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
    fn a_failure_shows_the_lines_of_the_script_and_not_the_inside_of_cad() {
        let _language = use_in_this_thread(Language::Es);
        // Respuesta real de cad 0.11.30 a un script que llama a `sys.exit(3)`, abreviada.
        let output = CadOutput {
            code: Some(1),
            stdout: String::new(),
            stderr: "cad: Traceback (most recent call last):\n  \
                File \"C:\\u\\Lib\\site-packages\\cad\\engine\\worker.py\", line 1074, in main\n    \
                reports = build(script,\n                    \
                run=request.get(\"run\"))\n  \
                File \"<frozen runpy>\", line 203, in _run_module_as_main\n  \
                File \"D:\\mis piezas\\cad\\caja.py\", line 9, in pieza\n    \
                sys.exit(3)\n    ~~~~~~~~^^^\nSystemExit: 3"
                .into(),
        };
        let err = cad_failed("cad run", &output, "Revisa el script.");
        assert_eq!(
            err.message,
            "cad run falló (código 1): cad: Traceback (most recent call last):\n  \
             File \"D:\\mis piezas\\cad\\caja.py\", line 9, in pieza\n    \
             sys.exit(3)\n    ~~~~~~~~^^^\nSystemExit: 3"
        );
        assert_eq!(err.remedy, "Revisa el script.");
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_cad_command_that_hangs_is_stopped_with_everything_it_opened() {
        use crate::process::tests::{endless_program, its_child_is_dead};

        let mut toolchain = crate::cad_server::tests::FakeCad::new().toolchain;
        let dir = tempfile::tempdir().unwrap();
        toolchain.cad_exe = endless_program(dir.path());
        let limit = Duration::from_secs(3);
        let err = run_cad(&toolchain, &["run"], dir.path(), limit)
            .await
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ProcessTimeout);
        assert!(its_child_is_dead(dir.path()));
    }

    #[test]
    fn a_silent_failure_says_what_to_try() {
        let _language = use_in_this_thread(Language::Es);
        let silent = CadOutput {
            code: Some(-1073741819),
            stdout: " \n".into(),
            stderr: String::new(),
        };
        let err = cad_failed("cad run", &silent, "Revisa el script.");
        assert_eq!(
            err.message,
            "cad run falló sin decir por qué (código -1073741819)."
        );
        assert!(err.remedy.contains("Repite"), "{err}");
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
