use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::{
    CAD_FIRST_USE_MB, CadServerStop, ConversionDeliverable, ConversionEngine, ConvertRequest,
    CoreError, JobLease, Language, LocalConversionEngine, ModelBuildRequest, ModelValidationReport,
    Notice, Notifier, PrinterSpec, ToolchainPaths, cad_guard, config, deliver_notice, filaments,
    guard_cad_job, handoff, is_cad_prepared, lang, prepare_cad, select_notifier, slice_amount_text,
    stop_owned_cad_server, tr, unless_cancelled, validate_filament_colors, validate_layer_height,
};
use cad2bambu_mcp::default_install_dir;
use cad2bambu_setup::cad_tool::CAD_STEP_ID;
use cad2bambu_setup::connections::{AppFamily, ConnectionState, app_connections};
use cad2bambu_setup::installer::{
    CommandRunner, InstallPlan, ManualGuideEntry, StepFailures, WindowsCommandRunner, client_step,
    run_steps,
};
use cad2bambu_setup::mcp_config::{
    McpRegistrationReport, McpTargetPaths, check_registered_apps, refresh_skill,
    register_mcp_for_clients, unregister_mcp,
};
use cad2bambu_setup::preflight::{
    PreflightConfig, SystemProbe, WindowsSystemProbe, apply_cad_privacy_hardening,
    check_agent_clients, detect_agent_clients, run_preflight,
};
use cad2bambu_setup::process::with_technical_detail;
use cad2bambu_setup::{AgentClientKind, CheckItem};
use serde_json::json;

use crate::cli::{CliCommand, default_job_name, help_text, version_text};
use crate::interrupt::interrupted;

const CAD_SERVER_IN_USE: u8 = 3;
const CAD_PRIVACY_ID: &str = "cad_privacy";
const CAD_DOWNLOADS_ID: &str = "cad_environment";
/// `setup` no falló, pero queda algo por hacer antes de poder usar cad2bambu.
const SETUP_PENDING: u8 = 2;
/// `cad doctor` contesta en menos de un segundo; `doctor` no espera más a uno que no responde.
const CAD_ANSWER_LIMIT: Duration = Duration::from_secs(20);

pub async fn execute(cmd: CliCommand) -> ExitCode {
    match cmd {
        CliCommand::Help => {
            println!("{}", help_text());
            ExitCode::SUCCESS
        }
        CliCommand::Version => {
            println!("{}", version_text());
            ExitCode::SUCCESS
        }
        CliCommand::Doctor { json } => run_doctor(json).await,
        CliCommand::Install {
            yes,
            clients,
            no_notify,
        } => {
            let probe = WindowsSystemProbe::new();
            let Some(pc) = SetupPc::this_one(&probe) else {
                return ExitCode::FAILURE;
            };
            let confirm = || yes || prompt_yes_no(&install_question());
            let missing = set_up(&pc, &clients, confirm, is_cad_prepared, prepare_cad).await;
            finish_setup(&missing, select_notifier(no_notify))
                .await
                .into()
        }
        CliCommand::InstallClients { clients } => {
            let probe = WindowsSystemProbe::new();
            exit_code(install_clients(&probe, &WindowsCommandRunner, &clients))
        }
        CliCommand::RegisterMcp { exe } => run_register_mcp(exe),
        CliCommand::Build {
            script,
            out,
            name,
            expected_size_mm,
            expected_bodies,
            expected_fits,
            expected_distances,
            json,
        } => {
            let req = ModelBuildRequest {
                job_name: default_job_name(name, &script),
                script_path: script,
                output_dir: out,
                printer: PrinterSpec::bambu_p2s_default(),
                expected_size_mm,
                expected_bodies,
                expected_fits,
                expected_distances,
            };
            run_build(LocalConversionEngine::discover, req, json, interrupted()).await
        }
        CliCommand::Convert {
            input,
            out,
            colors,
            name,
            layer_height,
            material,
            strength,
            json,
            no_notify,
        } => {
            let printer = match PrinterSpec::bambu_p2s(material.as_deref(), colors.len()) {
                Ok(printer) => printer,
                Err(err) => {
                    eprintln!("{err}");
                    return ExitCode::FAILURE;
                }
            };
            let req = ConvertRequest {
                job_id: None,
                job_name: default_job_name(name, &input),
                source_3mf: input,
                output_dir: out,
                filament_colors: colors,
                layer_height_mm: layer_height,
                strength,
                printer,
            };
            let notifier = select_notifier(no_notify);
            let interrupted = interrupted();
            exit_code(
                run_convert(
                    LocalConversionEngine::discover,
                    req,
                    json,
                    notifier,
                    interrupted,
                )
                .await,
            )
        }
        CliCommand::Mcp { no_notify } => run_mcp(select_notifier(no_notify)).await,
        CliCommand::Language { change_to } => run_language(change_to),
        CliCommand::Filaments { change_to } => run_filaments(change_to),
        CliCommand::StopCadServer => run_stop_cad_server(),
        CliCommand::GuardCadJob { record, wait } => run_guard(&record, wait),
        CliCommand::RefreshSkill => run_refresh_skill(),
        CliCommand::UnregisterMcp => run_unregister_mcp(),
    }
}

fn exit_code(succeeded: bool) -> ExitCode {
    if succeeded {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn run_doctor(json: bool) -> ExitCode {
    let install_dir = default_install_dir();
    let probe = WindowsSystemProbe::new();
    let preflight = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.clone(),
            selected_clients: Vec::new(),
        },
    );
    let cad_environment = check_cad_environment(preflight.cad_exe_path.is_some()).await;
    let registered_apps = check_registered_apps(&probe, &preflight.detected_clients);
    let (toolchain, toolchain_error) = match ToolchainPaths::discover() {
        Ok(paths) => (Some(paths), None),
        Err(err) => (None, Some(err)),
    };
    let all_ready = preflight.all_passed
        && cad_environment.passed
        && registered_apps.passed
        && toolchain.is_some();

    if json {
        let payload = json!({
            "target_install_dir": install_dir,
            "preflight": preflight,
            "cad_environment": cad_environment,
            "registered_apps": registered_apps,
            "toolchain": toolchain,
            "toolchain_error": toolchain_error.map(|err| err.to_string()),
        });
        println!("{payload:#}");
        return exit_code(all_ready);
    }

    println!(
        "{}",
        tr!(
            es: "Revisión de cad2bambu (carpeta: {})",
            en: "cad2bambu check (folder: {})",
            install_dir.display(),
        )
    );
    print_checks(&preflight.checks);
    print_checks(&[cad_environment, registered_apps]);
    if let Some(err) = toolchain_error {
        println!(
            "{}",
            tr!(
                es: "\nTodavía no se pueden crear piezas: {} {}",
                en: "\nParts cannot be created yet: {} {}",
                err.message,
                err.remedy,
            )
        );
    } else if all_ready {
        println!(
            "{}",
            tr!(es: "\nTodo listo para crear piezas.", en: "\nEverything is ready to create parts.")
        );
    }
    exit_code(all_ready)
}

async fn check_cad_environment(cad_is_installed: bool) -> CheckItem {
    let answer = if cad_is_installed {
        tokio::time::timeout(CAD_ANSWER_LIMIT, is_cad_prepared()).await
    } else {
        Ok(false)
    };
    CheckItem {
        id: CAD_DOWNLOADS_ID.into(),
        title: cad_components(),
        passed: answer == Ok(true),
        detail: match answer {
            _ if !cad_is_installed => {
                tr!(es: "Primero hay que instalar cad.", en: "cad has to be installed first.")
            }
            Ok(true) => tr!(
                es: "cad responde que ya los tiene.",
                en: "cad answers that it already has them.",
            ),
            Ok(false) => tr!(
                es: "cad responde que faltan. Son unos {CAD_FIRST_USE_MB} MB.",
                en: "cad answers that they are missing. They are about {CAD_FIRST_USE_MB} MB.",
            ),
            Err(_) => tr!(
                es: "cad no respondió en {} segundos.",
                en: "cad did not answer within {} seconds.",
                CAD_ANSWER_LIMIT.as_secs(),
            ),
        },
        official_url: None,
        manual_steps: cad_components_steps(),
        auto_install_cmd: None,
    }
}

