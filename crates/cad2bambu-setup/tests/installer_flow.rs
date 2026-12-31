use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use cad2bambu_core::ErrorCode;
use cad2bambu_setup::AgentClientKind;
use cad2bambu_setup::cad_tool::{cad_exe, install_command};
use cad2bambu_setup::installer::{CommandRunner, InstallPlan, WindowsCommandRunner, run_steps};
use cad2bambu_setup::mcp_config::{
    McpTargetPaths, merge_codex_toml, merge_mcp_servers_json, register_mcp_for_clients,
};
use cad2bambu_setup::preflight::{
    CommandOutput, MockSystemProbe, PreflightConfig, PreflightReport, SystemProbe,
    WindowsSystemProbe, check_bundled_tools, client_install_spec, run_preflight,
};
use cad2bambu_setup::process::output_with_limit;
use tempfile::tempdir;

const BASE: &str = r"C:\Users\Íñigo Peña Núñez\AppData\Local\Programs\cad2bambu";

const ALL_CLIENTS: [AgentClientKind; 6] = [
    AgentClientKind::ClaudeDesktop,
    AgentClientKind::ClaudeCli,
    AgentClientKind::OpenAiDesktop,
    AgentClientKind::CodexCli,
    AgentClientKind::AntigravityDesktop,
    AgentClientKind::AgyCli,
];

fn preflight(probe: &MockSystemProbe, base: &Path) -> PreflightReport {
    run_preflight(
        probe,
        &PreflightConfig {
            target_install_dir: base.to_path_buf(),
            selected_clients: vec![],
        },
    )
}

fn ids(plan: &InstallPlan) -> (Vec<&str>, Vec<&str>) {
    (
        plan.steps.iter().map(|s| s.id.as_str()).collect(),
        plan.manual_only_guides
            .iter()
            .map(|g| g.id.as_str())
            .collect(),
    )
}

fn json(path: &Path) -> serde_json::Value {
    let text = fs::read_to_string(path).unwrap();
    serde_json::from_str(text.trim_start_matches('\u{feff}')).unwrap()
}

#[test]
fn preflight_only_accepts_cad_from_the_installed_layout_or_its_override() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.remove_file(&cad_exe(base));
    for stray in [
        base.join("bin").join("cad.exe"),
        base.join("cad.exe"),
        PathBuf::from(r"C:\Users\Usuario\.local\bin\cad.exe"),
    ] {
        probe.add_file_path(&stray, "exe");
        probe.add_path_bin("cad", stray);
    }
    let report = preflight(&probe, base);
    assert!(!report.checks[5].passed);
    assert_eq!(report.cad_exe_path, None);

    let custom = PathBuf::from(r"D:\herramientas\cad.exe");
    probe.add_file_path(&custom, "exe");
    probe.set_env("CAD2BAMBU_CAD_EXE", r"D:\herramientas\cad.exe");
    probe.set_command_response(
        r"D:\herramientas\cad.exe --version",
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: "cad 0.11.30\n".into(),
            stderr: String::new(),
        }),
    );
    let report = preflight(&probe, base);
    assert!(report.checks[5].passed, "{}", report.checks[5].detail);
    assert_eq!(report.cad_exe_path, Some(custom));
}

fn answers(probe: &mut MockSystemProbe, exe: &Path, stdout: &str) {
    probe.set_command_response(
        &format!("{} --version", exe.display()),
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
        }),
    );
}

