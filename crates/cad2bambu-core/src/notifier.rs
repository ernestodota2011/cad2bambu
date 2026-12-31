use crate::config::config_path;
use crate::{CoreError, ErrorCode, settings, tr};
use serde::{Deserialize, Serialize};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use uuid::Uuid;

const NO_NOTIFY_ENV: &str = "CAD2BAMBU_NO_NOTIFY";
const TOAST_XML_ENV: &str = "CAD2BAMBU_TOAST_XML";
const TOAST_TAG_ENV: &str = "CAD2BAMBU_TOAST_TAG";
const TOAST_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_DISABLED: i32 = 2;
const EXIT_NOT_RECORDED: i32 = 3;
const TITLE_MAX_CHARS: usize = 100;
const BODY_MAX_CHARS: usize = 300;

// El AppUserModelID de Windows PowerShell ya viene registrado en el sistema; uno propio exigiría
// crear un acceso directo o claves de registro durante la instalación.
// Show() no informa de un rechazo, así que la aceptación se confirma en el historial de avisos.
// El script es solo ASCII: Windows PowerShell 5.1 recibe los textos por el entorno, en UTF-16.
const TOAST_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
try { [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false } catch { }
$null = [Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime]
$null = [Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime]
$app = '{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe'
$notifier = [Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($app)
if ([string]$notifier.Setting -ne 'Enabled') { exit 2 }
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml($env:CAD2BAMBU_TOAST_XML)
$toast = New-Object Windows.UI.Notifications.ToastNotification $xml
$toast.Tag = $env:CAD2BAMBU_TOAST_TAG
$toast.Group = 'cad2bambu'
$notifier.Show($toast)
foreach ($attempt in 1..20) {
    $shown = [Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory($app)
    if ($shown | Where-Object { $_.Tag -eq $env:CAD2BAMBU_TOAST_TAG }) { exit 0 }
    Start-Sleep -Milliseconds 100
}
exit 3
"#;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NoticeKind {
    PieceReady,
    InstallerBlocked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: String,
    pub body: String,
}

impl Notice {
    pub fn piece_ready(job_name: &str) -> Self {
        Self {
            kind: NoticeKind::PieceReady,
            title: tr!(es: "Tu pieza está lista", en: "Your part is ready"),
            body: tr!(
                es: "{job_name}: proyecto .3mf y laminado .gcode.3mf listos para la Bambu Lab P2S.",
                en: "{job_name}: the .3mf project and the sliced .gcode.3mf are ready for the Bambu Lab P2S.",
            ),
        }
    }

    pub fn installer_failed(component: Option<&str>) -> Self {
        Self::installer_blocked(match component {
            Some(name) => tr!(
                es: "Falló la instalación de {name}. Revisa la consola.",
                en: "Installing {name} failed. Check the console.",
            ),
            None => tr!(
                es: "La instalación no terminó. Revisa la consola.",
                en: "The installation did not finish. Check the console.",
            ),
        })
    }

    pub fn installer_pending(steps: &[String]) -> Self {
        Self::installer_blocked(tr!(
            es: "Pasos manuales pendientes: {}.",
            en: "Manual steps pending: {}.",
            steps.join(", "),
        ))
    }

    fn installer_blocked(body: String) -> Self {
        Self {
            kind: NoticeKind::InstallerBlocked,
            title: tr!(
                es: "La instalación de cad2bambu necesita tu atención",
                en: "The cad2bambu installation needs your attention",
            ),
            body,
        }
    }
}

pub trait Notifier: Send + Sync {
    fn notify(&self, notice: &Notice) -> Result<(), CoreError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NoopNotifier;

impl Notifier for NoopNotifier {
    fn notify(&self, _notice: &Notice) -> Result<(), CoreError> {
        Ok(())
    }
}

/// Toast nativo de Windows 10/11 mediante un `powershell.exe` oculto y de corta duración.
#[derive(Debug, Clone, Copy, Default)]
pub struct WindowsToastNotifier;

impl Notifier for WindowsToastNotifier {
    fn notify(&self, notice: &Notice) -> Result<(), CoreError> {
        let tag = Uuid::new_v4().simple().to_string();
        run_bounded(toast_command(notice, &tag), TOAST_TIMEOUT)
    }
}

pub fn select_notifier(no_notify: bool) -> Arc<dyn Notifier> {
    let env_value = std::env::var_os(NO_NOTIFY_ENV);
    if notifications_enabled(no_notify, env_value.as_deref(), cfg!(windows)) {
        Arc::new(WithSetting {
            config: config_path(),
            inner: WindowsToastNotifier,
        })
    } else {
        Arc::new(NoopNotifier)
    }
}

/// Aplica el ajuste `notifications`, leído en cada aviso: el servidor MCP puede llevar horas abierto
/// cuando la persona lo cambia. Los avisos del instalador no dependen de él.
struct WithSetting<N> {
    config: Option<PathBuf>,
    inner: N,
}

impl<N: Notifier> Notifier for WithSetting<N> {
    fn notify(&self, notice: &Notice) -> Result<(), CoreError> {
        if notice.kind == NoticeKind::PieceReady
            && !self.config.as_deref().is_none_or(wants_notifications)
        {
            return Ok(());
        }
        self.inner.notify(notice)
    }
}

fn wants_notifications(config: &Path) -> bool {
    settings::notifications(config).unwrap_or_else(|err| {
        // `eprintln!` entra en pánico si el cliente MCP ya cerró stderr.
        let _ = writeln!(std::io::stderr(), "cad2bambu: {err}");
        true
    })
}

/// El aviso es accesorio: un fallo se informa por stderr y nunca altera el resultado del trabajo.
pub async fn deliver_notice(notifier: Arc<dyn Notifier>, notice: Notice) {
    let failure = match tokio::task::spawn_blocking(move || notifier.notify(&notice)).await {
        Ok(Ok(())) => return,
        Ok(Err(err)) => err.to_string(),
        Err(err) => err.to_string(),
    };
    // `eprintln!` entra en pánico si el cliente MCP ya cerró stderr.
    let _ = writeln!(
        std::io::stderr(),
        "{}",
        tr!(
            es: "No se pudo mostrar el aviso de Windows: {failure}",
            en: "Could not show the Windows notification: {failure}",
        )
    );
}

fn notifications_enabled(no_notify: bool, env_value: Option<&OsStr>, is_windows: bool) -> bool {
    is_windows && !no_notify && env_value != Some(OsStr::new("1"))
}

// El título y el texto llevan nombres elegidos por terceros: viajan solo por el entorno del hijo.
fn toast_command(notice: &Notice, tag: &str) -> Command {
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual></toast>",
        xml_text(&notice.title, TITLE_MAX_CHARS),
        xml_text(&notice.body, BODY_MAX_CHARS)
    );
    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let powershell =
        PathBuf::from(system_root).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");

    let mut cmd = Command::new(powershell);
    cmd.args(["-NoProfile", "-NonInteractive", "-Command", TOAST_SCRIPT])
        .env(TOAST_XML_ENV, xml)
        .env(TOAST_TAG_ENV, tag);
    hide_window(&mut cmd);
    cmd
}

fn hide_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

fn xml_text(raw: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let allowed = raw.chars().filter(|&c| {
        matches!(c, '\t' | '\n' | '\r' | ' '..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..)
    });
    for c in allowed.take(max_chars) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            other => out.push(other),
        }
    }
    out
}