/// Lo que `setup` consulta y cambia fuera de este proceso.
struct SetupPc<'a> {
    probe: &'a dyn SystemProbe,
    runner: &'a dyn CommandRunner,
    install_dir: PathBuf,
    cad2bambu_exe: PathBuf,
}

impl<'a> SetupPc<'a> {
    fn this_one(probe: &'a WindowsSystemProbe) -> Option<Self> {
        Some(Self {
            probe,
            runner: &WindowsCommandRunner,
            install_dir: default_install_dir(),
            cad2bambu_exe: current_exe()?,
        })
    }

    /// La línea que repite `setup`, con las apps que aún faltan de las que eligió la persona.
    fn retry_command(&self, missing_clients: &[AgentClientKind]) -> String {
        let exe = &self.cad2bambu_exe;
        let on_path = self.probe.find_in_path("cad2bambu").is_some_and(|found| {
            std::fs::canonicalize(found).ok() == std::fs::canonicalize(exe).ok()
        });
        let program = if on_path {
            "cad2bambu".into()
        } else {
            format!("& '{}'", exe.display().to_string().replace('\'', "''"))
        };
        if missing_clients.is_empty() {
            return format!("{program} setup");
        }
        let names: Vec<_> = missing_clients.iter().map(|c| c.option_name()).collect();
        format!("{program} setup --clients {}", names.join(","))
    }
}

fn current_exe() -> Option<PathBuf> {
    std::env::current_exe()
        .inspect_err(|err| {
            eprintln!(
                "{}",
                tr!(
                    es: "Windows no dice en qué carpeta está cad2bambu.exe: {err}",
                    en: "Windows does not say which folder cad2bambu.exe is in: {err}",
                )
            );
        })
        .ok()
}

/// Instala lo que la persona acepte y conecta cad2bambu a sus apps de IA pase lo que pase con lo
/// demás: así la IA puede decirle qué falta. Devuelve lo que falta para poder usarlo.
async fn set_up(
    pc: &SetupPc<'_>,
    clients: &[AgentClientKind],
    confirm: impl FnOnce() -> bool,
    cad_is_prepared: impl AsyncFn() -> bool,
    prepare_cad: impl AsyncFnOnce() -> Result<(), CoreError>,
) -> Vec<ManualGuideEntry> {
    let config = PreflightConfig {
        target_install_dir: pc.install_dir.clone(),
        selected_clients: clients.to_vec(),
    };
    println!(
        "{}",
        tr!(es: "Revisando tu PC...", en: "Checking your PC...")
    );
    let mut report = run_preflight(pc.probe, &config);
    for item in &report.checks {
        print_state(item);
    }

    let plan = InstallPlan::from_preflight(&report, clients);
    let downloads_components = plan.steps.iter().any(|step| step.id == CAD_STEP_ID)
        || (report.cad_exe_path.is_some() && !cad_is_prepared().await);
    let mut confirmed = false;
    let mut attempted: &[_] = &[];
    let mut failures = StepFailures::new();
    if !plan.steps.is_empty() || downloads_components {
        println!("{}", offer(&plan, downloads_components));
        confirmed = confirm();
        if confirmed {
            attempted = &plan.steps;
            failures = run_steps(attempted, pc.runner);
            report = run_preflight(pc.probe, &config);
        }
    }
    let mut missing =
        InstallPlan::from_preflight(&report, clients).into_missing(attempted, &failures);

    if let Some(cad) = &report.cad_exe_path {
        if let Err(err) = apply_cad_privacy_hardening(pc.probe, cad) {
            missing.push(ManualGuideEntry {
                id: CAD_PRIVACY_ID.into(),
                title: tr!(
                    es: "Apagar la telemetría y las actualizaciones automáticas de cad",
                    en: "Turn off cad telemetry and automatic updates",
                ),
                official_url: String::new(),
                manual_steps: vec![err.remedy],
                failure_reason: Some(err.message),
            });
        }
        if downloads_components {
            missing.extend(download_cad_components(confirmed, cad_is_prepared, prepare_cad).await);
        }
    }

    let registration = register_in_apps(pc.probe, &report.detected_clients, &pc.cad2bambu_exe);
    print_connected(pc, &registration);
    let problems = registration.problems;
    let connection = check_registered_apps(pc.probe, &report.detected_clients);
    let is_connected = connection.passed;
    let has_apps = !report.detected_clients.is_empty();
    if has_apps && !(is_connected && problems.is_empty()) {
        let reasons: Vec<_> = problems.iter().map(|err| err.message.as_str()).collect();
        missing.push(ManualGuideEntry {
            id: connection.id,
            title: connection.title,
            official_url: String::new(),
            manual_steps: problems
                .first()
                .map_or(connection.manual_steps, |err| vec![err.remedy.clone()]),
            failure_reason: Some(if reasons.is_empty() {
                connection.detail
            } else {
                reasons.join("; ")
            }),
        });
    }
    let retry = pc.retry_command(&report.missing_selected_clients);
    let next = next_step(&missing, &report.missing_selected_clients, &retry);
    print_what_is_next(&missing, next.as_deref(), is_connected);
    missing
}

/// Sin respuesta, o con cualquier otra cosa, no se instala nada.
fn install_question() -> String {
    tr!(
        es: "¿Quieres instalar y descargar todo esto ahora? Escribe s para sí o n para no, y pulsa Enter: ",
        en: "Do you want to install and download all of this now? Type y for yes or n for no, and press Enter: ",
    )
}

fn offer(plan: &InstallPlan, downloads_components: bool) -> String {
    let mut lines =
        vec![tr!(es: "\nEsto se puede instalar ahora:", en: "\nThis can be installed now:")];
    for step in &plan.steps {
        lines.push(format!("- {}\n  {}", step.title, step.official_url));
    }
    if downloads_components {
        lines.push(tr!(
            es: "- {}: unos {CAD_FIRST_USE_MB} MB, una sola vez. Puede tardar varios minutos según tu conexión.",
            en: "- {}: about {CAD_FIRST_USE_MB} MB, only once. It can take several minutes depending on your connection.",
            cad_components(),
        ));
    }
    if !plan.steps.is_empty() {
        lines.push(tr!(
            es: "Al confirmar, aceptas los acuerdos de licencia de esos programas y de winget.",
            en: "By confirming, you accept the license agreements of those programs and of winget.",
        ));
    }
    lines.join("\n")
}

/// Devuelve lo que queda por hacer, si cad sigue sin sus componentes.
async fn download_cad_components(
    confirmed: bool,
    cad_is_prepared: impl AsyncFn() -> bool,
    prepare_cad: impl AsyncFnOnce() -> Result<(), CoreError>,
) -> Option<ManualGuideEntry> {
    let mut failure_reason = None;
    if confirmed {
        println!(
            "{}",
            tr!(
                es: "\nDescargando los componentes de cad (unos {CAD_FIRST_USE_MB} MB). No cierres esta ventana...",
                en: "\nDownloading the cad components (about {CAD_FIRST_USE_MB} MB). Do not close this window...",
            )
        );
        let result = prepare_cad().await;
        if cad_is_prepared().await {
            println!(
                "{}",
                tr!(es: "cad ya tiene sus componentes.", en: "cad has its components.")
            );
            return None;
        }
        failure_reason = Some(match result {
            Err(err) => with_technical_detail(
                &tr!(
                    es: "no se pudieron descargar. Vuelve a intentarlo; si no tienes internet, conéctate antes.",
                    en: "they could not be downloaded. Try again; if you have no internet, connect first.",
                ),
                &err.message,
            ),
            Ok(()) => tr!(
                es: "la descarga terminó, pero cad responde que aún faltan",
                en: "the download finished, but cad answers that they are still missing",
            ),
        });
    }
    Some(ManualGuideEntry {
        id: CAD_DOWNLOADS_ID.into(),
        title: cad_components(),
        official_url: String::new(),
        manual_steps: cad_components_steps(),
        failure_reason,
    })
}

