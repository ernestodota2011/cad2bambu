use cad2bambu_core::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use cad2bambu_core::{CoreError, ErrorCode};
use serde::{Deserialize, Serialize};

use crate::cad_tool;
use crate::process::{output_with_limit, run_powershell, utf8_powershell_args};
use crate::versions::has_prerelease_tag;
use crate::{AgentClientKind, CheckItem};

pub const MIN_FREE_DISK_BYTES: u64 = 2_684_354_560;

const PROBE_TIMEOUT: Duration = Duration::from_secs(120);

macro_rules! winget_install {
    ($id:literal) => {
        concat!(
            "winget install --exact --id ",
            $id,
            " --accept-package-agreements --accept-source-agreements --disable-interactivity"
        )
    };
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsInfo {
    pub is_windows_10_or_11: bool,
    pub arch: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    pub success: bool,
    pub status_code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

pub trait SystemProbe: Send + Sync {
    fn os_info(&self) -> OsInfo;
    fn free_disk_bytes(&self, target_dir: &Path) -> Result<u64, String>;
    fn file_exists(&self, path: &Path) -> bool;
    fn dir_exists(&self, path: &Path) -> bool;
    fn read_to_string(&self, path: &Path) -> Result<String, String>;
    fn glob_matching_dirs(&self, parent: &Path, prefix: &str) -> Vec<PathBuf>;
    fn find_in_path(&self, exe_name: &str) -> Option<PathBuf>;
    fn env_var(&self, key: &str) -> Option<String>;
    fn run_command(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String>;
}

#[derive(Debug, Default)]
pub struct WindowsSystemProbe;

impl WindowsSystemProbe {
    pub fn new() -> Self {
        Self
    }

    fn resolve_drive_letter(target_dir: &Path) -> char {
        if let Some(letter) = drive_letter_from_path(target_dir) {
            return letter;
        }
        if let Ok(cwd) = std::env::current_dir()
            && let Some(letter) = drive_letter_from_path(&cwd)
        {
            return letter;
        }
        if let Ok(sys_drive) = std::env::var("SystemDrive")
            && let Some(first) = sys_drive.chars().next()
            && first.is_ascii_alphabetic()
        {
            return first.to_ascii_uppercase();
        }
        'C'
    }
}

fn drive_letter_from_path(path: &Path) -> Option<char> {
    let Some(Component::Prefix(prefix)) = path.components().next() else {
        return None;
    };
    match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            Some((letter as char).to_ascii_uppercase())
        }
        _ => None,
    }
}

impl SystemProbe for WindowsSystemProbe {
    fn os_info(&self) -> OsInfo {
        let arch = std::env::consts::ARCH.to_string();
        if !cfg!(target_os = "windows") {
            return OsInfo {
                is_windows_10_or_11: false,
                arch,
                description: format!("{} ({})", std::env::consts::OS, std::env::consts::ARCH),
            };
        }

        let major = run_powershell(
            "[System.Environment]::OSVersion.Version.Major",
            PROBE_TIMEOUT,
        )
        .ok()
        .filter(|out| out.success)
        .and_then(|out| out.stdout.trim().parse::<u32>().ok())
        .unwrap_or(10);

        OsInfo {
            is_windows_10_or_11: major >= 10,
            arch: arch.clone(),
            description: format!("Windows (major {major}, arch {arch})"),
        }
    }

    fn free_disk_bytes(&self, target_dir: &Path) -> Result<u64, String> {
        let letter = Self::resolve_drive_letter(target_dir);
        let script = format!("(Get-PSDrive '{letter}').Free");
        let output = run_powershell(&script, PROBE_TIMEOUT).map_err(|e| {
            tr!(
                es: "No se pudo consultar el espacio libre en disco: {e}",
                en: "Could not check the free disk space: {e}",
            )
        })?;
        if !output.success {
            return Err(tr!(
                es: "PowerShell devolvió error al consultar unidad {letter}: {}",
                en: "PowerShell returned an error when checking drive {letter}: {}",
                output.stderr.trim(),
            ));
        }
        let raw = output.stdout;
        raw.trim().parse::<u64>().map_err(|e| {
            tr!(
                es: "No se pudo interpretar el espacio libre '{}': {e}",
                en: "Could not read the free space value '{}': {e}",
                raw.trim(),
            )
        })
    }

    fn file_exists(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn dir_exists(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn read_to_string(&self, path: &Path) -> Result<String, String> {
        std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
    }

    fn glob_matching_dirs(&self, parent: &Path, prefix: &str) -> Vec<PathBuf> {
        let Ok(entries) = std::fs::read_dir(parent) else {
            return Vec::new();
        };
        let lower_prefix = prefix.to_ascii_lowercase();
        let mut matched: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.path().is_dir())
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .to_ascii_lowercase()
                    .starts_with(&lower_prefix)
            })
            .map(|entry| entry.path())
            .collect();
        matched.sort();
        matched
    }

    fn find_in_path(&self, exe_name: &str) -> Option<PathBuf> {
        find_executable(std::env::var_os("PATH"), persisted_path, exe_name)
    }

    fn env_var(&self, key: &str) -> Option<String> {
        std::env::var(key).ok()
    }

    fn run_command(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        // La primera consulta a cad ocurre antes de `cad telemetry off`.
        output_with_limit(
            Command::new(program)
                .args(args)
                .env("CAD_TELEMETRY", "0")
                .env("CAD_UPDATE_CHECK", "0")
                .env("DO_NOT_TRACK", "1")
                .env("PYTHONUTF8", "1"),
            PROBE_TIMEOUT,
        )
    }
}

/// Busca primero en el PATH heredado y después en el guardado en Windows: un instalador recién
/// ejecutado amplía el segundo, pero este proceso conserva el que recibió al arrancar.
fn find_executable(
    process_path: Option<OsString>,
    persisted_path: impl FnOnce() -> Option<OsString>,
    exe_name: &str,
) -> Option<PathBuf> {
    process_path
        .and_then(|path| find_in_dirs(&path, exe_name))
        .or_else(|| persisted_path().and_then(|path| find_in_dirs(&path, exe_name)))
}