fn run_bounded(mut cmd: Command, timeout: Duration) -> Result<(), CoreError> {
    // Heredar stdio dejaría al hijo leer o escribir en el canal JSON-RPC del servidor MCP.
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        toast_error(
            ErrorCode::ToolNotFound,
            tr!(es: "no inició: {e}", en: "it did not start: {e}"),
        )
    })?;
    let stderr = child.stderr.take();
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = stderr {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).trim().to_string()
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(50)),
            pending => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(match pending {
                    Err(e) => toast_error(ErrorCode::ProcessFailed, e.to_string()),
                    _ => toast_error(
                        ErrorCode::ProcessTimeout,
                        tr!(
                            es: "superó el límite de {} s",
                            en: "it went over the limit of {} s",
                            timeout.as_secs(),
                        ),
                    ),
                });
            }
        }
    };

    match status.code() {
        Some(0) => Ok(()),
        Some(EXIT_DISABLED) => Err(toast_error(
            ErrorCode::ConfigError,
            tr!(
                es: "las notificaciones de Windows PowerShell están desactivadas",
                en: "Windows PowerShell notifications are turned off",
            ),
        )),
        Some(EXIT_NOT_RECORDED) => Err(toast_error(
            ErrorCode::ProcessFailed,
            tr!(
                es: "Windows no registró el aviso en su historial",
                en: "Windows did not record the notification in its history",
            ),
        )),
        code => Err(toast_error(
            ErrorCode::ProcessFailed,
            tr!(
                es: "PowerShell terminó con código {}: {}",
                en: "PowerShell finished with code {}: {}",
                code.unwrap_or(-1),
                reader.join().unwrap_or_default(),
            ),
        )),
    }
}