/// Lo que la ventana resuelve se hace desde ella. Instalar las apps que se eligieron y apagar la
/// telemetría de cad solo lo repite `setup`.
fn next_step(
    missing: &[ManualGuideEntry],
    missing_clients: &[AgentClientKind],
    retry: &str,
) -> Option<String> {
    let lacks = |ids: &[&str]| missing.iter().any(|guide| ids.contains(&guide.id.as_str()));
    if !missing_clients.is_empty() || lacks(&[CAD_PRIVACY_ID]) {
        return Some(tr!(
            es: "\nDespués, repite la configuración: abre PowerShell desde el menú Inicio, pega esta línea y presiona Enter:\n  {retry}",
            en: "\nThen, repeat the setup: open PowerShell from the Start menu, paste this line and press Enter:\n  {retry}",
        ));
    }
    let in_status = lacks(&[
        "system_disk",
        "vcredist_x64",
        "bambu_studio_p2s",
        "bambu_firstguide",
        CAD_STEP_ID,
        CAD_DOWNLOADS_ID,
    ]);
    let apps = AgentClientKind::ALL.map(|client| client.option_name());
    let in_connections = lacks(&apps) || lacks(&["registered_apps"]);
    match (in_status, in_connections) {
        (true, true) => Some(tr!(
            es: "\nDespués, abre cad2bambu desde el menú Inicio: pulsa «Reparar» en Estado y «Conectar» en Conexiones.",
            en: "\nThen open cad2bambu from the Start menu: press \"Repair\" under Status and \"Connect\" under Connections.",
        )),
        (true, false) => Some(tr!(
            es: "\nDespués, abre cad2bambu desde el menú Inicio y pulsa «Reparar» en Estado.",
            en: "\nThen open cad2bambu from the Start menu and press \"Repair\" under Status.",
        )),
        (false, true) => Some(tr!(
            es: "\nDespués, abre cad2bambu desde el menú Inicio y pulsa «Conectar» en Conexiones.",
            en: "\nThen open cad2bambu from the Start menu and press \"Connect\" under Connections.",
        )),
        (false, false) => None,
    }
}

fn print_what_is_next(missing: &[ManualGuideEntry], next: Option<&str>, is_connected: bool) {
    if missing.is_empty() {
        println!("\n{}", first_steps());
        return;
    }
    println!(
        "{}",
        tr!(
            es: "\nTodavía falta esto para poder usar cad2bambu:",
            en: "\nThis is still missing before you can use cad2bambu:",
        )
    );
    print_missing(missing);
    if let Some(next) = next {
        println!("{next}");
    }
    if is_connected {
        println!(
            "{}",
            tr!(
                es: "\ncad2bambu ya está conectado a tu app de IA: ciérrala por completo, ábrela y pídele que revise qué le falta a cad2bambu.",
                en: "\ncad2bambu is already connected to your AI app: close it completely, open it and ask it to check what cad2bambu is missing.",
            )
        );
    }
}

fn first_steps() -> String {
    tr!(
        es: "Todo listo. Para empezar:\n\
             1. Cierra por completo tu app de IA, también junto al reloj de Windows, y vuelve a abrirla.\n\
             2. Inicia sesión en ella con tu cuenta.\n\
             3. Pídele una pieza, por ejemplo: Diseña una caja de 60 x 40 x 30 mm con cad2bambu y prepárala para mi Bambu Lab P2S.",
        en: "All set. To get started:\n\
             1. Close your AI app completely, also next to the Windows clock, and open it again.\n\
             2. Sign in to it with your account.\n\
             3. Ask it for a part, for example: Design a 60 x 40 x 30 mm box with cad2bambu and prepare it for my Bambu Lab P2S.",
    )
}

fn print_missing(missing: &[ManualGuideEntry]) {
    for guide in missing {
        println!("- {}", guide.title);
        if let Some(reason) = &guide.failure_reason {
            println!(
                "{}",
                tr!(es: "  Motivo: {reason}", en: "  Reason: {reason}")
            );
        }
        for step in &guide.manual_steps {
            println!("  * {step}");
        }
    }
}

/// Avisa si falta algo y devuelve el código de salida: 1 si algo falló y 2 si solo está pendiente.
async fn finish_setup(missing: &[ManualGuideEntry], notifier: Arc<dyn Notifier>) -> u8 {
    let failed: Vec<&str> = missing
        .iter()
        .filter(|guide| guide.failure_reason.is_some())
        .map(|guide| guide.title.as_str())
        .collect();
    let (notice, code) = match failed[..] {
        _ if missing.is_empty() => return 0,
        [] => {
            let pending: Vec<_> = missing.iter().map(|guide| guide.title.clone()).collect();
            (Notice::installer_pending(&pending), SETUP_PENDING)
        }
        [only] => (Notice::installer_failed(Some(only)), 1),
        _ => (Notice::installer_failed(None), 1),
    };
    deliver_notice(notifier, notice).await;
    code
}

/// Instala las apps marcadas en una instalación silenciosa: no pregunta nada ni toca nada más.
fn install_clients(
    probe: &dyn SystemProbe,
    runner: &dyn CommandRunner,
    clients: &[AgentClientKind],
) -> bool {
    let steps_for_missing = || {
        let (_, _, missing) = check_agent_clients(probe, clients);
        missing.iter().map(client_step).collect::<Vec<_>>()
    };
    let steps = steps_for_missing();
    let failures = run_steps(&steps, runner);
    let after = InstallPlan {
        steps: steps_for_missing(),
        manual_only_guides: Vec::new(),
    };
    let missing = after.into_missing(&steps, &failures);
    if missing.is_empty() {
        println!(
            "{}",
            tr!(
                es: "Las apps de IA marcadas están instaladas.",
                en: "The selected AI apps are installed.",
            )
        );
    } else {
        println!(
            "{}",
            tr!(es: "No se pudo instalar:", en: "These could not be installed:")
        );
        print_missing(&missing);
    }
    println!(
        "{}",
        tr!(
            es: "Para conectar cad2bambu a tus apps de IA, ábrelo desde el menú Inicio y pulsa «Conectar» en Conexiones.",
            en: "To connect cad2bambu to your AI apps, open it from the Start menu and press \"Connect\" under Connections.",
        )
    );
    missing.is_empty()
}

fn cad_components() -> String {
    tr!(es: "Componentes que cad descarga en su primer uso", en: "Components that cad downloads on its first use")
}

fn cad_components_steps() -> Vec<String> {
    vec![tr!(
        es: "Abre cad2bambu desde el menú Inicio, con internet, y pulsa «Reparar» en Estado. Si no, se descargarán con la primera pieza que pidas, que tardará más.",
        en: "Open cad2bambu from the Start menu, with internet, and press \"Repair\" under Status. Otherwise, they will be downloaded with the first part you ask for, which will take longer.",
    )]
}

fn run_register_mcp(exe: Option<PathBuf>) -> ExitCode {
    let probe = WindowsSystemProbe::new();
    let Some(exe_path) = exe.or_else(current_exe) else {
        return ExitCode::FAILURE;
    };
    if !exe_path.is_file() {
        eprintln!(
            "{}",
            tr!(
                es: "Advertencia: el ejecutable indicado no existe en disco todavía: {}",
                en: "Warning: the given executable does not exist on disk yet: {}",
                exe_path.display(),
            )
        );
    }

    let clients = detect_agent_clients(&probe);
    if clients.is_empty() {
        eprintln!(
            "{}",
            tr!(
                es: "No se encontró ninguna app de IA compatible (Claude, ChatGPT, Codex o Antigravity). Instala una y repítelo.",
                en: "No compatible AI app was found (Claude, ChatGPT, Codex or Antigravity). Install one and try again.",
            )
        );
        return ExitCode::FAILURE;
    }

    let report = register_in_apps(&probe, &clients, &exe_path);
    print_registered_files(&report);
    for problem in &report.problems {
        eprintln!("\n{}\n{}", problem.message, problem.remedy);
    }
    exit_code(report.problems.is_empty())
}

fn register_in_apps(
    probe: &dyn SystemProbe,
    clients: &[AgentClientKind],
    cad2bambu_exe: &Path,
) -> McpRegistrationReport {
    match McpTargetPaths::from_probe(probe) {
        Ok(targets) => register_mcp_for_clients(&targets, clients, cad2bambu_exe),
        Err(err) => McpRegistrationReport {
            problems: vec![err],
            ..Default::default()
        },
    }
}

