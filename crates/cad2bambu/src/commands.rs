use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use cad2bambu_core::{
    CAD_FIRST_USE_MB, CadServerStop, ConversionDeliverable, ConversionEngine, ConvertRequest,
    CoreError, Language, LocalConversionEngine, ModelBuildRequest, ModelValidationReport, Notice,
    Notifier, PrinterSpec, ToolchainPaths, config, deliver_notice, filaments, is_cad_prepared,
    lang, prepare_cad, select_notifier, stop_owned_cad_server, tr, validate_filament_colors,
    validate_layer_height,
};
use cad2bambu_mcp::default_install_dir;
use cad2bambu_setup::cad_tool::CAD_STEP_ID;
use cad2bambu_setup::installer::{InstallPlan, run_auto_install};
use cad2bambu_setup::mcp_config::{
    McpRegistrationReport, McpTargetPaths, register_mcp_for_clients, unregister_mcp,
};
use cad2bambu_setup::preflight::{
    PreflightConfig, PreflightReport, WindowsSystemProbe, apply_cad_privacy_hardening,
    detect_agent_clients, run_preflight,
};
use cad2bambu_setup::versions::{StableManifest, validate_stable_manifest};
use serde_json::json;

use crate::cli::{CliCommand, default_job_name, help_text, version_text};

const CAD_SERVER_IN_USE: u8 = 3;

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
        CliCommand::Doctor { json } => run_doctor(json),
        CliCommand::Install { yes, no_notify } => {
            let outcome = install_steps(yes).await;
            exit_code(finish_install(outcome, select_notifier(no_notify)).await)
        }
        CliCommand::RegisterMcp { exe } => run_register_mcp(exe),
        CliCommand::Build {
            script,
            out,
            name,
            expected_size_mm,
            expected_bodies,
            json,
        } => {
            let req = ModelBuildRequest {
                job_name: default_job_name(name, &script),
                script_path: script,
                output_dir: out,
                printer: PrinterSpec::bambu_p2s_default(),
                expected_size_mm,
                expected_bodies,
            };
            run_build(LocalConversionEngine::discover, req, json).await
        }
        CliCommand::Convert {
            input,
            out,
            colors,
            name,
            layer_height,
            json,
            no_notify,
        } => {
            let req = ConvertRequest {
                job_id: None,
                job_name: default_job_name(name, &input),
                source_3mf: input,
                output_dir: out,
                filament_colors: colors,
                layer_height_mm: layer_height,
                printer: PrinterSpec::bambu_p2s_default(),
            };
            let notifier = select_notifier(no_notify);
            exit_code(run_convert(LocalConversionEngine::discover, req, json, notifier).await)
        }
        CliCommand::Mcp { no_notify } => run_mcp(select_notifier(no_notify)).await,
        CliCommand::Language { change_to } => run_language(change_to),
        CliCommand::Filaments { change_to } => run_filaments(change_to),
        CliCommand::StopCadServer => run_stop_cad_server(),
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

