use cad2bambu_core::tr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::AgentClientKind;
use crate::preflight::{CommandOutput, PreflightReport, client_install_spec};
use crate::process::{describe_limit, run_powershell};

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

                for kind in target_clients {
                    let spec = client_install_spec(&kind);
                    let mut client_steps = vec![tr!(
                        es: "Ejecuta: {} (web oficial: {})",
                        en: "Run: {} (official website: {})",
                        spec.auto_install_cmd,
                        spec.official_url,
                    )];
                    if let Some(fallback) = spec.fallback_cmd {
                        client_steps.push(tr!(
                            es: "Comando alternativo: {fallback}",
                            en: "Alternative command: {fallback}",
                        ));
                    }
                    client_steps.push(
                        tr!(
                            es: "Inicia sesión con tu cuenta en el cliente y reinicia la app de escritorio si estaba en la bandeja.",
                            en: "Sign in to the client with your account and, if the desktop app was in the system tray, restart it.",
                        ),
                    );
                    steps.push(InstallStep {
                        id: format!("agent_client_{:?}", kind),
                        title: spec.display_name.into(),
                        command: spec.auto_install_cmd.into(),
                        official_url: spec.official_url.into(),
                        manual_steps: client_steps,
                    });
                }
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallReport {
    pub executed: bool,
    pub succeeded: bool,
    pub executed_step_ids: Vec<String>,
    pub failed_step_id: Option<String>,
    pub error_message: Option<String>,
    pub guides: Vec<ManualGuideEntry>,
}

pub trait CommandRunner: Send + Sync {
    fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String>;
}

#[derive(Debug, Default)]
pub struct WindowsCommandRunner;

impl CommandRunner for WindowsCommandRunner {
    fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String> {
        run_powershell(command, INSTALL_STEP_TIMEOUT)
    }
}

pub fn run_auto_install(plan: &InstallPlan, user_confirmed: bool) -> InstallReport {
    let runner = WindowsCommandRunner;
    run_auto_install_with_runner(plan, user_confirmed, &runner)
}

pub fn run_auto_install_with_runner(
    plan: &InstallPlan,
    user_confirmed: bool,
    runner: &dyn CommandRunner,
) -> InstallReport {
    if !user_confirmed {
        let mut guides: Vec<ManualGuideEntry> = plan
            .steps
            .iter()
            .map(|step| ManualGuideEntry {
                id: step.id.clone(),
                title: step.title.clone(),
                official_url: step.official_url.clone(),
                manual_steps: step.manual_steps.clone(),
                failure_reason: None,
            })
            .collect();
        guides.extend(plan.manual_only_guides.clone());

        return InstallReport {
            executed: false,
            succeeded: false,
            executed_step_ids: Vec::new(),
            failed_step_id: None,
            error_message: Some(tr!(
                es: "Autoinstalación no confirmada por el usuario; no se ejecutó ningún comando.",
                en: "Automatic installation was not confirmed; no command was run.",
            )),
            guides,
        };
    }

    let mut executed_step_ids = Vec::new();
    for (idx, step) in plan.steps.iter().enumerate() {
        eprintln!(
            "{}",
            tr!(
                es: "Instalando {} (hasta {}). Si Windows pide permiso, acéptalo.",
                en: "Installing {} (up to {}). If Windows asks for permission, accept it.",
                step.title,
                describe_limit(INSTALL_STEP_TIMEOUT),
            )
        );
        let result = runner.run_shell_command(&step.command);
        match result {
            Ok(out) if out.success => {
                executed_step_ids.push(step.id.clone());
            }
            Ok(out) => {
                let err_msg = tr!(
                    es: "El instalador '{}' falló (código {:?}): {}",
                    en: "The installer for '{}' failed (code {:?}): {}",
                    step.title,
                    out.status_code,
                    first_non_empty(&out.stderr, &out.stdout),
                );
                let mut guides = vec![ManualGuideEntry {
                    id: step.id.clone(),
                    title: step.title.clone(),
                    official_url: step.official_url.clone(),
                    manual_steps: step.manual_steps.clone(),
                    failure_reason: Some(err_msg.clone()),
                }];
                for remaining in &plan.steps[idx + 1..] {
                    guides.push(ManualGuideEntry {
                        id: remaining.id.clone(),
                        title: remaining.title.clone(),
                        official_url: remaining.official_url.clone(),
                        manual_steps: remaining.manual_steps.clone(),
                        failure_reason: None,
                    });
                }
                guides.extend(plan.manual_only_guides.clone());

                return InstallReport {
                    executed: true,
                    succeeded: false,
                    executed_step_ids,
                    failed_step_id: Some(step.id.clone()),
                    error_message: Some(err_msg),
                    guides,
                };
            }
            Err(err) => {
                let err_msg = tr!(
                    es: "No se pudo ejecutar el instalador '{}': {err}",
                    en: "Could not run the installer for '{}': {err}",
                    step.title,
                );
                let mut guides = vec![ManualGuideEntry {
                    id: step.id.clone(),
                    title: step.title.clone(),
                    official_url: step.official_url.clone(),
                    manual_steps: step.manual_steps.clone(),
                    failure_reason: Some(err_msg.clone()),
                }];
                for remaining in &plan.steps[idx + 1..] {
                    guides.push(ManualGuideEntry {
                        id: remaining.id.clone(),
                        title: remaining.title.clone(),
                        official_url: remaining.official_url.clone(),
                        manual_steps: remaining.manual_steps.clone(),
                        failure_reason: None,
                    });
                }
                guides.extend(plan.manual_only_guides.clone());

                return InstallReport {
                    executed: true,
                    succeeded: false,
                    executed_step_ids,
                    failed_step_id: Some(step.id.clone()),
                    error_message: Some(err_msg),
                    guides,
                };
            }
        }
    }

    InstallReport {
        executed: true,
        succeeded: plan.manual_only_guides.is_empty(),
        executed_step_ids,
        failed_step_id: None,
        error_message: None,
        guides: plan.manual_only_guides.clone(),
    }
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