#[test]
fn included_tools_must_answer_with_their_exact_version() {
    let base = Path::new(BASE);
    let (uv, cad) = (base.join("bin").join("uv.exe"), cad_exe(base));
    for other in ["cad 0.11.30rc1", "cad 0.11.300", "cad 10.11.30", ""] {
        let mut probe = MockSystemProbe::healthy_windows_default(base);
        answers(&mut probe, &cad, other);
        let report = preflight(&probe, base);
        assert!(!report.checks[5].passed, "{other}");
        assert_eq!(report.cad_exe_path, None, "{other}");
        let plan = InstallPlan::from_preflight(&report, &[]);
        assert_eq!(ids(&plan), (vec!["cad_tool"], vec![]), "{other}");
    }

    let mut probe = MockSystemProbe::healthy_windows_default(base);
    answers(&mut probe, &uv, "uv 0.14.0 (1a2b3c4d5 2026-11-20)\n");
    assert!(preflight(&probe, base).checks[5].passed);
    answers(&mut probe, &uv, "uv 0.13.9 (1a2b3c4d5 2026-11-20)\n");
    let report = preflight(&probe, base);
    assert!(report.checks[5].detail.contains("0.13.9"));
    assert!(!report.checks[5].passed);

    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.add_file_path(&base.join("orca-slicer").join("orca-slicer.exe"), "2.4.1");
    let report = preflight(&probe, base);
    assert!(!report.checks[5].passed);
    assert!(report.checks[5].detail.contains("2.4.1"));
    assert_eq!(report.orca_exe_path, None);
}

#[test]
fn a_uv_from_the_path_is_not_used() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.remove_file(&base.join("bin").join("uv.exe"));
    let stray = PathBuf::from(r"C:\Users\Usuario\.local\bin\uv.exe");
    answers(&mut probe, &stray, "uv 0.14.0\n");
    probe.add_path_bin("uv", stray);
    let report = preflight(&probe, base);
    assert!(!report.checks[5].passed);
    assert_eq!(report.uv_exe_path, None);
}

#[test]
fn every_library_bambu_studio_needs_is_checked() {
    let base = Path::new(BASE);
    for dll in [
        "vcruntime140.dll",
        "vcruntime140_1.dll",
        "msvcp140.dll",
        "msvcp140_atomic_wait.dll",
        "msvcp140_codecvt_ids.dll",
        "concrt140.dll",
    ] {
        let mut probe = MockSystemProbe::healthy_windows_default(base);
        probe.remove_file(&Path::new(r"C:\Windows\System32").join(dll));
        let report = preflight(&probe, base);
        assert!(!report.checks[1].passed, "{dll}");
        assert!(report.checks[1].detail.contains(dll), "{dll}");
    }
}

#[test]
fn another_bambu_studio_version_that_works_is_a_notice_and_unusable_profiles_a_failure() {
    let base = Path::new(BASE);
    let studio = Path::new(r"C:\Program Files\Bambu Studio");
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.add_file_path(&studio.join("bambu-studio.exe"), "02.09.02.65");
    let tested = preflight(&probe, base).checks[3].detail.clone();
    probe.add_file_path(&studio.join("bambu-studio.exe"), "02.10.00.12");
    let report = preflight(&probe, base);
    assert!(report.all_passed, "{report:?}");
    let detail = &report.checks[3].detail;
    assert!(detail.contains("02.10.00.12"), "{detail}");
    assert!(detail.contains("02.09.02.65"), "{detail}");
    assert_eq!(tested.matches("02.09.02.65").count(), 1, "{tested}");

    let machine = r"resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json";
    probe.add_file_path(&studio.join(machine), "falta fdm_bbl_3dp_001_common");
    let report = preflight(&probe, base);
    assert!(!report.checks[3].passed);
    let detail = &report.checks[3].detail;
    assert!(detail.contains("fdm_bbl_3dp_001_common"), "{detail}");

    let own = PathBuf::from(r"E:\perfiles\BBL");
    probe.set_env("CAD2BAMBU_BAMBU_PROFILES_DIR", &own.to_string_lossy());
    probe.add_file_path(&own.join(r"machine\Bambu Lab P2S 0.4 nozzle.json"), "{}");
    assert!(preflight(&probe, base).checks[3].passed);

    probe.set_env("CAD2BAMBU_BAMBU_EXE", r"E:\no-existe\bambu-studio.exe");
    let report = preflight(&probe, base);
    assert!(!report.checks[3].passed);
    assert!(report.checks[3].detail.contains("CAD2BAMBU_BAMBU_EXE"));
}