fn run_doctor(json: bool) -> ExitCode {
    let install_dir = default_install_dir();
    let probe = WindowsSystemProbe::new();
    let preflight = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: install_dir.clone(),
            selected_clients: Vec::new(),
        },
    );
    let (toolchain, toolchain_error) = match ToolchainPaths::discover() {
        Ok(paths) => (Some(paths), None),
        Err(err) => (None, Some(err.to_string())),
    };

    let all_ready = preflight.all_passed && toolchain.is_some();

    if json {
        let payload = json!({
            "target_install_dir": install_dir,
            "preflight": preflight,
            "toolchain": toolchain,
            "toolchain_error": toolchain_error,
        });
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => println!("{text}"),
            Err(err) => {
                eprintln!(
                    "{}",
                    tr!(
                        es: "Error serializando reporte JSON: {err}",
                        en: "Could not serialize the JSON report: {err}",
                    )
                );
                return ExitCode::FAILURE;
            }
        }
    } else {
        println!(
            "{}",
            tr!(
                es: "Diagnóstico cad2bambu (carpeta base: {})",
                en: "cad2bambu diagnostics (base folder: {})",
                install_dir.display(),
            )
        );
        print_preflight_checks(&preflight);
        match (&toolchain, &toolchain_error) {
            (Some(paths), _) => {
                println!(
                    "{}",
                    tr!(
                        es: "Toolchain P2S listo:\n  cad.exe: {}\n  bambu-studio.exe: {}\n  orca-slicer.exe: {}",
                        en: "P2S toolchain ready:\n  cad.exe: {}\n  bambu-studio.exe: {}\n  orca-slicer.exe: {}",
                        paths.cad_exe.display(),
                        paths.bambu_studio_exe.display(),
                        paths.orca_slicer_exe.display(),
                    )
                );
            }
            (None, Some(err)) => {
                println!(
                    "{}",
                    tr!(es: "Toolchain incompleto: {err}", en: "Toolchain incomplete: {err}")
                );
            }
            _ => {}
        }
    }

    if all_ready {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

async fn finish_install(
    outcome: Result<Vec<String>, Option<String>>,
    notifier: Arc<dyn Notifier>,
) -> bool {
    let notice = match &outcome {
        Err(component) => Some(Notice::installer_failed(component.as_deref())),
        Ok(pending) if !pending.is_empty() => Some(Notice::installer_pending(pending)),
        Ok(_) => None,
    };
    if let Some(notice) = notice {
        deliver_notice(notifier, notice).await;
    }
    outcome.is_ok()
}

/// `Ok` lleva los requisitos que siguen pendientes; `Err`, el componente que falló, si es uno.
async fn install_steps(yes: bool) -> Result<Vec<String>, Option<String>> {
    let manifest = StableManifest::verified_baseline();
    if let Err(err) = validate_stable_manifest(&manifest) {
        eprintln!(
            "{}",
            tr!(
                es: "Error en catálogo de versiones estables: {err}",
                en: "Error in the catalog of stable versions: {err}",
            )
        );
        return Err(None);
    }
    println!(
        "{}",
        tr!(
            es: "Catálogo estable verificado ({}, {} componentes).",
            en: "Stable catalog verified ({}, {} components).",
            manifest.verified_at,
            manifest.components.len(),
        )
    );

    let install_dir = default_install_dir();
    let probe = WindowsSystemProbe::new();
    let config = PreflightConfig {
        target_install_dir: install_dir.clone(),
        selected_clients: Vec::new(),
    };
    let mut preflight = run_preflight(&probe, &config);
    println!(
        "{}",
        tr!(
            es: "Verificando requisitos en {}:",
            en: "Checking requirements in {}:",
            install_dir.display(),
        )
    );
    print_preflight_checks(&preflight);

    let plan = InstallPlan::from_preflight(&preflight, &[]);
    let offers_preparation = plan.steps.iter().any(|step| step.id == CAD_STEP_ID)
        || (preflight.cad_exe_path.is_some() && !is_cad_prepared().await);
    let mut confirmed = false;
    if !plan.steps.is_empty() || offers_preparation {
        println!(
            "{}",
            tr!(
                es: "\nDependencias oficiales instalables automáticamente:",
                en: "\nOfficial dependencies that can be installed automatically:",
            )
        );
        for step in &plan.steps {
            println!("- {} -> {}", step.title, step.command);
            println!(
                "{}",
                tr!(es: "  Enlace oficial: {}", en: "  Official link: {}", step.official_url)
            );
        }
        if offers_preparation {
            println!(
                "{}",
                tr!(
                    es: "- {}: se descargan una sola vez, unos {CAD_FIRST_USE_MB} MB. Puede tardar varios minutos según tu conexión.",
                    en: "- {}: downloaded only once, about {CAD_FIRST_USE_MB} MB. It can take several minutes depending on your connection.",
                    cad_components(),
                )
            );
        }

        if !plan.steps.is_empty() {
            println!(
                "{}",
                tr!(
                    es: "Al confirmar, aceptas los acuerdos de licencia de esos programas y de winget.",
                    en: "By confirming, you accept the license agreements of those programs and of winget.",
                )
            );
        }

        confirmed = if yes {
            true
        } else {
            prompt_yes_no(&tr!(
                es: "¿Deseas instalar y descargar todo esto ahora? [s/N]: ",
                en: "Do you want to install and download all of this now? [y/N]: ",
            ))
        };

        let install_report = run_auto_install(&plan, confirmed);
        if install_report.executed {
            if let Some(ref err) = install_report.error_message {
                eprintln!(
                    "{}",
                    tr!(
                        es: "\nLa autoinstalación se detuvo: {err}",
                        en: "\nThe automatic installation stopped: {err}",
                    )
                );
            } else if !install_report.executed_step_ids.is_empty() {
                println!(
                    "{}",
                    tr!(
                        es: "\nAutoinstalación completada ({} paso(s)).",
                        en: "\nAutomatic installation finished ({} step(s)).",
                        install_report.executed_step_ids.len(),
                    )
                );
            }
        }
        if !install_report.guides.is_empty() {
            println!(
                "{}",
                tr!(es: "\nPasos manuales pendientes:", en: "\nManual steps pending:")
            );
            for guide in &install_report.guides {
                println!("- {} ({})", guide.title, guide.official_url);
                if let Some(ref reason) = guide.failure_reason {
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
        if let Some(ref failed) = install_report.failed_step_id {
            let title = plan
                .steps
                .iter()
                .find(|step| &step.id == failed)
                .map_or(failed, |step| &step.title);
            return Err(Some(title.clone()));
        }
        preflight = run_preflight(&probe, &config);
    } else if !plan.manual_only_guides.is_empty() {
        println!(
            "{}",
            tr!(es: "\nPasos manuales pendientes:", en: "\nManual steps pending:")
        );
        for guide in &plan.manual_only_guides {
            println!("- {} ({})", guide.title, guide.official_url);
            for step in &guide.manual_steps {
                println!("  * {step}");
            }
        }
    }

    let cad_exe = preflight
        .cad_exe_path
        .clone()
        .or_else(|| ToolchainPaths::discover().ok().map(|t| t.cad_exe));
    if let Some(cad_path) = cad_exe {
        match apply_cad_privacy_hardening(&probe, &cad_path) {
            Ok(hardening) => {
                println!(
                    "{}",
                    tr!(
                        es: "\nPrivacidad de cad aplicada ({} variables persistidas).",
                        en: "\ncad privacy settings applied ({} variables saved).",
                        hardening.persistent_env_vars.len(),
                    )
                );
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    tr!(
                        es: "No se pudo aplicar el endurecimiento anti-telemetría de cad: {err}",
                        en: "Could not turn off cad telemetry: {err}",
                    )
                );
                return Err(None);
            }
        }
    } else {
        println!(
            "{}",
            tr!(
                es: "\ncad.exe aún no está disponible; omitiendo endurecimiento anti-telemetría.",
                en: "\ncad.exe is not available yet; its telemetry was not changed.",
            )
        );
    }

    // Antes de registrar el MCP: así el primer pedido desde la app de IA ya encuentra todo descargado.
    let mut pending = Vec::new();
    if offers_preparation && !is_cad_prepared().await {
        let reason = if confirmed {
            println!(
                "{}",
                tr!(
                    es: "\nDescargando los componentes de cad para el primer uso (unos {CAD_FIRST_USE_MB} MB). No cierres esta ventana...",
                    en: "\nDownloading the cad components for the first use (about {CAD_FIRST_USE_MB} MB). Do not close this window...",
                )
            );
            prepare_cad().await.err().map(|err| err.to_string())
        } else {
            Some(tr!(es: "no confirmaste la descarga.", en: "you did not confirm the download."))
        };
        match reason {
            None => println!(
                "{}",
                tr!(es: "cad está listo para usarse.", en: "cad is ready to use.")
            ),
            Some(reason) => {
                eprintln!(
                    "{}",
                    tr!(
                        es: "\nPaso pendiente: {}.\n  Motivo: {reason}\n  Se descargarán solos la primera vez que pidas un modelo, y ese pedido tardará más. Para hacerlo antes, ejecuta 'cad2bambu setup' con conexión a internet.",
                        en: "\nPending step: {}.\n  Reason: {reason}\n  They will download on their own the first time you ask for a model, and that request will take longer. To do it earlier, run 'cad2bambu setup' with an internet connection.",
                        cad_components(),
                    )
                );
                pending.push(cad_components());
            }
        }
    }

    let exe_path = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "No se pudo determinar la ruta de cad2bambu.exe: {err}",
                    en: "Could not find the path of cad2bambu.exe: {err}",
                )
            );
            return Err(None);
        }
    };
    let clients = if preflight.detected_clients.is_empty() {
        detect_agent_clients(&probe)
    } else {
        preflight.detected_clients.clone()
    };
    if clients.is_empty() {
        println!(
            "{}",
            tr!(
                es: "\nNo se detectó ningún cliente IA para registrar el MCP todavía. Cuando instales uno, ejecuta 'cad2bambu register-mcp'.",
                en: "\nNo AI client was detected yet to register the MCP server. When you install one, run 'cad2bambu register-mcp'.",
            )
        );
    } else {
        let targets = McpTargetPaths::from_probe(&probe);
        match register_mcp_for_clients(&targets, &clients, &exe_path) {
            Ok(reg) => {
                println!(
                    "{}",
                    tr!(
                        es: "\nServidor MCP registrado en {} archivo(s):",
                        en: "\nMCP server registered in {} file(s):",
                        reg.updated_files.len(),
                    )
                );
                for path in &reg.updated_files {
                    println!("  - {}", path.display());
                }
                print_skill_changes(&reg);
            }
            Err(err) => {
                eprintln!(
                    "{}",
                    tr!(
                        es: "Error al registrar el servidor MCP: {err}",
                        en: "Could not register the MCP server: {err}",
                    )
                );
                return Err(None);
            }
        }
    }

    pending.extend(
        preflight
            .checks
            .iter()
            .filter(|check| !check.passed)
            .map(|check| check.title.clone()),
    );
    Ok(pending)
}