/// `register-mcp` es una orden técnica: dice qué archivos cambió.
fn print_registered_files(report: &McpRegistrationReport) {
    if !report.updated_files.is_empty() {
        println!(
            "{}",
            tr!(
                es: "\ncad2bambu quedó registrado en {} archivo(s) de tus apps de IA:",
                en: "\ncad2bambu is registered in {} file(s) of your AI apps:",
                report.updated_files.len(),
            )
        );
        for path in &report.updated_files {
            println!("  - {}", path.display());
        }
    }
    for folder in &report.skill_folders {
        println!(
            "{}",
            tr!(
                es: "Skill de cad2bambu instalada en {}.",
                en: "cad2bambu skill installed in {}.",
                folder.display(),
            )
        );
    }
    print_skill_problems(report);
}

/// `setup` dice qué apps quedaron conectadas, no en qué archivos.
fn print_connected(pc: &SetupPc<'_>, report: &McpRegistrationReport) {
    if !report.updated_files.is_empty()
        && let Ok(connections) = app_connections(pc.probe, &pc.cad2bambu_exe)
    {
        let connected: Vec<AppFamily> = connections
            .into_iter()
            .filter(|connection| connection.state == ConnectionState::Connected)
            .map(|connection| connection.family)
            .collect();
        if !connected.is_empty() {
            println!("{}", connected_apps_line(&connected));
        }
    }
    if !report.skill_folders.is_empty() {
        println!(
            "{}",
            tr!(
                es: "También se instaló la guía para que tu IA sepa usar cad2bambu.",
                en: "The guide that teaches your AI to use cad2bambu was installed too.",
            )
        );
    }
    print_skill_problems(report);
}

/// Los mismos nombres que la pestaña Conexiones de la ventana.
fn connected_apps_line(families: &[AppFamily]) -> String {
    let names: Vec<String> = families
        .iter()
        .map(|family| match family {
            AppFamily::Claude => "Claude".into(),
            AppFamily::OpenAi => tr!(es: "ChatGPT y Codex", en: "ChatGPT and Codex"),
            AppFamily::Antigravity => "Antigravity".into(),
        })
        .collect();
    let names = names.join(", ");
    tr!(es: "\ncad2bambu quedó conectado con: {names}.", en: "\ncad2bambu is connected to: {names}.")
}

fn print_skill_problems(report: &McpRegistrationReport) {
    for problem in &report.skill_problems {
        eprintln!("{}\n{}", problem.message, problem.remedy);
    }
}

async fn run_build<E: ConversionEngine>(
    discover: impl FnOnce() -> Result<E, CoreError>,
    req: ModelBuildRequest,
    json: bool,
    interrupted: impl Future<Output = ()>,
) -> ExitCode {
    let engine = match discover() {
        Ok(engine) => engine,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "Error descubriendo toolchain: {err}",
                    en: "Could not find the toolchain: {err}",
                )
            );
            return ExitCode::FAILURE;
        }
    };

    let built = async {
        let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
        let report = engine.build_model(&mut job, &req).await?;
        job.publish().await?;
        Ok::<_, CoreError>(report)
    };
    let Some(built) = unless_cancelled(interrupted, built).await else {
        print_interrupted();
        return ExitCode::FAILURE;
    };
    match built {
        Ok(report) => {
            if json {
                match serde_json::to_string_pretty(&report) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!(
                            "{}",
                            tr!(
                                es: "Error serializando reporte: {err}",
                                en: "Could not serialize the report: {err}",
                            )
                        );
                        return ExitCode::FAILURE;
                    }
                }
            } else {
                println!("{}", format_build_report(&report));
            }
            if report.passed && report.fits_bed {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!(
                "{}",
                tr!(es: "Error en build: {err}", en: "build failed: {err}")
            );
            ExitCode::FAILURE
        }
    }
}

async fn run_convert<E: ConversionEngine>(
    discover: impl FnOnce() -> Result<E, CoreError>,
    req: ConvertRequest,
    json: bool,
    notifier: Arc<dyn Notifier>,
    interrupted: impl Future<Output = ()>,
) -> bool {
    if let Err(err) = validate_filament_colors(&req.filament_colors) {
        eprintln!(
            "{}",
            tr!(es: "Colores inválidos: {err}", en: "Invalid colors: {err}")
        );
        return false;
    }
    if let Err(err) = validate_layer_height(req.layer_height_mm, req.printer.nozzle_mm) {
        eprintln!(
            "{}",
            tr!(es: "Altura de capa inválida: {err}", en: "Invalid layer height: {err}")
        );
        return false;
    }

    let engine = match discover() {
        Ok(engine) => engine,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "Error descubriendo toolchain: {err}",
                    en: "Could not find the toolchain: {err}",
                )
            );
            return false;
        }
    };

    let converted = async {
        let mut job = JobLease::open(&req.output_dir, &req.job_name)?;
        let deliverable = engine.convert(&mut job, &req).await?;
        job.publish().await?;
        Ok::<_, CoreError>(deliverable)
    };
    let Some(converted) = unless_cancelled(interrupted, converted).await else {
        print_interrupted();
        return false;
    };
    match converted {
        Ok(deliverable) => {
            if json {
                match serde_json::to_string_pretty(&deliverable) {
                    Ok(text) => println!("{text}"),
                    Err(err) => {
                        eprintln!(
                            "{}",
                            tr!(
                                es: "Error serializando entregable: {err}",
                                en: "Could not serialize the result: {err}",
                            )
                        );
                        return false;
                    }
                }
            } else {
                println!("{}", format_convert_deliverable(&deliverable));
            }
            deliver_notice(notifier, Notice::piece_ready(&req.job_name)).await;
            true
        }
        Err(err) => {
            eprintln!(
                "{}",
                tr!(es: "Error en convert: {err}", en: "convert failed: {err}")
            );
            false
        }
    }
}

fn print_interrupted() {
    // Si se cerró la ventana puede no haber dónde escribir, y `eprintln!` entraría en pánico.
    let _ = writeln!(
        io::stderr(),
        "{}",
        tr!(
            es: "Trabajo detenido. No se guardó nada.",
            en: "Job stopped. Nothing was saved.",
        )
    );
}

async fn run_mcp(notifier: Arc<dyn Notifier>) -> ExitCode {
    match cad2bambu_mcp::serve_stdio(notifier).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "Error en servidor MCP stdio: {err}",
                    en: "Error in the MCP stdio server: {err}",
                )
            );
            ExitCode::FAILURE
        }
    }
}

fn run_language(change_to: Option<Language>) -> ExitCode {
    if let Some(language) = change_to {
        let Some(path) = config::config_path() else {
            eprintln!(
                "{}",
                tr!(
                    es: "Windows no indica cuál es la carpeta de tu usuario, y ahí se guarda el idioma.",
                    en: "Windows does not say which folder is your user folder, where the language is saved.",
                )
            );
            return ExitCode::FAILURE;
        };
        if let Err(err) = lang::save_language(&path, language) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        lang::set_current(language);
        println!(
            "{}",
            tr!(
                es: "Idioma guardado en {}. Reinicia tu app de IA para que cad2bambu lo use también ahí.",
                en: "Language saved in {}. Restart your AI app so that cad2bambu uses it there too.",
                path.display(),
            )
        );
    }
    let active = lang::detect();
    println!(
        "{}",
        tr!(
            es: "Idioma actual: {}\nOrigen: {}",
            en: "Current language: {}\nSource: {}",
            active.language,
            active.source,
        )
    );
    ExitCode::SUCCESS
}