fn toast_error(code: ErrorCode, detail: String) -> CoreError {
    CoreError::new(
        code,
        tr!(es: "Aviso de Windows: {detail}.", en: "Windows notification: {detail}."),
        tr!(
            es: "Revisa Configuración > Sistema > Notificaciones; el trabajo no se ve afectado.",
            en: "Check Settings > System > Notifications; the job is not affected.",
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};

    struct FailingNotifier;

    impl Notifier for FailingNotifier {
        fn notify(&self, _notice: &Notice) -> Result<(), CoreError> {
            Err(toast_error(
                ErrorCode::ProcessFailed,
                "falla simulada".into(),
            ))
        }
    }

    const ACCENTED: &str = "Tu pieza está lista: Cajón pequeño ñ ¡éxito! & <b>";

    fn hostile_notice() -> Notice {
        Notice {
            kind: NoticeKind::PieceReady,
            title: ACCENTED.into(),
            body: "\"comillas\" 'simples' $(Get-Date) `n $env:USERNAME %PATH% ; exit 9 ]]>".into(),
        }
    }

    #[test]
    fn notifications_are_off_by_flag_env_or_platform() {
        let on = |flag, env: Option<&str>, windows| {
            notifications_enabled(flag, env.map(OsStr::new), windows)
        };
        assert!(on(false, None, true));
        assert!(on(false, Some("0"), true));
        assert!(!on(true, None, true));
        assert!(!on(false, Some("1"), true));
        assert!(!on(false, None, false));
    }

    #[derive(Default)]
    struct RecordingNotifier(std::sync::Mutex<Vec<NoticeKind>>);

    impl Notifier for RecordingNotifier {
        fn notify(&self, notice: &Notice) -> Result<(), CoreError> {
            self.0.lock().unwrap().push(notice.kind.clone());
            Ok(())
        }
    }

    #[test]
    fn the_setting_silences_only_finished_parts_and_is_read_at_each_notice() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = dir.path().join("config.json");
        let notifier = WithSetting {
            config: Some(config.clone()),
            inner: RecordingNotifier::default(),
        };
        let delivered = || {
            for notice in [Notice::piece_ready("caja"), Notice::installer_failed(None)] {
                notifier.notify(&notice).unwrap();
            }
            std::mem::take(&mut *notifier.inner.0.lock().unwrap())
        };
        let both = [NoticeKind::PieceReady, NoticeKind::InstallerBlocked];
        assert_eq!(delivered(), both);
        crate::settings::save_notifications(&config, false).unwrap();
        assert_eq!(delivered(), [NoticeKind::InstallerBlocked]);
        crate::settings::save_notifications(&config, true).unwrap();
        assert_eq!(delivered(), both);
        for unusable in [r#"{"notifications":"false"}"#, "{"] {
            std::fs::write(&config, unusable).unwrap();
            assert_eq!(delivered(), both, "{unusable}");
        }
    }

    #[test]
    fn xml_text_escapes_markup_drops_invalid_chars_and_truncates() {
        assert_eq!(
            xml_text("a<b>&\"'\u{0}\u{1b}\u{FFFF}ñ", 100),
            "a&lt;b&gt;&amp;&quot;&apos;ñ"
        );
        assert_eq!(xml_text("&&&&", 2), "&amp;&amp;");
    }

    #[test]
    fn untrusted_text_travels_only_through_child_environment() {
        let notice = hostile_notice();
        let cmd = toast_command(&notice, "etiqueta");
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy()).collect();
        assert_eq!(args.last().map(AsRef::as_ref), Some(TOAST_SCRIPT));
        assert!(!TOAST_SCRIPT.contains("Get-Date"));
        let xml = cmd
            .get_envs()
            .find(|(key, _)| *key == OsStr::new(TOAST_XML_ENV))
            .and_then(|(_, value)| value)
            .map(|value| value.to_string_lossy().into_owned())
            .expect("el XML viaja por el entorno");
        assert!(xml.contains("Cajón pequeño ñ ¡éxito! &amp; &lt;b&gt;"));
        assert!(xml.contains("&quot;comillas&quot; &apos;simples&apos; $(Get-Date) `n"));
        assert!(!xml.contains("<b>"));
    }

    #[test]
    fn installer_notices_name_what_blocks_the_installation() {
        for (language, title, unfinished) in [
            (Language::Es, "necesita tu atención", "no terminó"),
            (Language::En, "needs your attention", "did not finish"),
        ] {
            let _language = use_in_this_thread(language);
            let failed = Notice::installer_failed(Some("uv"));
            assert!(failed.title.ends_with(title), "{}", failed.title);
            assert!(failed.body.contains("uv"));
            assert_eq!(failed.kind, NoticeKind::InstallerBlocked);
            assert!(Notice::installer_failed(None).body.contains(unfinished));
            let pending = Notice::installer_pending(&["Bambu Studio".into(), "VC++".into()]);
            assert!(pending.body.contains("Bambu Studio, VC++"));
        }
    }

    #[cfg(windows)]
    fn powershell(script: &str) -> Command {
        let mut cmd = Command::new("powershell.exe");
        cmd.args(["-NoProfile", "-NonInteractive", "-Command", script]);
        hide_window(&mut cmd);
        cmd
    }

    #[cfg(windows)]
    #[test]
    fn hung_child_is_killed_at_the_time_limit() {
        let started = Instant::now();
        let err = run_bounded(
            powershell("Start-Sleep -Seconds 60"),
            Duration::from_secs(1),
        )
        .expect_err("debe vencer el límite");
        assert_eq!(err.code, ErrorCode::ProcessTimeout);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[cfg(windows)]
    #[test]
    fn script_exit_codes_become_errors() {
        let run = |script| run_bounded(powershell(script), Duration::from_secs(60));
        assert!(run("exit 0").is_ok());
        assert_eq!(run("exit 2").unwrap_err().code, ErrorCode::ConfigError);
        for (language, clue) in [(Language::Es, "historial"), (Language::En, "history")] {
            let _language = use_in_this_thread(language);
            let err = run("exit 3").unwrap_err();
            assert!(err.message.contains(clue), "{err}");
        }
        assert!(
            run("throw 'fallo raro'")
                .unwrap_err()
                .message
                .contains("fallo raro")
        );
    }

    // Recorre el script de producción sin mostrar nada: se quitan las líneas del notificador y se
    // vuelcan como números los caracteres que Windows PowerShell dejó dentro del aviso.
    #[cfg(windows)]
    #[test]
    fn accented_text_reaches_the_toast_object_intact() {
        let mut notices = vec![Notice {
            kind: NoticeKind::PieceReady,
            title: ACCENTED.into(),
            body: ACCENTED.into(),
        }];
        for (language, title) in [
            (Language::Es, "Tu pieza está lista"),
            (Language::En, "Your part is ready"),
        ] {
            let _language = use_in_this_thread(language);
            let notice = Notice::piece_ready("Cajón pequeño");
            assert_eq!(notice.title, title);
            notices.push(notice);
        }
        for notice in notices {
            assert_eq!(texts_inside_the_toast(&notice), [notice.title, notice.body]);
        }
    }

    #[cfg(windows)]
    fn texts_inside_the_toast(notice: &Notice) -> Vec<String> {
        let production = toast_command(notice, "etiqueta");
        let (before_show, _) = TOAST_SCRIPT.split_once("$notifier.Show").unwrap();
        let build: String = before_show
            .lines()
            .filter(|line| !line.contains("$notifier"))
            .map(|line| format!("{line}\n"))
            .collect();
        let dump = "$toast.Content.GetElementsByTagName('text') | \
                    ForEach-Object { ([int[]][char[]]$_.InnerText) -join ' ' }";
        let mut cmd = Command::new(production.get_program());
        cmd.args(["-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!("{build}{dump}"));
        for (key, value) in production.get_envs() {
            cmd.env(key, value.expect("el aviso solo añade variables"));
        }
        let out = cmd.output().expect("PowerShell debe iniciar");
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout)
            .expect("salida numérica")
            .lines()
            .map(|line| {
                let units = line.split(' ').map(|unit| unit.parse().unwrap());
                String::from_utf16(&units.collect::<Vec<u16>>()).unwrap()
            })
            .collect()
    }

    #[cfg(windows)]
    #[test]
    fn powershell_errors_keep_their_accents() {
        assert!(TOAST_SCRIPT.is_ascii());
        let encoding = TOAST_SCRIPT
            .lines()
            .find(|line| line.contains("OutputEncoding"))
            .unwrap();
        let err = run_bounded(
            powershell(&format!("{encoding}\nthrow 'Cajón ñ ¡éxito!'")),
            Duration::from_secs(60),
        )
        .unwrap_err();
        assert!(err.message.contains("Cajón ñ ¡éxito!"), "{}", err.message);
        assert!(!err.message.contains('\u{feff}'), "{}", err.message);
    }

    #[tokio::test]
    async fn a_failing_notifier_does_not_interrupt_the_caller() {
        deliver_notice(Arc::new(FailingNotifier), Notice::piece_ready("pieza")).await;
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "muestra un aviso real; además exige CAD2BAMBU_TOAST_REAL=1"]
    fn real_toast_is_recorded_by_windows() {
        if std::env::var_os("CAD2BAMBU_TOAST_REAL").is_none() {
            return;
        }
        let started = Instant::now();
        WindowsToastNotifier
            .notify(&hostile_notice())
            .expect("Windows debe registrar el aviso");
        println!("aviso registrado en {:?}", started.elapsed());
    }
}