#[test]
fn missing_cad_becomes_an_automatic_step_with_the_packaged_uv() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.remove_file(&cad_exe(base));

    let plan = InstallPlan::from_preflight(&preflight(&probe, base), &[]);
    assert_eq!(ids(&plan), (vec!["cad_tool"], vec![]));
    let step = &plan.steps[0];
    assert_eq!(
        step.command,
        install_command(&base.join("bin").join("uv.exe"), base)
    );
    assert!(
        step.manual_steps.iter().any(|s| s.contains("\"Repair\"")),
        "{step:?}"
    );
}

#[test]
fn mixed_failures_automate_cad_and_leave_the_rest_as_guide() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.remove_file(&cad_exe(base));
    probe.remove_file(&base.join("orca-slicer").join("orca-slicer.exe"));

    let report = preflight(&probe, base);
    assert_eq!(report.checks.len(), 6);
    let plan = InstallPlan::from_preflight(&report, &[]);
    assert_eq!(ids(&plan), (vec!["cad_tool"], vec!["packaged_tools"]));

    probe.remove_file(&base.join("bin").join("uv.exe"));
    let plan = InstallPlan::from_preflight(&preflight(&probe, base), &[]);
    assert_eq!(ids(&plan), (vec![], vec!["packaged_tools", "cad_tool"]));
}

#[test]
fn broken_cad_override_is_never_repaired_automatically() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.set_env("CAD2BAMBU_CAD_EXE", r"D:\no-existe\cad.exe");
    let plan = InstallPlan::from_preflight(&preflight(&probe, base), &[]);
    assert_eq!(ids(&plan), (vec![], vec!["cad_tool"]));
    assert!(plan.manual_only_guides[0].manual_steps[0].contains("CAD2BAMBU_CAD_EXE"));
}

#[test]
fn every_winget_command_accepts_agreements_without_asking() {
    let base = Path::new(BASE);
    let mut probe = MockSystemProbe::healthy_windows_default(base);
    probe.remove_file(Path::new(r"C:\Windows\System32\msvcp140.dll"));
    probe.remove_file(Path::new(r"C:\Program Files\Bambu Studio\bambu-studio.exe"));
    let mut commands: Vec<String> = InstallPlan::from_preflight(&preflight(&probe, base), &[])
        .steps
        .into_iter()
        .map(|step| step.command)
        .collect();
    assert_eq!(commands.len(), 2);
    for kind in &ALL_CLIENTS {
        let spec = client_install_spec(kind);
        commands.push(spec.auto_install_cmd.into());
        commands.extend(spec.fallback_cmd.map(String::from));
    }
    let winget: Vec<&String> = commands.iter().filter(|c| c.contains("winget")).collect();
    assert_eq!(winget.len(), 8);
    for command in winget {
        for flag in [
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
        ] {
            assert!(command.contains(flag), "falta {flag} en: {command}");
        }
    }
}

#[test]
fn expired_command_is_stopped_with_its_children() {
    let temp = tempdir().unwrap();
    let marker = temp.path().join("sigue-vivo.txt");
    // `&&` y no `&`: taskkill cierra primero a ping y, con `&`, cmd alcanza a escribir antes de caer.
    let grandchild = format!(
        "ping -n 6 127.0.0.1 >nul && echo x>\"{}\"",
        marker.display()
    );
    let started = Instant::now();
    let err = output_with_limit(
        Command::new("powershell")
            .args(["-NoProfile", "-Command", "cmd /D /C $env:CAD2BAMBU_NIETO"])
            .env("CAD2BAMBU_NIETO", grandchild),
        Duration::from_secs(3),
    )
    .unwrap_err();
    assert!(
        err.contains("did not finish within 3 s and was stopped"),
        "{err}"
    );
    std::thread::sleep(Duration::from_secs(9).saturating_sub(started.elapsed()));
    assert!(!marker.exists(), "el proceso hijo siguió corriendo");
}