fn cad_components() -> String {
    tr!(es: "Componentes de cad para el primer uso", en: "cad components for the first use")
}

fn run_register_mcp(exe: Option<PathBuf>) -> ExitCode {
    let probe = WindowsSystemProbe::new();
    let exe_path = match exe {
        Some(path) => path,
        None => match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                eprintln!(
                    "{}",
                    tr!(
                        es: "No se pudo resolver la ruta del ejecutable actual: {err}",
                        en: "Could not find the path of the current executable: {err}",
                    )
                );
                return ExitCode::FAILURE;
            }
        },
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
                es: "No se detectó ningún cliente de IA compatible (Claude Desktop/CLI, ChatGPT/Codex CLI o Antigravity/AGY CLI).",
                en: "No compatible AI client was detected (Claude Desktop/CLI, ChatGPT/Codex CLI or Antigravity/AGY CLI).",
            )
        );
        return ExitCode::FAILURE;
    }

    let targets = McpTargetPaths::from_probe(&probe);
    match register_mcp_for_clients(&targets, &clients, &exe_path) {
        Ok(report) => {
            println!(
                "{}",
                tr!(
                    es: "MCP 'cad2bambu' registrado para {} cliente(s) en {} archivo(s):",
                    en: "MCP server 'cad2bambu' registered for {} client(s) in {} file(s):",
                    clients.len(),
                    report.updated_files.len(),
                )
            );
            for path in &report.updated_files {
                println!("  - {}", path.display());
            }
            print_skill_changes(&report);
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "Error al registrar MCP: {err}",
                    en: "Could not register the MCP server: {err}",
                )
            );
            ExitCode::FAILURE
        }
    }
}

