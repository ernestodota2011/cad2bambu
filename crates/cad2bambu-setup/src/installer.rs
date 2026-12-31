use cad2bambu_core::tr;
use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::AgentClientKind;
use crate::preflight::{
    CommandOutput, PreflightReport, client_install_spec, connect_from_window, install_from_website,
};
use crate::process::{describe_exit, describe_limit, run_powershell, with_technical_detail};

/// Bambu Studio y cad descargan cientos de MB: el margen cubre una conexión lenta.
pub const INSTALL_STEP_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallStep {
    pub id: String,
    pub title: String,
    pub command: String,
    pub official_url: String,
    pub manual_steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManualGuideEntry {
    pub id: String,
    pub title: String,
    pub official_url: String,
    pub manual_steps: Vec<String>,
    pub failure_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallPlan {
    pub steps: Vec<InstallStep>,
    pub manual_only_guides: Vec<ManualGuideEntry>,
}

impl InstallPlan {
    pub fn from_preflight(report: &PreflightReport, selected_clients: &[AgentClientKind]) -> Self {
        let mut steps = Vec::new();
        let mut manual_only_guides = Vec::new();

        let checks = report.checks.iter().flat_map(|check| {
            if check.id == "bundled_tools" {
                report.bundled_repairs.as_slice()
            } else {
                std::slice::from_ref(check)
            }
        });
        for check in checks {
            if check.passed {
                continue;
            }

            if check.id == "agent_clients" {
                let target_clients = if !report.missing_selected_clients.is_empty() {
                    report.missing_selected_clients.clone()
                } else if selected_clients.is_empty() {
                    vec![AgentClientKind::ClaudeDesktop]
                } else {
                    selected_clients.to_vec()
                };

                steps.extend(target_clients.iter().map(client_step));
                continue;
            }

            if let Some(ref cmd) = check.auto_install_cmd {
                steps.push(InstallStep {
                    id: check.id.clone(),
                    title: check.title.clone(),
                    command: cmd.clone(),
                    official_url: check
                        .official_url
                        .clone()
                        .unwrap_or_else(|| "https://github.com/ernestodota2011/cad2bambu".into()),
                    manual_steps: check.manual_steps.clone(),
                });
            } else {
                manual_only_guides.push(ManualGuideEntry {
                    id: check.id.clone(),
                    title: check.title.clone(),
                    official_url: check
                        .official_url
                        .clone()
                        .unwrap_or_else(|| "https://github.com/ernestodota2011/cad2bambu".into()),
                    manual_steps: check.manual_steps.clone(),
                    failure_reason: None,
                });
            }
        }

        Self {
            steps,
            manual_only_guides,
        }
    }

    /// Lo que falta según una revisión hecha después de instalar. Manda la revisión y no el código de
    /// salida: winget también falla cuando el programa ya estaba.
    pub fn into_missing(
        self,
        attempted: &[InstallStep],
        failures: &StepFailures,
    ) -> Vec<ManualGuideEntry> {
        let steps = self.steps.into_iter().map(|step| ManualGuideEntry {
            id: step.id,
            title: step.title,
            official_url: step.official_url,
            manual_steps: step.manual_steps,
            failure_reason: None,
        });
        let mut missing: Vec<_> = steps.chain(self.manual_only_guides).collect();
        for guide in &mut missing {
            let was_attempted = attempted.iter().any(|step| step.id == guide.id);
            guide.failure_reason = failures.get(&guide.id).cloned().or_else(|| {
                was_attempted.then(|| {
                    tr!(
                        es: "su instalador terminó sin error, pero todavía no aparece en tu PC",
                        en: "its installer finished without errors, but it does not show up on your PC yet",
                    )
                })
            });
        }
        missing
    }
}

pub fn client_step(client: &AgentClientKind) -> InstallStep {
    let spec = client_install_spec(client);
    let manual_steps = vec![
        install_from_website(&spec),
        tr!(
            es: "Abre la app e inicia sesión con tu cuenta.",
            en: "Open the app. Sign in with your account.",
        ),
        connect_from_window(),
    ];
    InstallStep {
        id: client.option_name().into(),
        title: spec.display_name.into(),
        command: spec.auto_install_cmd.into(),
        official_url: spec.official_url.into(),
        manual_steps,
    }
}

/// Por qué falló cada paso, por su id.
pub type StepFailures = BTreeMap<String, String>;

pub trait CommandRunner: Send + Sync {
    fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String>;
}

#[derive(Debug, Default)]
pub struct WindowsCommandRunner;

impl CommandRunner for WindowsCommandRunner {
    fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String> {
        // PowerShell sale con 1 ante cualquier error, y el código propio de winget dice qué hacer.
        let script = format!(
            "{command}; if (-not $?) {{ if ($LASTEXITCODE) {{ exit $LASTEXITCODE }}; exit 1 }}"
        );
        run_powershell(&script, INSTALL_STEP_TIMEOUT)
    }
}

/// Intenta todos los pasos: si uno falla, los demás se instalan igual.
pub fn run_steps(steps: &[InstallStep], runner: &dyn CommandRunner) -> StepFailures {
    let mut failures = StepFailures::new();
    for step in steps {
        eprintln!(
            "{}",
            tr!(
                es: "Instalando {} (hasta {}). Si Windows pide permiso, acéptalo.",
                en: "Installing {} (up to {}). If Windows asks for permission, accept it.",
                step.title,
                describe_limit(INSTALL_STEP_TIMEOUT),
            )
        );
        let why = match runner.run_shell_command(&step.command) {
            Ok(out) if out.success => continue,
            Ok(out) => explain_failure(&out),
            Err(why) => why,
        };
        failures.insert(step.id.clone(), why);
    }
    failures
}

fn explain_failure(out: &CommandOutput) -> String {
    let exit = describe_exit(out.status_code);
    match out.status_code.and_then(winget_reason) {
        Some(reason) => format!("{reason} ({exit})"),
        None => with_technical_detail(
            &tr!(
                es: "no se pudo terminar la instalación. Vuelve a intentarlo; si no tienes internet, conéctate antes.",
                en: "the installation could not be finished. Try again; if you have no internet, connect first.",
            ),
            &format!("{exit}. {}", first_non_empty(&out.stderr, &out.stdout)),
        ),
    }
}

/// https://github.com/microsoft/winget-cli/blob/master/doc/windows/package-manager/winget/returnCodes.md
fn winget_reason(code: i32) -> Option<String> {
    Some(match code.cast_unsigned() {
        0x8A15_002B | 0x8A15_0061 | 0x8A15_010D => tr!(
            es: "ya hay una versión instalada; ábrela y actualízala desde el propio programa, o desinstálala y repite",
            en: "a version is already installed; open it and update it from the program itself, or uninstall it and try again",
        ),
        0x8A15_0109..=0x8A15_010B => tr!(
            es: "Windows necesita reiniciarse; reinícialo y repite",
            en: "Windows needs to restart; restart it and try again",
        ),
        0x8A15_0102 => tr!(
            es: "hay otra instalación en curso; espera a que termine y repite",
            en: "another installation is in progress; wait for it to finish and try again",
        ),
        0x8A15_0107 => tr!(
            es: "no hay conexión a internet; conéctate y repite",
            en: "there is no internet connection; connect and try again",
        ),
        0x8A15_010C => tr!(es: "se canceló la instalación", en: "the installation was canceled"),
        0x8A15_003A | 0x8A15_010F => tr!(
            es: "una norma de tu organización lo impide; pregunta a quien administra esta PC",
            en: "a rule of your organization blocks it; ask whoever manages this PC",
        ),
        _ => return None,
    })
}

fn first_non_empty(stderr: &str, stdout: &str) -> String {
    let s1 = stderr.trim();
    if !s1.is_empty() {
        return s1.to_string();
    }
    let s2 = stdout.trim();
    if !s2.is_empty() {
        return s2.to_string();
    }
    tr!(es: "sin salida detallada", en: "no details in the output")
}