fn find_in_dirs(path_var: &OsStr, exe_name: &str) -> Option<PathBuf> {
    let has_ext = Path::new(exe_name).extension().is_some();
    for dir in std::env::split_paths(path_var) {
        let direct = dir.join(exe_name);
        if direct.is_file() {
            return Some(direct);
        }
        if !has_ext {
            for ext in ["exe", "cmd", "bat"] {
                let candidate = dir.join(format!("{exe_name}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn persisted_path() -> Option<OsString> {
    let script = "[Environment]::GetEnvironmentVariable('Path', 'User') + ';' + \
        [Environment]::GetEnvironmentVariable('Path', 'Machine')";
    let out = run_powershell(script, PROBE_TIMEOUT).ok()?;
    out.success.then(|| out.stdout.trim().into())
}

#[derive(Debug)]
pub struct MockSystemProbe {
    pub os: OsInfo,
    pub free_bytes: u64,
    pub files: BTreeMap<String, String>,
    pub dirs: BTreeSet<String>,
    pub path_bins: BTreeMap<String, PathBuf>,
    pub env_vars: BTreeMap<String, String>,
    pub command_responses: BTreeMap<String, Result<CommandOutput, String>>,
    pub recorded_commands: Mutex<Vec<Vec<String>>>,
}

impl MockSystemProbe {
    pub fn normalize_key(path: &Path) -> String {
        path.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    }

    pub fn healthy_windows_default(install_dir: &Path) -> Self {
        let mut probe = Self {
            os: OsInfo {
                is_windows_10_or_11: true,
                arch: "x86_64".into(),
                description: "Windows 11 x86_64".into(),
            },
            free_bytes: 10 * 1024 * 1024 * 1024,
            files: BTreeMap::new(),
            dirs: BTreeSet::new(),
            path_bins: BTreeMap::new(),
            env_vars: BTreeMap::new(),
            command_responses: BTreeMap::new(),
            recorded_commands: Mutex::new(Vec::new()),
        };

        probe.set_env("SystemRoot", r"C:\Windows");
        probe.set_env("LOCALAPPDATA", r"C:\Users\Usuario\AppData\Local");
        probe.set_env("APPDATA", r"C:\Users\Usuario\AppData\Roaming");
        probe.set_env("USERPROFILE", r"C:\Users\Usuario");
        probe.set_env("ProgramFiles", r"C:\Program Files");

        probe.add_file(r"C:\Windows\System32\vcruntime140.dll", "dll");
        probe.add_file(r"C:\Windows\System32\msvcp140.dll", "dll");

        probe.add_file(r"C:\Users\Usuario\.local\bin\claude.exe", "exe");
        probe.add_path_bin(
            "claude",
            PathBuf::from(r"C:\Users\Usuario\.local\bin\claude.exe"),
        );

        probe.add_file(r"C:\Program Files\Bambu Studio\bambu-studio.exe", "exe");
        probe.add_file(
            r"C:\Program Files\Bambu Studio\resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json",
            "{}",
        );
        probe.add_file(
            r"C:\Users\Usuario\AppData\Roaming\BambuStudio\BambuStudio.conf",
            "{\"firstguide\": {\"finish\": true}}\n# MD5 checksum 1234abcd\n",
        );

        let orca_dir = install_dir.join("orca-slicer");
        probe.add_file_path(&orca_dir.join("orca-slicer.exe"), "exe");
        probe.add_file_path(&orca_dir.join("vcruntime140.dll"), "dll");
        probe.add_file_path(
            &orca_dir.join("LICENSE.txt"),
            "GNU AFFERO GENERAL PUBLIC LICENSE\nVersion 3, 19 November 2007\n",
        );

        let uv_path = install_dir.join("bin").join("uv.exe");
        let cad_path = cad_tool::cad_exe(install_dir);
        probe.add_file_path(&uv_path, "exe");
        probe.add_file_path(&cad_path, "exe");

        probe.set_command_response(
            &format!("{} --version", uv_path.display()),
            Ok(CommandOutput {
                success: true,
                status_code: Some(0),
                stdout: "uv 0.14.0\n".into(),
                stderr: String::new(),
            }),
        );
        probe.set_command_response(
            &format!("{} --version", cad_path.display()),
            Ok(CommandOutput {
                success: true,
                status_code: Some(0),
                stdout: "cad 0.11.30\n".into(),
                stderr: String::new(),
            }),
        );

        probe
    }

    pub fn set_env(&mut self, key: &str, value: &str) {
        self.env_vars.insert(key.to_string(), value.to_string());
    }

    pub fn add_file(&mut self, path: &str, contents: &str) {
        self.add_file_path(Path::new(path), contents);
    }

    pub fn add_file_path(&mut self, path: &Path, contents: &str) {
        let key = Self::normalize_key(path);
        self.files.insert(key, contents.to_string());
        let mut cursor = path.parent();
        while let Some(dir) = cursor {
            let dir_key = Self::normalize_key(dir);
            if dir_key.is_empty() {
                break;
            }
            self.dirs.insert(dir_key);
            cursor = dir.parent();
        }
    }

    pub fn add_dir(&mut self, path: &Path) {
        let mut cursor = Some(path);
        while let Some(dir) = cursor {
            let dir_key = Self::normalize_key(dir);
            if dir_key.is_empty() {
                break;
            }
            self.dirs.insert(dir_key);
            cursor = dir.parent();
        }
    }

    pub fn remove_file(&mut self, path: &Path) {
        self.files.remove(&Self::normalize_key(path));
    }

    pub fn add_path_bin(&mut self, exe_name: &str, path: PathBuf) {
        self.path_bins.insert(exe_name.to_ascii_lowercase(), path);
    }

    pub fn remove_path_bin(&mut self, exe_name: &str) {
        self.path_bins.remove(&exe_name.to_ascii_lowercase());
    }

    pub fn set_command_response(&mut self, key: &str, response: Result<CommandOutput, String>) {
        self.command_responses.insert(key.to_string(), response);
    }

    pub fn recorded_commands(&self) -> Vec<Vec<String>> {
        self.recorded_commands
            .lock()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }
}

impl SystemProbe for MockSystemProbe {
    fn os_info(&self) -> OsInfo {
        self.os.clone()
    }

    fn free_disk_bytes(&self, _target_dir: &Path) -> Result<u64, String> {
        Ok(self.free_bytes)
    }

    fn file_exists(&self, path: &Path) -> bool {
        self.files.contains_key(&Self::normalize_key(path))
    }

    fn dir_exists(&self, path: &Path) -> bool {
        self.dirs.contains(&Self::normalize_key(path))
    }

    fn read_to_string(&self, path: &Path) -> Result<String, String> {
        self.files
            .get(&Self::normalize_key(path))
            .cloned()
            .ok_or_else(|| format!("Archivo simulado inexistente: {}", path.display()))
    }

    fn glob_matching_dirs(&self, parent: &Path, prefix: &str) -> Vec<PathBuf> {
        let parent_key = Self::normalize_key(parent);
        let prefix_lower = prefix.to_ascii_lowercase();
        let mut out = Vec::new();
        for dir in &self.dirs {
            let Some(rest) = dir.strip_prefix(&format!("{parent_key}\\")) else {
                continue;
            };
            if !rest.contains('\\') && rest.starts_with(&prefix_lower) {
                out.push(parent.join(rest));
            }
        }
        out
    }

    fn find_in_path(&self, exe_name: &str) -> Option<PathBuf> {
        let key = exe_name
            .trim_end_matches(".exe")
            .trim_end_matches(".cmd")
            .to_ascii_lowercase();
        self.path_bins.get(&key).cloned()
    }

    fn env_var(&self, key: &str) -> Option<String> {
        self.env_vars
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.clone())
    }

    fn run_command(&self, program: &str, args: &[&str]) -> Result<CommandOutput, String> {
        let mut cmd = Vec::with_capacity(args.len() + 1);
        cmd.push(program.to_string());
        for arg in args {
            cmd.push((*arg).to_string());
        }
        if let Ok(mut guard) = self.recorded_commands.lock() {
            guard.push(cmd);
        }

        let full = if args.is_empty() {
            program.to_string()
        } else {
            format!("{program} {}", args.join(" "))
        };
        if let Some(resp) = self.command_responses.get(&full) {
            return resp.clone();
        }
        if let Some(resp) = self.command_responses.get(program) {
            return resp.clone();
        }
        Ok(CommandOutput {
            success: true,
            status_code: Some(0),
            stdout: String::new(),
            stderr: String::new(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientInstallSpec {
    pub kind: AgentClientKind,
    pub display_name: &'static str,
    pub auto_install_cmd: &'static str,
    pub fallback_cmd: Option<&'static str>,
    pub official_url: &'static str,
}

pub fn client_install_spec(kind: &AgentClientKind) -> ClientInstallSpec {
    match kind {
        AgentClientKind::ClaudeDesktop => ClientInstallSpec {
            kind: AgentClientKind::ClaudeDesktop,
            display_name: "Claude Desktop",
            auto_install_cmd: winget_install!("Anthropic.Claude"),
            fallback_cmd: None,
            official_url: "https://claude.ai/download",
        },
        AgentClientKind::ClaudeCli => ClientInstallSpec {
            kind: AgentClientKind::ClaudeCli,
            display_name: "Claude Code CLI",
            auto_install_cmd: "powershell -NoProfile -Command \"irm https://claude.ai/install.ps1 | iex\"",
            fallback_cmd: Some(winget_install!("Anthropic.ClaudeCode")),
            official_url: "https://docs.anthropic.com/en/docs/claude-code",
        },
        AgentClientKind::OpenAiDesktop => ClientInstallSpec {
            kind: AgentClientKind::OpenAiDesktop,
            display_name: "OpenAI ChatGPT Desktop",
            auto_install_cmd: winget_install!("OpenAI.ChatGPT"),
            fallback_cmd: None,
            official_url: "https://chatgpt.com/download",
        },
        AgentClientKind::CodexCli => ClientInstallSpec {
            kind: AgentClientKind::CodexCli,
            display_name: "Codex CLI",
            auto_install_cmd: winget_install!("OpenAI.Codex"),
            fallback_cmd: None,
            official_url: "https://github.com/openai/codex",
        },
        AgentClientKind::AntigravityDesktop => ClientInstallSpec {
            kind: AgentClientKind::AntigravityDesktop,
            display_name: "Google Antigravity App",
            auto_install_cmd: winget_install!("Google.Antigravity"),
            fallback_cmd: None,
            official_url: "https://antigravity.google/download",
        },
        AgentClientKind::AgyCli => ClientInstallSpec {
            kind: AgentClientKind::AgyCli,
            display_name: "AGY CLI",
            auto_install_cmd: "powershell -NoProfile -Command \"irm https://antigravity.google/cli/install.ps1 | iex\"",
            fallback_cmd: Some(winget_install!("Google.AntigravityCLI")),
            official_url: "https://antigravity.google/cli",
        },
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightConfig {
    pub target_install_dir: PathBuf,
    pub selected_clients: Vec<AgentClientKind>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreflightReport {
    pub all_passed: bool,
    pub checks: Vec<CheckItem>,
    pub detected_clients: Vec<AgentClientKind>,
    pub missing_selected_clients: Vec<AgentClientKind>,
    pub bambu_exe_path: Option<PathBuf>,
    pub orca_exe_path: Option<PathBuf>,
    pub uv_exe_path: Option<PathBuf>,
    pub cad_exe_path: Option<PathBuf>,
    /// Desglose de `bundled_tools`: cada pieza que falla, con su propio arreglo.
    pub bundled_repairs: Vec<CheckItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CadHardeningReport {
    pub executed_commands: Vec<String>,
    pub persistent_env_vars: Vec<(String, String)>,
}

pub fn run_preflight(probe: &dyn SystemProbe, config: &PreflightConfig) -> PreflightReport {
    let check1 = check_system_disk(probe, &config.target_install_dir);
    let check2 = check_vcredist_x64(probe);
    let (check3, detected_clients, missing_selected_clients) =
        check_agent_clients(probe, &config.selected_clients);
    let (check4, bambu_exe_path) = check_bambu_studio_p2s(probe);
    let check5 = check_bambu_firstguide(probe);
    let bundled = check_bundled_tools(probe, &config.target_install_dir);

    let checks = vec![check1, check2, check3, check4, check5, bundled.item];
    let all_passed = checks.iter().all(|c| c.passed);

    PreflightReport {
        all_passed,
        checks,
        detected_clients,
        missing_selected_clients,
        bambu_exe_path,
        orca_exe_path: bundled.orca_exe,
        uv_exe_path: bundled.uv_exe,
        cad_exe_path: bundled.cad_exe,
        bundled_repairs: bundled.repairs,
    }
}

pub fn check_system_disk(probe: &dyn SystemProbe, target_dir: &Path) -> CheckItem {
    let os = probe.os_info();
    let arch_ok = os.is_windows_10_or_11 && os.arch == "x86_64";
    let free_res = probe.free_disk_bytes(target_dir);

    let (passed, detail) = match (arch_ok, &free_res) {
        (true, Ok(free)) if *free >= MIN_FREE_DISK_BYTES => {
            let free_gib = *free as f64 / (1024.0 * 1024.0 * 1024.0);
            (
                true,
                tr!(
                    es: "{} compatible; {free_gib:.2} GiB libres.",
                    en: "{} is compatible; {free_gib:.2} GiB free.",
                    os.description,
                ),
            )
        }
        (false, Ok(free)) => {
            let free_gib = *free as f64 / (1024.0 * 1024.0 * 1024.0);
            (
                false,
                tr!(
                    es: "Sistema incompatible ({}) con {free_gib:.2} GiB libres; se requiere Windows 10/11 x86_64.",
                    en: "This system is not compatible ({}), with {free_gib:.2} GiB free; Windows 10/11 x86_64 is required.",
                    os.description,
                ),
            )
        }
        (true, Ok(free)) => {
            let free_gib = *free as f64 / (1024.0 * 1024.0 * 1024.0);
            (
                false,
                tr!(
                    es: "Espacio insuficiente en {}: {free_gib:.2} GiB libres (mínimo requerido: 2.50 GiB).",
                    en: "Not enough space in {}: {free_gib:.2} GiB free (minimum required: 2.50 GiB).",
                    target_dir.display(),
                ),
            )
        }
        (_, Err(err)) => (
            false,
            tr!(
                es: "No se pudo verificar espacio libre en {}: {err}",
                en: "Could not check the free space in {}: {err}",
                target_dir.display(),
            ),
        ),
    };

    CheckItem {
        id: "system_disk".into(),
        title: tr!(
            es: "Sistema Windows 10/11 x86_64 y espacio libre (>= 2.5 GiB)",
            en: "Windows 10/11 x86_64 system and free space (>= 2.5 GiB)",
        ),
        passed,
        detail,
        official_url: Some("https://support.microsoft.com/windows".into()),
        manual_steps: vec![
            tr!(
                es: "Verifica que estás usando Windows 10 o Windows 11 de 64 bits (x86_64).",
                en: "Check that you are using 64-bit (x86_64) Windows 10 or Windows 11.",
            ),
            tr!(
                es: "Libera al menos 2.5 GiB (2 684 354 560 bytes) en la unidad de destino ({}).",
                en: "Free at least 2.5 GiB (2,684,354,560 bytes) on the destination drive ({}).",
                target_dir.display(),
            ),
            tr!(
                es: "Abre Configuración > Sistema > Almacenamiento o ejecuta cleanmgr para limpiar archivos temporales.",
                en: "Open Settings > System > Storage, or run cleanmgr, to clean up temporary files.",
            ),
            tr!(
                es: "Vuelve a ejecutar cad2bambu.exe setup cuando el espacio esté disponible.",
                en: "Run cad2bambu.exe setup again when there is enough space.",
            ),
        ],
        auto_install_cmd: None,
    }
}

pub fn check_vcredist_x64(probe: &dyn SystemProbe) -> CheckItem {
    let system_root = probe
        .env_var("SystemRoot")
        .unwrap_or_else(|| r"C:\Windows".into());
    let sys32 = PathBuf::from(system_root).join("System32");
    let vcruntime = sys32.join("vcruntime140.dll");
    let msvcp = sys32.join("msvcp140.dll");

    let has_vcruntime = probe.file_exists(&vcruntime);
    let has_msvcp = probe.file_exists(&msvcp);
    let passed = has_vcruntime && has_msvcp;

    let detail = if passed {
        tr!(
            es: "Encontradas vcruntime140.dll y msvcp140.dll en {}.",
            en: "Found vcruntime140.dll and msvcp140.dll in {}.",
            sys32.display(),
        )
    } else {
        let mut missing = Vec::new();
        if !has_vcruntime {
            missing.push("vcruntime140.dll");
        }
        if !has_msvcp {
            missing.push("msvcp140.dll");
        }
        tr!(
            es: "Faltan DLLs de Visual C++ x64 en {}: {}.",
            en: "Visual C++ x64 DLLs are missing from {}: {}.",
            sys32.display(),
            missing.join(", "),
        )
    };

    CheckItem {
        id: "vcredist_x64".into(),
        title: "Microsoft Visual C++ Redistributable x64 (14.52.37029.0+)".into(),
        passed,
        detail,
        official_url: Some("https://aka.ms/vs/17/release/vc_redist.x64.exe".into()),
        manual_steps: vec![
            tr!(
                es: "Ejecuta en PowerShell: {}",
                en: "Run in PowerShell: {}",
                winget_install!("Microsoft.VCRedist.2015+.x64"),
            ),
            tr!(
                es: "Si winget no está disponible, descarga el instalador oficial x64 desde https://aka.ms/vs/17/release/vc_redist.x64.exe y ejecútalo.",
                en: "If winget is not available, download the official x64 installer from https://aka.ms/vs/17/release/vc_redist.x64.exe and run it.",
            ),
            tr!(
                es: "Confirma que existen {} y {} y vuelve a ejecutar cad2bambu.exe setup.",
                en: "Check that {} and {} exist, and run cad2bambu.exe setup again.",
                vcruntime.display(),
                msvcp.display(),
            ),
        ],
        auto_install_cmd: Some(winget_install!("Microsoft.VCRedist.2015+.x64").into()),
    }
}

pub fn detect_agent_clients(probe: &dyn SystemProbe) -> Vec<AgentClientKind> {
    let local_appdata = probe
        .env_var("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Local"));
    let userprofile = probe
        .env_var("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
    let program_files = probe
        .env_var("ProgramFiles")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));

    let mut detected = Vec::new();

    let claude_desktop = probe
        .file_exists(&local_appdata.join("AnthropicClaude").join("claude.exe"))
        || probe.file_exists(
            &local_appdata
                .join("Programs")
                .join("claude")
                .join("Claude.exe"),
        )
        || !probe
            .glob_matching_dirs(&local_appdata.join("Packages"), "Claude_")
            .is_empty();
    if claude_desktop {
        detected.push(AgentClientKind::ClaudeDesktop);
    }

    let claude_cli = probe.file_exists(&userprofile.join(".local").join("bin").join("claude.exe"))
        || probe.find_in_path("claude").is_some();
    if claude_cli {
        detected.push(AgentClientKind::ClaudeCli);
    }

    let openai_desktop = !probe
        .glob_matching_dirs(&local_appdata.join("Packages"), "OpenAI.Codex_")
        .is_empty();
    if openai_desktop {
        detected.push(AgentClientKind::OpenAiDesktop);
    }

    if probe.find_in_path("codex").is_some() {
        detected.push(AgentClientKind::CodexCli);
    }

    let antigravity_desktop = probe.file_exists(
        &local_appdata
            .join("Programs")
            .join("Antigravity")
            .join("Antigravity.exe"),
    ) || probe
        .file_exists(&program_files.join("Antigravity").join("Antigravity.exe"));
    if antigravity_desktop {
        detected.push(AgentClientKind::AntigravityDesktop);
    }

    let agy_cli = probe.file_exists(&local_appdata.join("agy").join("bin").join("agy.exe"))
        || probe.find_in_path("agy").is_some();
    if agy_cli {
        detected.push(AgentClientKind::AgyCli);
    }

    detected
}

pub fn check_agent_clients(
    probe: &dyn SystemProbe,
    selected_clients: &[AgentClientKind],
) -> (CheckItem, Vec<AgentClientKind>, Vec<AgentClientKind>) {
    let detected = detect_agent_clients(probe);
    let missing_selected: Vec<AgentClientKind> = selected_clients
        .iter()
        .filter(|c| !detected.contains(c))
        .cloned()
        .collect();

    let passed = if selected_clients.is_empty() {
        !detected.is_empty()
    } else {
        missing_selected.is_empty()
    };

    let primary_missing = missing_selected
        .first()
        .cloned()
        .unwrap_or(AgentClientKind::ClaudeDesktop);
    let primary_spec = client_install_spec(&primary_missing);

    let detail = if passed {
        let names: Vec<&str> = detected
            .iter()
            .map(|k| client_install_spec(k).display_name)
            .collect();
        tr!(es: "Clientes de IA detectados: {}.", en: "AI clients detected: {}.", names.join(", "))
    } else if selected_clients.is_empty() {
        tr!(
            es: "No se detectó ningún cliente de IA compatible (Claude Desktop/CLI, OpenAI ChatGPT/Codex CLI o Antigravity/AGY CLI).",
            en: "No compatible AI client was detected (Claude Desktop/CLI, OpenAI ChatGPT/Codex CLI or Antigravity/AGY CLI).",
        )
    } else {
        let names: Vec<&str> = missing_selected
            .iter()
            .map(|k| client_install_spec(k).display_name)
            .collect();
        tr!(
            es: "Faltan clientes seleccionados por el usuario: {}.",
            en: "These selected clients are missing: {}.",
            names.join(", "),
        )
    };

    let mut manual_steps = Vec::new();
    let clients_to_document: Vec<AgentClientKind> = if !missing_selected.is_empty() {
        missing_selected.clone()
    } else {
        vec![
            AgentClientKind::ClaudeDesktop,
            AgentClientKind::ClaudeCli,
            AgentClientKind::OpenAiDesktop,
            AgentClientKind::CodexCli,
            AgentClientKind::AntigravityDesktop,
            AgentClientKind::AgyCli,
        ]
    };

    for kind in &clients_to_document {
        let spec = client_install_spec(kind);
        let fallback_note = match spec.fallback_cmd {
            Some(fb) => tr!(es: " (respaldo: {fb})", en: " (alternative: {fb})"),
            None => String::new(),
        };
        manual_steps.push(tr!(
            es: "Instala {}: {} | web oficial: {}{fallback_note}",
            en: "Install {}: {} | official website: {}{fallback_note}",
            spec.display_name,
            spec.auto_install_cmd,
            spec.official_url,
        ));
    }
    manual_steps.push(tr!(
        es: "Inicia sesión con tu cuenta personal dentro del cliente de IA instalado.",
        en: "Sign in with your personal account in the AI client you installed.",
    ));
    manual_steps.push(
        tr!(
            es: "Si la app de escritorio ya estaba abierta o minimizada en la bandeja del sistema, ciérrala por completo y reiníciala para recargar la configuración MCP.",
            en: "If the desktop app was already open or minimized to the system tray, close it completely and start it again so it reloads the MCP configuration.",
        ),
    );

    let item = CheckItem {
        id: "agent_clients".into(),
        title: tr!(
            es: "Cliente de IA oficial instalado (Claude, OpenAI/Codex o Antigravity)",
            en: "Official AI client installed (Claude, OpenAI/Codex or Antigravity)",
        ),
        passed,
        detail,
        official_url: Some(primary_spec.official_url.into()),
        manual_steps,
        auto_install_cmd: Some(primary_spec.auto_install_cmd.into()),
    };

    (item, detected, missing_selected)
}

fn bambu_studio_candidates(probe: &dyn SystemProbe) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(env_exe) = probe.env_var("CAD2BAMBU_BAMBU_EXE")
        && !env_exe.trim().is_empty()
    {
        candidates.push(PathBuf::from(env_exe));
    }
    candidates.push(PathBuf::from(
        r"C:\Program Files\Bambu Studio\bambu-studio.exe",
    ));
    if let Some(pf) = probe.env_var("ProgramFiles") {
        candidates.push(
            PathBuf::from(pf)
                .join("Bambu Studio")
                .join("bambu-studio.exe"),
        );
    }
    if let Some(local) = probe.env_var("LOCALAPPDATA") {
        candidates.push(
            PathBuf::from(local)
                .join("Programs")
                .join("Bambu Studio")
                .join("bambu-studio.exe"),
        );
    }
    candidates
}

pub fn check_bambu_studio_p2s(probe: &dyn SystemProbe) -> (CheckItem, Option<PathBuf>) {
    let found_exe = bambu_studio_candidates(probe)
        .into_iter()
        .find(|p| probe.file_exists(p));
    let profile_path = found_exe.as_ref().and_then(|exe| {
        exe.parent().map(|dir| {
            dir.join("resources")
                .join("profiles")
                .join("BBL")
                .join("machine")
                .join("Bambu Lab P2S 0.4 nozzle.json")
        })
    });
    let has_profile = profile_path
        .as_ref()
        .is_some_and(|profile| probe.file_exists(profile));

    let passed = found_exe.is_some() && has_profile;
    let detail = match (&found_exe, has_profile) {
        (Some(exe), true) => tr!(
            es: "Bambu Studio detectado en {} con perfil Bambu Lab P2S 0.4 nozzle.json.",
            en: "Bambu Studio detected at {} with the profile Bambu Lab P2S 0.4 nozzle.json.",
            exe.display(),
        ),
        (Some(exe), false) => tr!(
            es: "Bambu Studio encontrado en {}, pero falta el perfil {}.",
            en: "Bambu Studio was found at {}, but the profile {} is missing.",
            exe.display(),
            profile_path.as_ref().map(|p| p.display().to_string()).unwrap_or_default(),
        ),
        (None, _) => {
            tr!(
                es: "No se encontró bambu-studio.exe ni el perfil Bambu Lab P2S 0.4 nozzle.json.",
                en: "Neither bambu-studio.exe nor the profile Bambu Lab P2S 0.4 nozzle.json was found.",
            )
        }
    };

    let item = CheckItem {
        id: "bambu_studio_p2s".into(),
        title: tr!(
            es: "Bambu Studio estable (02.09.02.65+) y perfil Bambu Lab P2S 0.4 nozzle",
            en: "Stable Bambu Studio (02.09.02.65+) and Bambu Lab P2S 0.4 nozzle profile",
        ),
        passed,
        detail,
        official_url: Some("https://bambulab.com/en/download/studio".into()),
        manual_steps: vec![
            tr!(es: "Ejecuta: {}", en: "Run: {}", winget_install!("Bambulab.Bambustudio")),
            tr!(
                es: "Si prefieres descarga directa, obtén Bambu Studio estable (NO Bambu Connect beta) desde https://bambulab.com/en/download/studio.",
                en: "If you prefer a direct download, get the stable Bambu Studio (NOT the Bambu Connect beta) from https://bambulab.com/en/download/studio.",
            ),
            tr!(
                es: "Comprueba que exista resources\\profiles\\BBL\\machine\\Bambu Lab P2S 0.4 nozzle.json dentro del directorio de instalación.",
                en: "Check that resources\\profiles\\BBL\\machine\\Bambu Lab P2S 0.4 nozzle.json exists inside the installation folder.",
            ),
        ],
        auto_install_cmd: Some(winget_install!("Bambulab.Bambustudio").into()),
    };

    (item, found_exe)
}

pub fn parse_bambu_studio_conf(raw: &str) -> Result<serde_json::Value, String> {
    let mut lines: Vec<&str> = raw.lines().collect();
    while let Some(last) = lines.last() {
        let trimmed = last.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            lines.pop();
        } else {
            break;
        }
    }
    let cleaned = lines.join("\n");
    serde_json::from_str::<serde_json::Value>(&cleaned).map_err(|e| {
        tr!(
            es: "JSON inválido en BambuStudio.conf: {e}",
            en: "Invalid JSON in BambuStudio.conf: {e}",
        )
    })
}

pub fn is_bambu_firstguide_finished(raw: &str) -> Result<bool, String> {
    let value = parse_bambu_studio_conf(raw)?;
    Ok(value
        .get("firstguide")
        .and_then(|fg| fg.get("finish"))
        .and_then(|v| v.as_bool())
        == Some(true))
}

pub fn check_bambu_firstguide(probe: &dyn SystemProbe) -> CheckItem {
    let appdata = probe
        .env_var("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public\AppData\Roaming"));
    let conf_path = appdata.join("BambuStudio").join("BambuStudio.conf");

    let (passed, detail) = if !probe.file_exists(&conf_path) {
        (
            false,
            tr!(
                es: "No existe {} (asistente inicial de Bambu Studio pendiente).",
                en: "{} does not exist (the Bambu Studio setup wizard has not been completed).",
                conf_path.display(),
            ),
        )
    } else {
        match probe
            .read_to_string(&conf_path)
            .and_then(|raw| is_bambu_firstguide_finished(&raw))
        {
            Ok(true) => (
                true,
                tr!(
                    es: "firstguide.finish == true verificado en {}.",
                    en: "firstguide.finish == true confirmed in {}.",
                    conf_path.display(),
                ),
            ),
            Ok(false) => (
                false,
                tr!(
                    es: "firstguide.finish es false o no está definido en {}.",
                    en: "firstguide.finish is false or not set in {}.",
                    conf_path.display(),
                ),
            ),
            Err(err) => (
                false,
                tr!(
                    es: "Error al leer {}: {err}",
                    en: "Could not read {}: {err}",
                    conf_path.display(),
                ),
            ),
        }
    };

    CheckItem {
        id: "bambu_firstguide".into(),
        title: tr!(
            es: "Asistente inicial de Bambu Studio completado (región real + P2S)",
            en: "Bambu Studio setup wizard completed (real region + P2S)",
        ),
        passed,
        detail,
        official_url: Some("https://bambulab.com/en/download/studio".into()),
        manual_steps: vec![
            tr!(
                es: "1. Abre Bambu Studio una vez y acepta los términos y condiciones.",
                en: "1. Open Bambu Studio once and accept the terms and conditions.",
            ),
            tr!(
                es: "2. Elige tu región real (por ejemplo, North America; nunca dejes Asia-Pacific por defecto si inicias sesión).",
                en: "2. Choose your real region (for example, North America; never leave Asia-Pacific as the default if you sign in).",
            ),
            tr!(
                es: "3. Selecciona Bambu Lab P2S (0.4 mm nozzle) en el asistente inicial y complétalo.",
                en: "3. Select Bambu Lab P2S (0.4 mm nozzle) in the setup wizard and finish it.",
            ),
        ],
        auto_install_cmd: None,
    }
}

pub struct BundledTools {
    pub item: CheckItem,
    pub repairs: Vec<CheckItem>,
    pub orca_exe: Option<PathBuf>,
    pub uv_exe: Option<PathBuf>,
    pub cad_exe: Option<PathBuf>,
}

pub fn check_bundled_tools(probe: &dyn SystemProbe, base: &Path) -> BundledTools {
    let mut packaged_issues = Vec::new();

    let orca_exe = locate_tool(
        probe,
        "CAD2BAMBU_ORCA_EXE",
        base.join("orca-slicer").join("orca-slicer.exe"),
    );
    match &orca_exe {
        Ok(exe) => packaged_issues.extend(orca_folder_issues(probe, exe)),
        Err(missing) => packaged_issues.push(format!("OrcaSlicer 2.5.5: {missing}")),
    }

    let packaged_uv = base.join("bin").join("uv.exe");
    let uv_exe = if probe.file_exists(&packaged_uv) {
        Some(packaged_uv.clone())
    } else {
        probe.find_in_path("uv")
    };
    let uv_issue = match &uv_exe {
        Some(exe) => tool_version(probe, exe, "uv").err(),
        None => Some(tr!(
            es: "uv 0.14.0: no existe {}",
            en: "uv 0.14.0: {} does not exist",
            packaged_uv.display(),
        )),
    };
    let uv_ready = uv_issue.is_none();
    packaged_issues.extend(uv_issue);

    let cad_exe = locate_tool(probe, "CAD2BAMBU_CAD_EXE", cad_tool::cad_exe(base));
    let cad_issue = match &cad_exe {
        Ok(exe) => match tool_version(probe, exe, "cad") {
            Ok(version) if version.contains(cad_tool::CAD_VERSION) => None,
            Ok(version) => Some(tr!(
                es: "cad debe estar en {} estable (detectado: {version})",
                en: "cad must be the stable {} version (detected: {version})",
                cad_tool::CAD_VERSION,
            )),
            Err(issue) => Some(issue),
        },
        Err(missing) => Some(format!("cad {}: {missing}", cad_tool::CAD_VERSION)),
    };

    let mut issues = packaged_issues.clone();
    let mut repairs = Vec::new();
    if !packaged_issues.is_empty() {
        repairs.push(packaged_tools_repair(base, &packaged_issues));
    }
    if let Some(issue) = cad_issue {
        repairs.push(cad_repair(probe, base, uv_exe.as_deref(), uv_ready, &issue));
        issues.push(issue);
    }

    let passed = issues.is_empty();
    let item = CheckItem {
        id: "bundled_tools".into(),
        title: tr!(
            es: "Herramientas incluidas (OrcaSlicer 2.5.5 AGPLv3, uv 0.14.0 y cad 0.11.30)",
            en: "Included tools (OrcaSlicer 2.5.5 AGPLv3, uv 0.14.0 and cad 0.11.30)",
        ),
        passed,
        detail: if passed {
            tr!(
                es: "OrcaSlicer 2.5.5 portable (con vcruntime140.dll y LICENSE.txt AGPLv3), uv y cad 0.11.30 verificados.",
                en: "OrcaSlicer 2.5.5 portable (with vcruntime140.dll and its AGPLv3 LICENSE.txt), uv and cad 0.11.30 verified.",
            )
        } else {
            tr!(
                es: "Herramientas incluidas incompletas: {}.",
                en: "The included tools are not complete: {}.",
                issues.join("; "),
            )
        },
        official_url: Some("https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5".into()),
        manual_steps: repairs
            .iter()
            .flat_map(|repair| repair.manual_steps.clone())
            .collect(),
        auto_install_cmd: repairs
            .iter()
            .find_map(|repair| repair.auto_install_cmd.clone()),
    };

    BundledTools {
        item,
        repairs,
        orca_exe: orca_exe.ok(),
        uv_exe,
        cad_exe: cad_exe.ok(),
    }
}

fn override_path(probe: &dyn SystemProbe, var: &str) -> Option<PathBuf> {
    probe
        .env_var(var)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn locate_tool(
    probe: &dyn SystemProbe,
    override_var: &str,
    installed: PathBuf,
) -> Result<PathBuf, String> {
    match override_path(probe, override_var) {
        Some(path) if probe.file_exists(&path) => Ok(path),
        Some(path) => Err(tr!(
            es: "{override_var} apunta a una ruta inexistente ({})",
            en: "{override_var} points to a path that does not exist ({})",
            path.display(),
        )),
        None if probe.file_exists(&installed) => Ok(installed),
        None => Err(tr!(es: "no existe {}", en: "{} does not exist", installed.display())),
    }
}

fn tool_version(probe: &dyn SystemProbe, exe: &Path, name: &str) -> Result<String, String> {
    match probe.run_command(&exe.to_string_lossy(), &["--version"]) {
        Ok(out) if !out.success => Err(tr!(
            es: "{name} --version falló: {}",
            en: "{name} --version failed: {}",
            out.stderr.trim(),
        )),
        Ok(out) if has_prerelease_tag(&out.stdout) => Err(tr!(
            es: "{name} reportó versión pre-release prohibida: {}",
            en: "{name} reported a forbidden pre-release version: {}",
            out.stdout.trim(),
        )),
        Ok(out) => Ok(out.stdout.trim().to_string()),
        Err(err) => Err(tr!(
            es: "no se pudo ejecutar {name}: {err}",
            en: "could not run {name}: {err}",
        )),
    }
}

fn orca_folder_issues(probe: &dyn SystemProbe, exe: &Path) -> Vec<String> {
    let Some(root) = exe.parent() else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    if !probe.file_exists(&root.join("vcruntime140.dll")) {
        issues.push(tr!(
            es: "falta vcruntime140.dll en la raíz de OrcaSlicer ({})",
            en: "vcruntime140.dll is missing from the OrcaSlicer folder ({})",
            root.display(),
        ));
    }
    let license_path = root.join("LICENSE.txt");
    match probe.read_to_string(&license_path) {
        Ok(text) => {
            let upper = text.to_ascii_uppercase();
            if !upper.contains("AGPL") && !upper.contains("GNU AFFERO GENERAL PUBLIC LICENSE") {
                issues.push(tr!(
                    es: "{} no contiene la licencia GNU AGPLv3 esperada",
                    en: "{} does not contain the expected GNU AGPLv3 license",
                    license_path.display(),
                ));
            }
        }
        Err(_) => issues.push(tr!(
            es: "falta LICENSE.txt (GNU AGPLv3) en {}",
            en: "LICENSE.txt (GNU AGPLv3) is missing from {}",
            root.display(),
        )),
    }
    issues
}

fn packaged_tools_repair(base: &Path, issues: &[String]) -> CheckItem {
    CheckItem {
        id: "packaged_tools".into(),
        title: tr!(
            es: "OrcaSlicer 2.5.5 y uv 0.14.0 incluidos en el instalador",
            en: "OrcaSlicer 2.5.5 and uv 0.14.0, included in the installer",
        ),
        passed: false,
        detail: issues.join("; "),
        official_url: Some("https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5".into()),
        manual_steps: vec![
            tr!(
                es: "Vuelve a ejecutar el instalador de cad2bambu: repone OrcaSlicer y uv en su carpeta.",
                en: "Run the cad2bambu installer again: it puts OrcaSlicer and uv back in their folder.",
            ),
            tr!(
                es: "Si prefieres hacerlo a mano, descarga OrcaSlicer 2.5.5 portable para Windows (https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5) y descomprímelo en {} comprobando que queden orca-slicer.exe, vcruntime140.dll y LICENSE.txt (GNU AGPLv3).",
                en: "If you prefer to do it by hand, download OrcaSlicer 2.5.5 portable for Windows (https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5) and unzip it into {}, making sure that orca-slicer.exe, vcruntime140.dll and LICENSE.txt (GNU AGPLv3) are there.",
                base.join("orca-slicer").display(),
            ),
            tr!(
                es: "Descarga uv-x86_64-pc-windows-msvc.zip de uv 0.14.0 (https://github.com/astral-sh/uv/releases/tag/0.14.0) y copia uv.exe en {}.",
                en: "Download uv-x86_64-pc-windows-msvc.zip for uv 0.14.0 (https://github.com/astral-sh/uv/releases/tag/0.14.0) and copy uv.exe to {}.",
                base.join("bin").display(),
            ),
            tr!(
                es: "Si definiste CAD2BAMBU_ORCA_EXE, corrige su ruta o elimina la variable.",
                en: "If you set CAD2BAMBU_ORCA_EXE, fix its path or remove the variable.",
            ),
        ],
        auto_install_cmd: None,
    }
}

fn cad_repair(
    probe: &dyn SystemProbe,
    base: &Path,
    uv_exe: Option<&Path>,
    uv_ready: bool,
    issue: &str,
) -> CheckItem {
    let packaged_uv = base.join("bin").join("uv.exe");
    let uv = uv_exe.unwrap_or(&packaged_uv);
    let overridden = override_path(probe, "CAD2BAMBU_CAD_EXE").is_some();
    let mut manual_steps = cad_tool::manual_steps(uv, base);
    if overridden {
        manual_steps.insert(
            0,
            tr!(
                es: "Corrige la ruta de CAD2BAMBU_CAD_EXE o elimina esa variable: mientras exista, cad2bambu no usa su propia copia de cad.",
                en: "Fix the path in CAD2BAMBU_CAD_EXE or remove that variable: while it exists, cad2bambu does not use its own copy of cad.",
            ),
        );
    } else if !uv_ready {
        manual_steps.insert(
            0,
            tr!(
                es: "Primero repón uv 0.14.0 en {}.",
                en: "First put uv 0.14.0 back at {}.",
                uv.display(),
            ),
        );
    }
    CheckItem {
        id: cad_tool::CAD_STEP_ID.into(),
        title: tr!(
            es: "text-to-cad (cad 0.11.30) en la carpeta propia de cad2bambu",
            en: "text-to-cad (cad 0.11.30) in cad2bambu's own folder",
        ),
        passed: false,
        detail: issue.into(),
        official_url: Some("https://github.com/earthtojake/text-to-cad".into()),
        manual_steps,
        auto_install_cmd: (uv_ready && !overridden).then(|| cad_tool::install_command(uv, base)),
    }
}

pub fn apply_cad_privacy_hardening(
    probe: &dyn SystemProbe,
    cad_exe: &Path,
) -> Result<CadHardeningReport, CoreError> {
    let cad_str = cad_exe.to_string_lossy().into_owned();
    let mut executed = Vec::new();

    for args in [&["telemetry", "off"][..], &["update", "auto", "off"][..]] {
        let out = probe.run_command(&cad_str, args).map_err(|e| {
            CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "Error al ejecutar '{} {}': {e}",
                    en: "Could not run '{} {}': {e}",
                    cad_str,
                    args.join(" "),
                ),
                tr!(
                    es: "Verifica que cad.exe 0.11.30 esté accesible y vuelve a intentarlo.",
                    en: "Check that cad.exe 0.11.30 can be run and try again.",
                ),
            )
        })?;
        if !out.success {
            return Err(CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "'{} {}' devolvió código {:?}: {}",
                    en: "'{} {}' returned code {:?}: {}",
                    cad_str,
                    args.join(" "),
                    out.status_code,
                    out.stderr.trim(),
                ),
                tr!(
                    es: "Ejecuta manualmente cad telemetry off y cad update auto off.",
                    en: "Run cad telemetry off and cad update auto off yourself.",
                ),
            ));
        }
        executed.push(format!("{cad_str} {}", args.join(" ")));
    }

    let env_pairs = [
        ("CAD_TELEMETRY", "0"),
        ("CAD_UPDATE_CHECK", "0"),
        ("DO_NOT_TRACK", "1"),
    ];
    for (key, val) in env_pairs {
        let script = format!("[Environment]::SetEnvironmentVariable('{key}', '{val}', 'User')");
        let args = utf8_powershell_args(&script);
        let out = probe
            .run_command("powershell", &args.each_ref().map(String::as_str))
            .map_err(|e| {
                CoreError::new(
                    ErrorCode::ProcessFailed,
                    tr!(
                        es: "Error al guardar {key}={val} en las variables del usuario: {e}",
                        en: "Could not save {key}={val} in your user variables: {e}",
                    ),
                    tr!(
                        es: "Configura las variables de entorno de usuario manualmente en Windows.",
                        en: "Set the user environment variables in Windows yourself.",
                    ),
                )
            })?;
        if !out.success {
            return Err(CoreError::new(
                ErrorCode::ProcessFailed,
                tr!(
                    es: "No se pudo guardar {key}={val} en las variables del usuario ({:?}): {}",
                    en: "Could not save {key}={val} in your user variables ({:?}): {}",
                    out.status_code,
                    out.stderr.trim(),
                ),
                tr!(
                    es: "Configura CAD_TELEMETRY=0, CAD_UPDATE_CHECK=0 y DO_NOT_TRACK=1 en las variables del usuario.",
                    en: "Set CAD_TELEMETRY=0, CAD_UPDATE_CHECK=0 and DO_NOT_TRACK=1 in your user variables.",
                ),
            ));
        }
        executed.push(script);
    }

    Ok(CadHardeningReport {
        executed_commands: executed,
        persistent_env_vars: env_pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_added_to_the_saved_path_is_found_without_restarting() {
        let temp = tempfile::tempdir().unwrap();
        let inherited = temp.path().join("heredado");
        let added = temp.path().join("Añadido después");
        for dir in [&inherited, &added] {
            std::fs::create_dir(dir).unwrap();
        }
        let codex = added.join("codex.exe");
        std::fs::write(&codex, "exe").unwrap();

        let inherited = inherited.into_os_string();
        assert_eq!(
            find_executable(
                Some(inherited.clone()),
                || Some(added.clone().into()),
                "codex"
            ),
            Some(codex)
        );
        assert_eq!(find_executable(Some(inherited), || None, "codex"), None);
    }

    #[test]
    fn bambu_studio_is_only_searched_in_its_override_and_windows_program_folders() {
        let mut probe = MockSystemProbe::healthy_windows_default(Path::new(r"C:\cad2bambu"));
        probe.set_env("CAD2BAMBU_BAMBU_EXE", r"E:\Mis programas\bambu-studio.exe");
        let [chosen, standard @ ..] = &bambu_studio_candidates(&probe)[..] else {
            panic!("sin rutas");
        };
        assert_eq!(chosen, Path::new(r"E:\Mis programas\bambu-studio.exe"));
        for path in standard {
            assert!(
                [r"C:\Program Files", r"C:\Users\Usuario\AppData\Local"]
                    .iter()
                    .any(|folder| path.starts_with(folder)),
                "{}",
                path.display()
            );
        }
    }

    #[test]
    fn the_saved_windows_path_is_readable() {
        assert!(find_executable(None, persisted_path, "cmd.exe").is_some());
    }
}