fn print_skill_changes(report: &McpRegistrationReport) {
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
    for problem in &report.skill_problems {
        eprintln!("{}\n{}", problem.message, problem.remedy);
    }
}

async fn run_build<E: ConversionEngine>(
    discover: impl FnOnce() -> Result<E, CoreError>,
    req: ModelBuildRequest,
    json: bool,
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

    match engine.build_model(&req).await {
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

    match engine.convert(&req).await {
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
                    es: "No se pudo determinar la carpeta de cad2bambu.exe para guardar el idioma.",
                    en: "Could not find the folder of cad2bambu.exe to save the language.",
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
                    es: "No se pudo determinar la carpeta de cad2bambu.exe para guardar el ajuste.",
                    en: "Could not find the folder of cad2bambu.exe to save the setting.",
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
fn run_unregister_mcp() -> ExitCode {
    let exe = match std::env::current_exe() {
        Ok(exe) => exe,
        Err(err) => {
            eprintln!(
                "{}",
                tr!(
                    es: "No se pudo determinar la ruta de cad2bambu.exe: {err}",
                    en: "Could not find the path of cad2bambu.exe: {err}",
                )
            );
            return ExitCode::FAILURE;
        }
    };
    let targets = McpTargetPaths::from_probe(&WindowsSystemProbe::new());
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

fn print_preflight_checks(report: &PreflightReport) {
    for item in &report.checks {
        let state = if item.passed {
            "OK".into()
        } else {
            tr!(es: "FALTA", en: "MISSING")
        };
        println!("- [{state}] {}: {}", item.title, item.detail);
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
                tr!(es: "multicolor OrcaSlicer", en: "multicolor, OrcaSlicer")
            } else {
                tr!(es: "1 color Bambu Studio", en: "single color, Bambu Studio")
            },
        ),
        tr!(es: "  Trabajo (job_id): {}", en: "  Job (job_id): {}", deliverable.job_id),
        tr!(es: "  Manifiesto: {}", en: "  Manifest: {}", deliverable.manifest_json.display()),
        tr!(es: "  Proyecto .3mf: {}", en: "  .3mf project: {}", deliverable.project_3mf.display()),
        tr!(
            es: "  Laminado .gcode.3mf: {}",
            en: "  Sliced .gcode.3mf: {}",
            deliverable.sliced_gcode_3mf.display(),
        ),
    ];
    if let Some(ref preview) = deliverable.preview_png {
        lines.push(tr!(es: "  Vista previa PNG: {}", en: "  PNG preview: {}", preview.display()));
    }
    lines.push(tr!(
        es: "  Tiempo estimado: {} s | Peso total: {:.2} g | Cambios de filamento: {}",
        en: "  Estimated time: {} s | Total weight: {:.2} g | Filament changes: {}",
        s.estimated_seconds,
        s.total_weight_grams,
        s.filament_changes,
    ));
    for fil in &s.filaments {
        lines.push(tr!(
            es: "  Filamento #{} ({}, {}): {:.2} g ({:.2} m)",
            en: "  Filament #{} ({}, {}): {:.2} g ({:.2} m)",
            fil.filament_id,
            fil.filament_type,
            fil.hex_color,
            fil.used_grams,
            fil.used_meters,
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
    use cad2bambu_core::{ErrorCode, NoticeKind, SliceSummary};
    use std::path::Path;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FakeEngine {
        fails: bool,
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
        async fn build_model(
            &self,
            _req: &ModelBuildRequest,
        ) -> Result<ModelValidationReport, CoreError> {
            Err(fake_failure())
        }

        async fn convert(&self, req: &ConvertRequest) -> Result<ConversionDeliverable, CoreError> {
            self.conversions.fetch_add(1, Ordering::SeqCst);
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
            conversions: conversions.clone(),
        };
        let req = ConvertRequest {
            job_id: None,
            source_3mf: "pieza.cad.3mf".into(),
            output_dir: "salida".into(),
            job_name: "pieza".into(),
            filament_colors: vec![color.into()],
            layer_height_mm: None,
            printer: PrinterSpec::bambu_p2s_default(),
        };
        let succeeded = run_convert(move || Ok(engine), req, false, notifier).await;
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
    async fn install_notifies_when_it_fails_or_leaves_manual_steps() {
        for (outcome, succeeds, expected_notices) in [
            (Err(Some("uv".to_string())), false, 1),
            (Err(None), false, 1),
            (Ok(vec!["Bambu Studio".to_string()]), true, 1),
            (Ok(Vec::new()), true, 0),
        ] {
            let notifier = Arc::new(RecordingNotifier::default());
            assert_eq!(finish_install(outcome, notifier.clone()).await, succeeds);
            assert_eq!(
                notifier.kinds(),
                vec![NoticeKind::InstallerBlocked; expected_notices]
            );
        }
    }

    #[tokio::test]
    async fn a_failed_notice_does_not_change_the_result() {
        let notifier = Arc::new(RecordingNotifier {
            fails: true,
            ..Default::default()
        });
        assert!(convert_with("#4A6FA5", false, notifier.clone()).await.0);
        assert!(finish_install(Ok(vec!["x".into()]), notifier.clone()).await);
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
    fn build_report_reads_in_the_current_language() {
        let report = ModelValidationReport {
            passed: false,
            object_count: 1,
            body_count: 3,
            object_names: vec!["Cajón".into()],
            bounds_mm: Some([300.0, 20.0, 10.0]),
            fits_bed: false,
            snapshot_paths: vec!["v.png".into()],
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
        for internal in ["stop-cad-server", "unregister-mcp"] {
            assert!(ISS.contains(&format!("'{internal}', '', SW_HIDE")));
            assert!(parse_args([internal]).is_ok());
        }
        assert!(ISS.contains("'language ' + ActiveLanguage"));
        for language in Language::ALL {
            assert!(ISS.contains(&format!("\nName: \"{}\"; MessagesFile", language.code())));
            assert!(parse_args(["language", language.code()]).is_ok());
        }
    }
}