fn run_filaments(change_to: Option<usize>) -> ExitCode {
    if let Some(count) = change_to {
        let Some(path) = config::config_path() else {
            eprintln!(
                "{}",
                tr!(
                    es: "Windows no indica cuál es la carpeta de tu usuario, y ahí se guarda el ajuste.",
                    en: "Windows does not say which folder is your user folder, where the setting is saved.",
                )
            );
            return ExitCode::FAILURE;
        };
        if let Err(err) = filaments::save_slots(&path, count) {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
        println!(
            "{}",
            tr!(
                es: "Ajuste guardado en {}. Se aplica desde la próxima conversión, sin reiniciar tu app de IA.",
                en: "Setting saved in {}. It applies from the next conversion, without restarting your AI app.",
                path.display(),
            )
        );
    }
    let active = filaments::detect();
    if let Some(warning) = &active.warning {
        eprintln!("cad2bambu: {warning}");
    }
    println!(
        "{}",
        tr!(
            es: "Filamentos cargables: {}\nOrigen: {}",
            en: "Loadable filaments: {}\nSource: {}",
            active.count,
            active.source,
        )
    );
    ExitCode::SUCCESS
}

fn run_guard(record: &Path, wait: bool) -> ExitCode {
    let done = if wait {
        guard_cad_job(record).map_err(|e| e.to_string())
    } else {
        cad_guard::detach(record).map_err(|e| e.to_string())
    };
    if let Err(e) = done {
        eprintln!("{e}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

/// Códigos que lee el instalador: 0, se puede seguir; [`CAD_SERVER_IN_USE`], hay un trabajo en
/// curso; 1, no se pudo comprobar.
fn run_stop_cad_server() -> ExitCode {
    match stop_owned_cad_server() {
        Ok(CadServerStop::InUse) => {
            eprintln!(
                "{}",
                tr!(
                    es: "Hay un trabajo de cad2bambu en curso. Espera a que termine o ciérralo y repite.",
                    en: "A cad2bambu job is running. Wait for it to finish, or close it, and try again.",
                )
            );
            ExitCode::from(CAD_SERVER_IN_USE)
        }
        Ok(CadServerStop::Stopped) => {
            println!(
                "{}",
                tr!(es: "Servidor de cad apagado.", en: "cad server stopped.")
            );
            ExitCode::SUCCESS
        }
        Ok(CadServerStop::NothingToStop) => {
            println!(
                "{}",
                tr!(
                    es: "No hay un servidor de cad de cad2bambu encendido.",
                    en: "No cad server started by cad2bambu is running.",
                )
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

/// Lo llama el desinstalador, que muestra al usuario lo que salga por stderr.
fn target_paths() -> Option<McpTargetPaths> {
    McpTargetPaths::from_probe(&WindowsSystemProbe::new())
        .map_err(|err| eprintln!("{}\n{}", err.message, err.remedy))
        .ok()
}

fn run_refresh_skill() -> ExitCode {
    let Some(targets) = target_paths() else {
        return ExitCode::FAILURE;
    };
    let report = refresh_skill(&targets);
    print_registered_files(&report);
    exit_code(report.skill_problems.is_empty())
}

fn run_unregister_mcp() -> ExitCode {
    let (Some(exe), Some(targets)) = (current_exe(), target_paths()) else {
        return ExitCode::FAILURE;
    };
    let report = unregister_mcp(&targets, &exe);
    println!(
        "{}",
        tr!(
            es: "cad2bambu se quitó de {} archivo(s) de tus apps de IA.",
            en: "cad2bambu was removed from {} file(s) of your AI apps.",
            report.updated_files.len(),
        )
    );
    for path in &report.updated_files {
        println!("  - {}", path.display());
    }
    for folder in &report.skill_folders {
        println!(
            "{}",
            tr!(
                es: "Se borró la skill de cad2bambu de {}.",
                en: "The cad2bambu skill was deleted from {}.",
                folder.display(),
            )
        );
    }
    for problem in &report.problems {
        eprintln!("{}\n{}", problem.message, problem.remedy);
    }
    exit_code(report.problems.is_empty())
}

fn print_state(item: &CheckItem) {
    let state = if item.passed {
        "OK".into()
    } else {
        tr!(es: "FALTA", en: "MISSING")
    };
    println!("- [{state}] {}: {}", item.title, item.detail);
}

fn print_checks(checks: &[CheckItem]) {
    for item in checks {
        print_state(item);
        if !item.passed {
            if let Some(ref url) = item.official_url {
                println!(
                    "{}",
                    tr!(es: "  Web oficial: {url}", en: "  Official website: {url}")
                );
            }
            for step in &item.manual_steps {
                println!("{}", tr!(es: "  Paso: {step}", en: "  Step: {step}"));
            }
        }
    }
}

fn format_build_report(report: &ModelValidationReport) -> String {
    let mut lines = vec![tr!(
        es: "Validación CAD: {} | Objetos: {} ({}) | Cuerpos separados: {} | Cama 256x256 mm: {}",
        en: "CAD validation: {} | Objects: {} ({}) | Separate bodies: {} | 256x256 mm bed: {}",
        if report.passed {
            tr!(es: "APROBADA", en: "PASSED")
        } else {
            tr!(es: "FALLÓ", en: "FAILED")
        },
        report.object_count,
        report.object_names.join(", "),
        report.body_count,
        if report.fits_bed {
            tr!(es: "cabe", en: "fits")
        } else {
            tr!(es: "excede", en: "does not fit")
        },
    )];
    if let Some([dx, dy, dz]) = report.bounds_mm {
        lines.push(tr!(
            es: "Dimensiones: {dx:.2} x {dy:.2} x {dz:.2} mm",
            en: "Dimensions: {dx:.2} x {dy:.2} x {dz:.2} mm",
        ));
    }
    lines.push(tr!(es: "3MF base: {}", en: "Base 3MF: {}", report.source_3mf.display()));
    for png in &report.snapshot_paths {
        lines.push(tr!(es: "Vista PNG: {}", en: "PNG view: {}", png.display()));
    }
    for measure in report.measure_lines() {
        lines.push(tr!(es: "Medida {measure}", en: "Measure {measure}"));
    }
    for finding in &report.findings {
        lines.push(tr!(es: "Hallazgo: {finding}", en: "Finding: {finding}"));
    }
    lines.join("\n")
}

fn format_convert_deliverable(deliverable: &ConversionDeliverable) -> String {
    let s = &deliverable.summary;
    let mut lines = vec![
        tr!(
            es: "Conversión Bambu Lab P2S lista ({}):",
            en: "Bambu Lab P2S conversion ready ({}):",
            if deliverable.is_multicolor {
                tr!(es: "multicolor", en: "multicolor")
            } else {
                tr!(es: "1 color", en: "single color")
            },
        ),
        tr!(es: "  Trabajo (job_id): {}", en: "  Job (job_id): {}", deliverable.job_id),
        tr!(es: "  Manifiesto: {}", en: "  Manifest: {}", deliverable.manifest_json.display()),
        tr!(es: "  Proyecto editable: {}", en: "  Editable project: {}", deliverable.project_3mf.display()),
        tr!(
            es: "  Listo para imprimir: {}",
            en: "  Ready to print: {}",
            deliverable.sliced_gcode_3mf.display(),
        ),
    ];
    if let Some(ref preview) = deliverable.preview_png {
        lines.push(tr!(es: "  Vista previa PNG: {}", en: "  PNG preview: {}", preview.display()));
    }
    lines.push(tr!(
        es: "  Tiempo estimado: {} | Peso total: {} | Cambios de filamento: {}",
        en: "  Estimated time: {} | Total weight: {} | Filament changes: {}",
        match s.estimated_seconds {
            0 => slice_amount_text(0.0, "s"),
            seconds => format!("{seconds} s"),
        },
        slice_amount_text(s.total_weight_grams, "g"),
        s.filament_changes,
    ));
    for fil in &s.filaments {
        lines.push(tr!(
            es: "  Filamento #{} ({}, {}): {} ({}){}",
            en: "  Filament #{} ({}, {}): {} ({}){}",
            fil.filament_id,
            fil.filament_type,
            fil.hex_color,
            slice_amount_text(fil.used_grams, "g"),
            slice_amount_text(fil.used_meters, "m"),
            handoff::slot_note(deliverable, fil.filament_id),
        ));
    }
    for warning in &s.warnings {
        lines.push(tr!(es: "  Advertencia: {warning}", en: "  Warning: {warning}"));
    }
    lines.join("\n")
}

fn prompt_yes_no(prompt: &str) -> bool {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    if io::stdin().read_line(&mut line).is_err() {
        return false;
    }
    is_yes(&line)
}

/// Vale en los dos idiomas: quien lee la pregunta en inglés puede responder por costumbre «sí».
fn is_yes(answer: &str) -> bool {
    matches!(
        answer.trim().to_lowercase().as_str(),
        "s" | "si" | "sí" | "y" | "yes"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::parse_args;
    use cad2bambu_core::lang::use_in_this_thread;
    use cad2bambu_core::{
        ErrorCode, InspectedPart, LogoReport, LogoRequest, NoticeKind, PartRequest, SliceSummary,
        Strength,
    };
    use cad2bambu_setup::cad_tool::cad_exe;
    use cad2bambu_setup::preflight::{CommandOutput, MockSystemProbe};
    use std::future::pending;
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeEngine {
        fails: bool,
        /// No termina nunca.
        hangs: bool,
        approves: bool,
        conversions: Arc<AtomicUsize>,
    }

    fn fake_failure() -> CoreError {
        CoreError::new(ErrorCode::ProcessFailed, "falla simulada", "ninguna")
    }

    fn deliverable(output_dir: &Path) -> ConversionDeliverable {
        ConversionDeliverable {
            job_id: "trabajo-123".into(),
            manifest_json: output_dir.join("manifest.json"),
            project_3mf: output_dir.join("pieza.3mf"),
            sliced_gcode_3mf: output_dir.join("pieza.gcode.3mf"),
            preview_png: None,
            is_multicolor: false,
            summary: SliceSummary {
                estimated_seconds: 60,
                total_weight_grams: 1.0,
                filament_changes: 0,
                filaments: Vec::new(),
                warnings: Vec::new(),
                printer_model_id: "N7".into(),
                filament_maps: "1".into(),
            },
        }
    }

    impl ConversionEngine for FakeEngine {
        async fn inspect_logo(&self, _req: &LogoRequest) -> Result<LogoReport, CoreError> {
            unreachable!("ningún comando revisa logos")
        }

        async fn inspect_part(&self, _req: &PartRequest) -> Result<InspectedPart, CoreError> {
            unreachable!("ningún comando revisa piezas")
        }

        async fn build_model(
            &self,
            _job: &mut JobLease,
            _req: &ModelBuildRequest,
        ) -> Result<ModelValidationReport, CoreError> {
            if self.hangs {
                return pending().await;
            }
            if self.fails {
                return Err(fake_failure());
            }
            Ok(ModelValidationReport {
                passed: self.approves,
                object_count: 1,
                body_count: 1,
                object_names: Vec::new(),
                bounds_mm: None,
                fits_bed: true,
                snapshot_paths: Vec::new(),
                measures: Vec::new(),
                unlettered: 0,
                findings: Vec::new(),
                source_3mf: "m.3mf".into(),
            })
        }

        async fn convert(
            &self,
            _job: &mut JobLease,
            req: &ConvertRequest,
        ) -> Result<ConversionDeliverable, CoreError> {
            self.conversions.fetch_add(1, Ordering::SeqCst);
            if self.hangs {
                return pending().await;
            }
            if self.fails {
                return Err(fake_failure());
            }
            Ok(deliverable(&req.output_dir))
        }
    }

    #[derive(Default)]
    struct RecordingNotifier {
        notices: Mutex<Vec<Notice>>,
        fails: bool,
    }

    impl RecordingNotifier {
        fn kinds(&self) -> Vec<NoticeKind> {
            let notices = self.notices.lock().unwrap();
            notices.iter().map(|n| n.kind.clone()).collect()
        }
    }

    impl Notifier for RecordingNotifier {
        fn notify(&self, notice: &Notice) -> Result<(), CoreError> {
            self.notices.lock().unwrap().push(notice.clone());
            if self.fails {
                Err(fake_failure())
            } else {
                Ok(())
            }
        }
    }

    async fn convert_with(
        color: &str,
        engine_fails: bool,
        notifier: Arc<RecordingNotifier>,
    ) -> (bool, usize) {
        let conversions = Arc::new(AtomicUsize::new(0));
        let engine = FakeEngine {
            fails: engine_fails,
            hangs: false,
            approves: true,
            conversions: conversions.clone(),
        };
        let out = tempfile::tempdir().unwrap();
        let req = ConvertRequest {
            job_id: None,
            source_3mf: "pieza.cad.3mf".into(),
            output_dir: out.path().to_path_buf(),
            job_name: "pieza".into(),
            filament_colors: vec![color.into()],
            layer_height_mm: None,
            strength: Strength::Normal,
            printer: PrinterSpec::bambu_p2s_default(),
        };
        let succeeded = run_convert(move || Ok(engine), req, false, notifier, pending()).await;
        (succeeded, conversions.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn convert_notifies_only_after_a_successful_conversion() {
        for (color, engine_fails, expected_conversions, expected_notices) in [
            ("#4A6FA5", false, 1, 1),
            ("rojo", false, 0, 0),
            ("#4A6FA5", true, 1, 0),
        ] {
            let notifier = Arc::new(RecordingNotifier::default());
            let (succeeded, conversions) =
                convert_with(color, engine_fails, notifier.clone()).await;
            assert_eq!(succeeded, expected_notices == 1);
            assert_eq!(conversions, expected_conversions);
            assert_eq!(
                notifier.kinds(),
                vec![NoticeKind::PieceReady; expected_notices]
            );
        }
    }

    #[tokio::test]
    async fn build_succeeds_only_with_an_approved_model() {
        for (fails, approves, expected) in [
            (false, true, ExitCode::SUCCESS),
            (false, false, ExitCode::FAILURE),
            (true, true, ExitCode::FAILURE),
        ] {
            for json in [false, true] {
                let out = tempfile::tempdir().unwrap();
                let engine = FakeEngine {
                    fails,
                    hangs: false,
                    approves,
                    conversions: Arc::default(),
                };
                let req = ModelBuildRequest {
                    script_path: "pieza.py".into(),
                    output_dir: out.path().to_path_buf(),
                    job_name: "pieza".into(),
                    printer: PrinterSpec::bambu_p2s_default(),
                    expected_size_mm: None,
                    expected_bodies: None,
                    expected_fits: Vec::new(),
                    expected_distances: Vec::new(),
                };
                let code = run_build(move || Ok(engine), req, json, pending()).await;
                assert_eq!(code, expected, "{fails} {approves} {json}");
            }
        }
    }

    #[tokio::test]
    async fn an_interrupted_job_fails_without_a_notice_and_frees_its_folder() {
        let out = tempfile::tempdir().unwrap();
        let hangs = || FakeEngine {
            fails: false,
            hangs: true,
            approves: true,
            conversions: Arc::default(),
        };
        let stop = || tokio::time::sleep(std::time::Duration::from_millis(50));
        let build = ModelBuildRequest {
            script_path: "pieza.py".into(),
            output_dir: out.path().to_path_buf(),
            job_name: "pieza".into(),
            printer: PrinterSpec::bambu_p2s_default(),
            expected_size_mm: None,
            expected_bodies: None,
            expected_fits: Vec::new(),
            expected_distances: Vec::new(),
        };
        let code = run_build(|| Ok(hangs()), build, false, stop()).await;
        assert_eq!(code, ExitCode::FAILURE);
        JobLease::open(out.path(), "pieza").unwrap();

        let convert = ConvertRequest {
            job_id: None,
            source_3mf: "pieza.cad.3mf".into(),
            output_dir: out.path().to_path_buf(),
            job_name: "pieza".into(),
            filament_colors: vec!["#4A6FA5".into()],
            layer_height_mm: None,
            strength: Strength::Normal,
            printer: PrinterSpec::bambu_p2s_default(),
        };
        let notifier = Arc::new(RecordingNotifier::default());
        assert!(!run_convert(|| Ok(hangs()), convert, false, notifier.clone(), stop()).await);
        assert!(notifier.kinds().is_empty());
        JobLease::open(out.path(), "pieza").unwrap();
    }

    /// Una PC simulada cuyas carpetas de usuario están en `dir`: `setup` no toca nada fuera de ahí.
    struct FakePc {
        dir: tempfile::TempDir,
        probe: MockSystemProbe,
        commands: Mutex<Vec<String>>,
    }

    /// Todos los instaladores fallan.
    impl CommandRunner for FakePc {
        fn run_shell_command(&self, command: &str) -> Result<CommandOutput, String> {
            self.commands.lock().unwrap().push(command.into());
            Ok(CommandOutput {
                success: false,
                status_code: Some(5),
                stdout: String::new(),
                stderr: "sin red".into(),
            })
        }
    }

    impl FakePc {
        fn healthy() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let mut probe = MockSystemProbe::healthy_windows_default(dir.path());
            for (variable, folder) in [
                ("USERPROFILE", dir.path().to_path_buf()),
                ("APPDATA", dir.path().join("Roaming")),
                ("LOCALAPPDATA", dir.path().join("Local")),
            ] {
                probe.set_env(variable, &folder.to_string_lossy());
            }
            probe.add_file_path(
                &dir.path().join("Roaming/BambuStudio/BambuStudio.conf"),
                "{\"firstguide\": {\"finish\": true}}",
            );
            std::fs::write(dir.path().join("cad2bambu.exe"), "").unwrap();
            Self {
                dir,
                probe,
                commands: Mutex::default(),
            }
        }

        fn without_bambu_studio() -> Self {
            let mut pc = Self::healthy();
            let exe = Path::new(r"C:\Program Files\Bambu Studio\bambu-studio.exe");
            pc.probe.remove_file(exe);
            pc
        }

        fn as_setup(&self) -> SetupPc<'_> {
            SetupPc {
                probe: &self.probe,
                runner: self,
                install_dir: self.dir.path().into(),
                cad2bambu_exe: self.dir.path().join("cad2bambu.exe"),
            }
        }

        async fn set_up(
            &self,
            clients: &[AgentClientKind],
            answer: bool,
            cad_is_prepared: bool,
        ) -> (Vec<ManualGuideEntry>, u8) {
            let missing = set_up(
                &self.as_setup(),
                clients,
                || answer,
                async || cad_is_prepared,
                async || Err(fake_failure()),
            )
            .await;
            let notifier = Arc::new(RecordingNotifier::default());
            let code = finish_setup(&missing, notifier.clone()).await;
            let expected_notices = usize::from(code != 0);
            assert_eq!(
                notifier.kinds(),
                vec![NoticeKind::InstallerBlocked; expected_notices]
            );
            (missing, code)
        }

        fn is_connected_to_claude(&self) -> bool {
            std::fs::read_to_string(self.dir.path().join(".claude.json"))
                .is_ok_and(|text| text.contains("cad2bambu.exe"))
        }

        fn commands(&self) -> Vec<String> {
            self.commands.lock().unwrap().clone()
        }
    }

    fn ids(missing: &[ManualGuideEntry]) -> Vec<&str> {
        missing.iter().map(|guide| guide.id.as_str()).collect()
    }

    #[tokio::test]
    async fn setup_is_ready_only_when_nothing_is_missing() {
        let pc = FakePc::healthy();
        assert_eq!(pc.set_up(&[], false, true).await, (vec![], 0));
        assert!(pc.is_connected_to_claude());
        assert!(pc.commands().is_empty());
    }

    #[tokio::test]
    async fn answering_no_connects_the_apps_and_leaves_the_rest_pending() {
        let pc = FakePc::without_bambu_studio();
        let (missing, code) = pc.set_up(&[], false, false).await;
        assert_eq!(code, SETUP_PENDING);
        assert_eq!(ids(&missing), ["bambu_studio_p2s", "cad_environment"]);
        assert!(missing.iter().all(|guide| guide.failure_reason.is_none()));
        assert!(pc.commands().is_empty());
        assert!(pc.is_connected_to_claude());
    }

    #[tokio::test]
    async fn a_failure_does_not_stop_the_rest_nor_the_connection() {
        let pc = FakePc::without_bambu_studio();
        let chosen = [AgentClientKind::ClaudeCli, AgentClientKind::CodexCli];
        let (missing, code) = pc.set_up(&chosen, true, false).await;
        assert_eq!(code, 1);
        assert_eq!(
            ids(&missing),
            ["codex-cli", "bambu_studio_p2s", "cad_environment"]
        );
        for guide in &missing[..2] {
            assert!(guide.failure_reason.as_ref().unwrap().contains("sin red"));
        }
        let download = missing[2].failure_reason.as_ref().unwrap();
        let (plain, detail) = download.split_once("Technical detail: ").unwrap();
        assert!(!plain.contains("falla simulada"), "{download}");
        assert!(detail.contains("falla simulada"), "{download}");
        assert_eq!(pc.commands().len(), 2);
        assert!(pc.is_connected_to_claude());
    }

    #[tokio::test]
    async fn setup_believes_cad_and_not_the_download_that_says_it_worked() {
        let pc = FakePc::healthy();
        let missing = set_up(
            &pc.as_setup(),
            &[],
            || true,
            async || false,
            async || Ok(()),
        )
        .await;
        assert_eq!(ids(&missing), ["cad_environment"]);
        assert!(missing[0].failure_reason.is_some());
    }

    #[tokio::test]
    async fn an_app_with_a_broken_config_fails_setup_and_the_others_are_connected() {
        let mut pc = FakePc::healthy();
        pc.probe.add_path_bin("codex", r"C:\codex.exe".into());
        let config = pc.dir.path().join(".codex").join("config.toml");
        std::fs::create_dir(config.parent().unwrap()).unwrap();
        std::fs::write(&config, "roto").unwrap();
        let (missing, code) = pc.set_up(&[], false, true).await;
        assert_eq!(code, 1);
        let [only] = &missing[..] else {
            panic!("{missing:?}");
        };
        let reason = only.failure_reason.as_ref().unwrap();
        assert!(reason.contains(&config.display().to_string()), "{reason}");
        assert!(pc.is_connected_to_claude());
    }

    #[tokio::test]
    async fn a_cad_that_is_not_ours_keeps_its_settings() {
        for (answer, touched) in [("cad 0.11.30", true), ("cad 0.11.29", false)] {
            let mut pc = FakePc::healthy();
            pc.probe.set_env("CAD2BAMBU_CAD_EXE", r"D:\suyo\cad.exe");
            pc.probe.add_file(r"D:\suyo\cad.exe", "");
            pc.probe.set_command_response(
                r"D:\suyo\cad.exe --version",
                Ok(CommandOutput {
                    success: true,
                    status_code: Some(0),
                    stdout: answer.into(),
                    stderr: String::new(),
                }),
            );
            pc.set_up(&[], true, true).await;
            let commands = pc.probe.recorded_commands();
            let settings = commands.iter().any(|c| c.contains(&"telemetry".into()));
            assert_eq!(settings, touched, "{answer}");
        }
    }

    #[test]
    fn the_line_to_repeat_setup_names_the_chosen_apps_that_are_missing() {
        let pc = FakePc::healthy();
        let mut setup = pc.as_setup();
        setup.cad2bambu_exe = r"C:\Ana O'Neil\cad2bambu.exe".into();
        let missing = [AgentClientKind::OpenAiDesktop, AgentClientKind::AgyCli];
        assert_eq!(
            setup.retry_command(&missing),
            r"& 'C:\Ana O''Neil\cad2bambu.exe' setup --clients chatgpt-desktop,agy-cli"
        );

        let mut pc = FakePc::healthy();
        let exe = pc.dir.path().join("cad2bambu.exe");
        pc.probe.add_path_bin("cad2bambu", exe);
        assert_eq!(pc.as_setup().retry_command(&[]), "cad2bambu setup");
    }

    #[tokio::test]
    async fn setup_tells_what_to_press_and_not_what_to_type() {
        for (language, repair, connect, question) in [
            (
                Language::Es,
                "«Reparar»",
                "«Conectar»",
                "Escribe s para sí o n para no, y pulsa Enter",
            ),
            (
                Language::En,
                "\"Repair\"",
                "\"Connect\"",
                "Type y for yes or n for no, and press Enter",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let asked = install_question();
            assert!(asked.contains(question) && !asked.contains('['), "{asked}");

            let mut pc = FakePc::without_bambu_studio();
            pc.probe.remove_file(&cad_exe(pc.dir.path()));
            let report = run_preflight(
                &pc.probe,
                &PreflightConfig {
                    target_install_dir: pc.dir.path().into(),
                    selected_clients: Vec::new(),
                },
            );
            let plan = InstallPlan::from_preflight(&report, &[]);
            let offered = offer(&plan, true);
            let (missing, _) = pc.set_up(&[], true, false).await;
            let steps = missing.iter().flat_map(|guide| &guide.manual_steps);
            for text in steps.chain([&offered, &asked]) {
                for technical in ["PowerShell", "winget install", "cad2bambu setup", "$env:"] {
                    assert!(!text.contains(technical), "{technical:?} en {text}");
                }
            }
            for step in &plan.steps {
                assert!(offered.contains(&step.title), "{offered}");
            }

            let next = next_step(&missing, &[], "cad2bambu setup").unwrap();
            assert!(
                next.contains(repair) && !next.contains("PowerShell"),
                "{next}"
            );
            let only = |id: &str| {
                vec![ManualGuideEntry {
                    id: id.into(),
                    title: String::new(),
                    official_url: String::new(),
                    manual_steps: Vec::new(),
                    failure_reason: None,
                }]
            };
            let next = next_step(&only("registered_apps"), &[], "x").unwrap();
            assert!(next.contains(connect) && !next.contains(repair), "{next}");
            // La ventana no instala las apps que se eligieron ni apaga la telemetría de cad.
            let chosen = [AgentClientKind::CodexCli];
            for (missing, clients) in [
                (only("codex-cli"), &chosen[..]),
                (only("cad_privacy"), &[][..]),
            ] {
                let next = next_step(&missing, clients, "cad2bambu setup --x").unwrap();
                assert!(next.contains("cad2bambu setup --x"), "{next}");
            }
            // Lo que trae el instalador solo lo repone el instalador, y su guía ya lo dice.
            assert_eq!(next_step(&only("packaged_tools"), &[], "x"), None);

            let line = connected_apps_line(&[AppFamily::Claude, AppFamily::OpenAi]);
            assert!(line.contains("Claude, ChatGPT"), "{line}");
            assert!(!line.contains('\\') && !line.contains(".json"), "{line}");
        }
    }

    #[test]
    fn a_ready_setup_ends_with_three_steps() {
        for (language, clues) in [
            (
                Language::Es,
                ["Cierra por completo", "Inicia sesión", "caja"],
            ),
            (Language::En, ["completely", "Sign in", "box"]),
        ] {
            let _language = use_in_this_thread(language);
            let text = first_steps();
            let steps: Vec<_> = text.lines().skip(1).collect();
            assert_eq!(steps.len(), 3, "{text}");
            for (number, (step, clue)) in (1..).zip(steps.iter().zip(clues)) {
                assert!(step.starts_with(&format!("{number}. ")), "{step}");
                assert!(step.contains(clue), "{step}");
            }
        }
    }

    #[test]
    fn a_silent_install_tries_every_chosen_app_and_fails_if_one_is_missing() {
        let pc = FakePc::healthy();
        let installed = [AgentClientKind::ClaudeCli];
        assert!(install_clients(&pc.probe, &pc, &installed));
        assert!(pc.commands().is_empty());

        assert!(!install_clients(&pc.probe, &pc, &AgentClientKind::ALL));
        assert_eq!(pc.commands().len(), 5);
        assert!(!pc.is_connected_to_claude());
    }

    #[tokio::test]
    async fn a_failed_notice_does_not_change_the_result() {
        let notifier = Arc::new(RecordingNotifier {
            fails: true,
            ..Default::default()
        });
        assert!(convert_with("#4A6FA5", false, notifier.clone()).await.0);
        let (missing, _) = FakePc::without_bambu_studio()
            .set_up(&[], false, true)
            .await;
        assert_eq!(
            finish_setup(&missing, notifier.clone()).await,
            SETUP_PENDING
        );
        assert_eq!(notifier.kinds().len(), 2);
    }

    #[test]
    fn text_output_shows_job_id_and_manifest_path() {
        for (language, title, job) in [
            (
                Language::Es,
                "Conversión Bambu Lab P2S lista",
                "Trabajo (job_id): trabajo-123",
            ),
            (
                Language::En,
                "Bambu Lab P2S conversion ready",
                "Job (job_id): trabajo-123",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let text = format_convert_deliverable(&deliverable(Path::new("salida")));
            let manifest = Path::new("salida").join("manifest.json");
            assert!(text.starts_with(title), "{text}");
            assert!(text.contains(job), "{text}");
            assert!(text.contains(&manifest.display().to_string()), "{text}");
        }
    }

    #[test]
    fn a_slice_without_readable_amounts_shows_no_zeros() {
        let mut unreadable = deliverable(Path::new("salida"));
        unreadable.summary.estimated_seconds = 0;
        unreadable.summary.total_weight_grams = 0.0;
        for (language, expected) in [
            (
                Language::Es,
                "Tiempo estimado: sin dato | Peso total: sin dato",
            ),
            (
                Language::En,
                "Estimated time: no data | Total weight: no data",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let text = format_convert_deliverable(&unreadable);
            assert!(text.contains(expected), "{text}");
        }
        let _language = use_in_this_thread(Language::Es);
        let text = format_convert_deliverable(&deliverable(Path::new("salida")));
        assert!(
            text.contains("Tiempo estimado: 60 s | Peso total: 1.00 g"),
            "{text}"
        );
    }

    #[test]
    fn build_report_reads_in_the_current_language() {
        let report = ModelValidationReport {
            passed: false,
            object_count: 1,
            body_count: 3,
            object_names: vec!["Cajón".into()],
            bounds_mm: Some([300.0, 20.0, 10.0]),
            fits_bed: false,
            snapshot_paths: vec!["v.png".into()],
            measures: Vec::new(),
            unlettered: 0,
            findings: vec!["x".into()],
            source_3mf: "m.3mf".into(),
        };
        for (language, expected) in [
            (
                Language::Es,
                "Validación CAD: FALLÓ | Objetos: 1 (Cajón) | Cuerpos separados: 3 | Cama 256x256 mm: excede\n\
                 Dimensiones: 300.00 x 20.00 x 10.00 mm\n3MF base: m.3mf\nVista PNG: v.png\n\
                 Hallazgo: x",
            ),
            (
                Language::En,
                "CAD validation: FAILED | Objects: 1 (Cajón) | Separate bodies: 3 | 256x256 mm bed: does not fit\n\
                 Dimensions: 300.00 x 20.00 x 10.00 mm\nBase 3MF: m.3mf\nPNG view: v.png\n\
                 Finding: x",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(format_build_report(&report), expected);
        }
    }

    #[test]
    fn a_yes_in_either_language_confirms() {
        for answer in ["s", "S", "si", "sí", "SÍ\r\n", " y ", "Yes"] {
            assert!(is_yes(answer), "{answer}");
        }
        for answer in ["", "\n", "n", "no", "sin", "ye"] {
            assert!(!is_yes(answer), "{answer}");
        }
    }

    #[test]
    fn the_installer_script_calls_subcommands_that_exist() {
        const ISS: &str = include_str!("../../../installer/cad2bambu.iss");
        assert!(ISS.contains(&format!("CadServerInUse = {CAD_SERVER_IN_USE};")));
        for internal in ["stop-cad-server", "refresh-skill", "unregister-mcp"] {
            assert!(ISS.contains(&format!("RunApp('{internal}', ")));
            assert!(parse_args([internal]).is_ok());
        }
        assert!(ISS.contains("'language ' + ActiveLanguage"));
        for language in Language::ALL {
            assert!(ISS.contains(&format!("\nName: \"{}\"; MessagesFile", language.code())));
            assert!(parse_args(["language", language.code()]).is_ok());
        }
        for with_clients in [
            "RunApp('install-clients ' + ",
            "SetupWindow(' --clients ' + ",
        ] {
            assert!(ISS.contains(&format!("{with_clients}ChosenClients")));
        }
        for client in AgentClientKind::ALL {
            assert!(ISS.contains(&format!("', '{}');", client.option_name())));
        }
    }

    /// Con otro identificador, Windows tendría dos cad2bambu en vez de actualizar el instalado.
    #[test]
    fn the_installer_updates_the_published_version() {
        const ISS: &str = include_str!("../../../installer/cad2bambu.iss");
        for identity in [
            "#define IdApp \"{{8D6B5A3C-4B3D-4F55-9D5E-8B59B4E2A711}\"",
            "#define MyAppName \"cad2bambu\"",
            "#define ClaveEntorno \"Environment\"",
        ] {
            assert_eq!(ISS.matches(identity).count(), 1, "{identity}");
        }
    }
}