#[test]
fn a_program_left_running_does_not_block_the_installer() {
    let started = Instant::now();
    let out = output_with_limit(
        Command::new("cmd").args(["/D", "/C", "start /B ping -n 20 127.0.0.1 & exit 0"]),
        Duration::from_secs(60),
    )
    .unwrap();
    assert!(out.success);
    assert!(started.elapsed() < Duration::from_secs(15));
}

#[test]
fn captured_output_keeps_accents() {
    // La codificación queda fijada en la consola, que se comparte entre procesos: sin volver a 437
    // esta prueba pasaría sin el arreglo en cuanto otra lo hubiera aplicado antes.
    let reset = Command::new("cmd").args(["/D", "/C", "chcp 437"]).output();
    assert!(reset.unwrap().status.success());

    let exact = WindowsCommandRunner
        .run_shell_command("Write-Output ([string][char]0xF1); throw ('a' + [char]0xF1 + 'o')")
        .unwrap();
    assert!(!exact.success);
    assert_eq!(
        exact.stdout.trim_end().chars().collect::<Vec<_>>(),
        ['\u{f1}']
    );
    assert!(exact.stderr.contains("a\u{f1}o"), "{}", exact.stderr);
    assert!(!exact.stderr.contains(['\u{fffd}', '\u{feff}']));

    let ok = WindowsCommandRunner
        .run_shell_command("Write-Output 'Instalación en español: ñandú'; cmd /D /C 'echo canción'")
        .unwrap();
    assert_eq!(
        ok.stdout.lines().map(str::trim).collect::<Vec<_>>(),
        ["Instalación en español: ñandú", "canción"]
    );

    let failed = WindowsCommandRunner
        .run_shell_command(r"Get-Item 'C:\Peña inexistente' -ErrorAction Stop")
        .unwrap();
    assert!(!failed.success);
    assert!(failed.stderr.contains("Peña"), "{}", failed.stderr);
}

#[test]
fn a_failed_step_keeps_its_own_exit_code() {
    for (command, expected) in [
        ("cmd /D /C exit 0", 0),
        ("cmd /D /C exit 5", 5),
        ("cmd /D /C exit -1978334974", -1978334974),
        ("cmd /D /C exit 5; cmd /D /C exit 0", 0),
        ("Get-Item 'C:\\no existe'", 1),
        ("no-existe-winget install", 1),
    ] {
        let out = WindowsCommandRunner.run_shell_command(command).unwrap();
        assert_eq!(out.status_code, Some(expected), "{command}");
        assert_eq!(out.success, expected == 0, "{command}");
    }
}

#[test]
fn tools_are_queried_without_telemetry_and_in_utf8() {
    let out = WindowsSystemProbe::new()
        .run_command(
            "cmd",
            &[
                "/D",
                "/C",
                "echo %CAD_TELEMETRY%%CAD_UPDATE_CHECK%%DO_NOT_TRACK%%PYTHONUTF8%",
            ],
        )
        .unwrap();
    assert_eq!(out.stdout.trim(), "0011");
}

#[test]
fn json_registration_survives_a_utf8_bom() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("claude_desktop_config.json");
    fs::write(
        &path,
        "\u{feff}{\"mcpServers\": {\"otro\": {\"command\": \"otro.exe\"}}, \"tema\": \"año\"}",
    )
    .unwrap();
    merge_mcp_servers_json(&path, Path::new(r"C:\cad2bambu.exe")).unwrap();
    let parsed = json(&path);
    assert_eq!(parsed["mcpServers"]["otro"]["command"], "otro.exe");
    assert_eq!(
        parsed["mcpServers"]["cad2bambu"]["command"],
        r"C:\cad2bambu.exe"
    );
    assert_eq!(parsed["tema"], "año");

    fs::write(&path, "\u{feff}").unwrap();
    merge_mcp_servers_json(&path, Path::new(r"C:\cad2bambu.exe")).unwrap();
    assert!(json(&path)["mcpServers"]["cad2bambu"].is_object());
}

#[test]
fn toml_registration_survives_a_utf8_bom() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("config.toml");
    fs::write(
        &path,
        "\u{feff}# mi configuración\n[mcp_servers.otro]\ncommand = \"otro.exe\" # no tocar\n",
    )
    .unwrap();
    merge_codex_toml(&path, Path::new(r"C:\cad2bambu.exe")).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("# mi configuración") && text.contains("# no tocar"));
    assert!(text.contains("[mcp_servers.cad2bambu]"));
}

#[test]
fn json_with_comments_is_rejected_without_touching_the_file() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("mcp_config.json");
    let original = "{\n  // servidor del trabajo\n  \"mcpServers\": {\"otro\": {\"command\": \"otro.exe\"}}\n}\n";
    fs::write(&path, original).unwrap();
    let err = merge_mcp_servers_json(&path, Path::new(r"C:\cad2bambu.exe")).unwrap_err();
    assert_eq!(err.code, ErrorCode::ConfigError);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

#[test]
fn registration_works_with_spaces_accents_and_enie_in_every_path() {
    let temp = tempdir().unwrap();
    let user = temp.path().join("Íñigo Peña Núñez");
    let exe = user.join("Programas útiles").join("cad2bambu.exe");
    let targets = McpTargetPaths {
        user_home: user.clone(),
        claude_json: user.join(".claude.json"),
        claude_desktop_roaming_config: user.join("Roaming").join("claude_desktop_config.json"),
        claude_msix_configs: vec![],
        codex_config_toml: user.join(".codex").join("config.toml"),
        antigravity_mcp_json: user.join(".gemini").join("mcp_config.json"),
    };
    for _ in 0..2 {
        register_mcp_for_clients(&targets, &ALL_CLIENTS, &exe);
    }
    let expected = exe.to_string_lossy();
    for path in [
        &targets.claude_json,
        &targets.claude_desktop_roaming_config,
        &targets.antigravity_mcp_json,
    ] {
        assert_eq!(
            json(path)["mcpServers"]["cad2bambu"]["command"].as_str(),
            Some(&*expected)
        );
    }
    let toml: toml_edit::DocumentMut = fs::read_to_string(&targets.codex_config_toml)
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(
        toml["mcp_servers"]["cad2bambu"]["command"].as_str(),
        Some(&*expected)
    );
}

/// Descarga cad desde PyPI. Uso: `CAD2BAMBU_PRUEBA_BASE=<carpeta con bin/uv.exe>` y `--ignored`.
#[test]
#[ignore = "descarga cad 0.11.30 desde PyPI"]
fn provisions_cad_for_real_in_a_clean_folder() {
    let base = PathBuf::from(std::env::var("CAD2BAMBU_PRUEBA_BASE").unwrap());
    let probe = WindowsSystemProbe::new();
    let report = run_preflight(
        &probe,
        &PreflightConfig {
            target_install_dir: base.clone(),
            selected_clients: vec![],
        },
    );
    let mut plan = InstallPlan::from_preflight(&report, &[]);
    plan.steps.retain(|step| step.id == "cad_tool");
    assert_eq!(plan.steps.len(), 1, "{:?}", report.checks[5]);

    let started = Instant::now();
    let failures = run_steps(&plan.steps, &WindowsCommandRunner);
    println!("cad instalado en {:?}", started.elapsed());
    assert!(failures.is_empty(), "{failures:?}");

    let after = check_bundled_tools(&probe, &base);
    assert_eq!(after.cad_exe, Some(cad_exe(&base)));
    assert!(
        !after.repairs.iter().any(|repair| repair.id == "cad_tool"),
        "{:?}",
        after.item
    );
}
