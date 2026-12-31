use cad2bambu_core::tr;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf, Prefix};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use cad2bambu_core::{CoreError, ErrorCode, PrinterSpec, ToolchainPaths, flatten_bambu_profiles};
use serde::{Deserialize, Serialize};

use crate::cad_tool;
use crate::process::{
    ask_powershell, ask_with_limit, describe_exit, utf8_powershell_args, with_technical_detail,
};
use crate::versions::{BAMBU_STUDIO_VERSION, ORCA_VERSION, UV_VERSION};
use crate::{AgentClientKind, CheckItem};

pub const MIN_FREE_DISK_BYTES: u64 = 2_684_354_560;

const PROBE_TIMEOUT: Duration = Duration::from_secs(120);

/// Las bibliotecas de Visual C++ que cargan Bambu Studio y las suyas. OrcaSlicer y Python traen las
/// que necesitan en su propia carpeta.
const VC_LIBRARIES: [&str; 6] = [
    "vcruntime140.dll",
    "vcruntime140_1.dll",
    "msvcp140.dll",
    "msvcp140_atomic_wait.dll",
    "msvcp140_codecvt_ids.dll",
    "concrt140.dll",
];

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
    /// La versión que Windows muestra en las propiedades del archivo.
    fn file_version(&self, exe: &Path) -> Result<String, String>;
    /// La versión que dice OrcaSlicer al arrancar: la de las propiedades de su archivo es otra.
    fn orca_version(&self, exe: &Path) -> Result<String, String>;
    /// Prepara los perfiles de la P2S como al convertir, en una carpeta temporal que se borra.
    fn prepare_p2s_profiles(&self, profiles_dir: &Path) -> Result<(), String>;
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

        let major = ask_powershell(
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
            description: format!("Windows {major}, {arch}"),
        }
    }

    fn free_disk_bytes(&self, target_dir: &Path) -> Result<u64, String> {
        let letter = Self::resolve_drive_letter(target_dir);
        let script = format!("(Get-PSDrive '{letter}').Free");
        let output = ask_powershell(&script, PROBE_TIMEOUT).map_err(|e| {
            tr!(
                es: "No se pudo consultar el espacio libre en disco: {e}",
                en: "Could not check the free disk space: {e}",
            )
        })?;
        if !output.success {
            return Err(tr!(
                es: "Windows no pudo consultar el disco {letter}: {}",
                en: "Windows could not check disk {letter}: {}",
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
        ask_with_limit(
            Command::new(program)
                .args(args)
                .env("CAD_TELEMETRY", "0")
                .env("CAD_UPDATE_CHECK", "0")
                .env("DO_NOT_TRACK", "1")
                .env("PYTHONUTF8", "1"),
            PROBE_TIMEOUT,
        )
    }

    fn file_version(&self, exe: &Path) -> Result<String, String> {
        let exe = cad_tool::quote(exe);
        let script = format!("(Get-Item -LiteralPath {exe}).VersionInfo.FileVersion");
        let out = ask_powershell(&script, PROBE_TIMEOUT)?;
        match out.stdout.trim() {
            "" => Err(tr!(
                es: "el archivo no dice su versión. {}",
                en: "the file does not say its version. {}",
                out.stderr.trim(),
            )
            .trim_end()
            .into()),
            version => Ok(version.into()),
        }
    }

    fn orca_version(&self, exe: &Path) -> Result<String, String> {
        let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
        // Con --help no abre ventana ni toca la configuración, y deja el registro en la carpeta actual.
        let out = ask_with_limit(orca_help(exe).current_dir(dir.path()), PROBE_TIMEOUT)?;
        let logs = std::fs::read_dir(dir.path()).map_err(|e| e.to_string())?;
        logs.flatten()
            .filter_map(|log| std::fs::read(log.path()).ok())
            .find_map(|log| orca_version_in(&String::from_utf8_lossy(&log)))
            .ok_or_else(|| {
                tr!(
                    es: "no dijo su versión ({}) {}",
                    en: "it did not say its version ({}) {}",
                    describe_exit(out.status_code),
                    out.stderr.trim(),
                )
            })
    }

    fn prepare_p2s_profiles(&self, profiles_dir: &Path) -> Result<(), String> {
        let out = tempfile::tempdir().map_err(|e| e.to_string())?;
        let colors = ["#FFFFFF".to_string()];
        let spec = PrinterSpec::bambu_p2s_default();
        flatten_bambu_profiles(profiles_dir, &spec, &colors, out.path())
            .map(drop)
            .map_err(|e| e.message)
    }
}

/// OrcaSlicer es un programa de ventana: Windows no le aplica `CREATE_NO_WINDOW` y, al arrancar, se
/// engancha a la consola de quien lo lanzó, donde escribe su ayuda sin pasar por la salida capturada.
/// Con `cmd` en medio, esa consola es la oculta de `cmd`. La ruta va en una variable para que `cmd`
/// no interprete ninguno de sus caracteres.
#[cfg(windows)]
fn orca_help(exe: &Path) -> Command {
    use std::os::windows::process::CommandExt;
    let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let mut command = Command::new(Path::new(&windows).join(r"System32\cmd.exe"));
    command
        .raw_arg(r#"/D /V:OFF /S /C ""%CAD2BAMBU_ORCA%" --debug 2 --help""#)
        .env("CAD2BAMBU_ORCA", exe);
    command
}

#[cfg(not(windows))]
fn orca_help(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    command.args(["--debug", "2", "--help"]);
    command
}

fn orca_version_in(log: &str) -> Option<String> {
    let (_, rest) = log.split_once("Current OrcaSlicer Version ")?;
    rest.split_whitespace().next().map(str::to_string)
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
    let out = ask_powershell(script, PROBE_TIMEOUT).ok()?;
    out.success.then(|| out.stdout.trim().into())
}

#[derive(Debug)]
pub struct MockSystemProbe {
    pub os: OsInfo,
    pub free_bytes: u64,
    /// El motivo por el que la consulta del espacio libre no sale.
    pub disk_error: Option<String>,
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
            disk_error: None,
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

        for dll in VC_LIBRARIES {
            probe.add_file_path(&Path::new(r"C:\Windows\System32").join(dll), "dll");
        }

        probe.add_file(r"C:\Users\Usuario\.local\bin\claude.exe", "exe");
        probe.add_path_bin(
            "claude",
            PathBuf::from(r"C:\Users\Usuario\.local\bin\claude.exe"),
        );

        // En los laminadores simulados el contenido es la versión que dicen tener.
        probe.add_file(
            r"C:\Program Files\Bambu Studio\bambu-studio.exe",
            BAMBU_STUDIO_VERSION,
        );
        probe.add_file(
            r"C:\Program Files\Bambu Studio\resources\profiles\BBL\machine\Bambu Lab P2S 0.4 nozzle.json",
            "{}",
        );
        probe.add_file(
            r"C:\Users\Usuario\AppData\Roaming\BambuStudio\BambuStudio.conf",
            "{\"firstguide\": {\"finish\": true}}\n# MD5 checksum 1234abcd\n",
        );

        let orca_dir = install_dir.join("orca-slicer");
        probe.add_file_path(&orca_dir.join("orca-slicer.exe"), ORCA_VERSION);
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
        self.disk_error.clone().map_or(Ok(self.free_bytes), Err)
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

    fn file_version(&self, exe: &Path) -> Result<String, String> {
        self.read_to_string(exe)
    }

    fn orca_version(&self, exe: &Path) -> Result<String, String> {
        self.read_to_string(exe)
    }

    /// Un perfil simulado distinto de `{}` es el motivo por el que no se puede preparar.
    fn prepare_p2s_profiles(&self, profiles_dir: &Path) -> Result<(), String> {
        let machine = profiles_dir.join(r"machine\Bambu Lab P2S 0.4 nozzle.json");
        match self.read_to_string(&machine)?.as_str() {
            "{}" => Ok(()),
            problem => Err(problem.into()),
        }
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
                    es: "Windows es compatible y quedan {free_gib:.2} GB libres.",
                    en: "Windows is compatible and there are {free_gib:.2} GB free.",
                ),
            )
        }
        (false, Ok(free)) => {
            let free_gib = *free as f64 / (1024.0 * 1024.0 * 1024.0);
            (
                false,
                tr!(
                    es: "cad2bambu necesita Windows 10 u 11 de 64 bits con procesador Intel o AMD, y esta PC tiene {}. Quedan {free_gib:.2} GB libres.",
                    en: "cad2bambu needs 64-bit Windows 10 or 11 with an Intel or AMD processor, and this PC has {}. There are {free_gib:.2} GB free.",
                    os.description,
                ),
            )
        }
        (true, Ok(free)) => {
            let free_gib = *free as f64 / (1024.0 * 1024.0 * 1024.0);
            (
                false,
                tr!(
                    es: "Quedan {free_gib:.2} GB libres en el disco de cad2bambu y hacen falta 2.50 GB.",
                    en: "There are {free_gib:.2} GB free on the disk of cad2bambu and 2.50 GB are needed.",
                ),
            )
        }
        (_, Err(err)) => (
            false,
            with_technical_detail(
                &tr!(
                    es: "No se pudo comprobar el espacio libre del disco.",
                    en: "The free disk space could not be checked.",
                ),
                &format!("{}: {err}", target_dir.display()),
            ),
        ),
    };

    CheckItem {
        id: "system_disk".into(),
        title: tr!(
            es: "Windows 10 u 11 de 64 bits y al menos 2.5 GB libres",
            en: "64-bit Windows 10 or 11 and at least 2.5 GB free",
        ),
        passed,
        detail,
        official_url: Some("https://support.microsoft.com/windows".into()),
        manual_steps: vec![
            tr!(
                es: "Usa una PC con Windows 10 u 11 de 64 bits.",
                en: "Use a PC with 64-bit Windows 10 or 11.",
            ),
            tr!(
                es: "Deja al menos 2.5 GB libres en el disco donde está cad2bambu.",
                en: "Leave at least 2.5 GB free on the disk where cad2bambu is.",
            ),
            tr!(
                es: "Para hacer sitio, abre Configuración > Sistema > Almacenamiento y borra los archivos temporales.",
                en: "To make room, open Settings > System > Storage and delete the temporary files.",
            ),
            tr!(
                es: "Después, abre cad2bambu desde el menú Inicio y mira Estado.",
                en: "Then open cad2bambu from the Start menu and look at Status.",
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
    let missing: Vec<&str> = VC_LIBRARIES
        .into_iter()
        .filter(|dll| !probe.file_exists(&sys32.join(dll)))
        .collect();
    let passed = missing.is_empty();
    let detail = if passed {
        tr!(
            es: "Windows tiene las {} bibliotecas que necesita Bambu Studio.",
            en: "Windows has the {} libraries that Bambu Studio needs.",
            VC_LIBRARIES.len(),
        )
    } else {
        tr!(
            es: "Bambu Studio no puede abrir: a Windows le faltan bibliotecas de Visual C++: {}.",
            en: "Bambu Studio cannot open: Windows is missing Visual C++ libraries: {}.",
            missing.join(", "),
        )
    };

    CheckItem {
        id: "vcredist_x64".into(),
        title: "Microsoft Visual C++ Redistributable x64".into(),
        passed,
        detail,
        official_url: Some("https://aka.ms/vs/17/release/vc_redist.x64.exe".into()),
        manual_steps: vec![
            repair_and_accept(),
            tr!(
                es: "Si prefieres hacerlo tú, descarga el instalador oficial x64 desde https://aka.ms/vs/17/release/vc_redist.x64.exe y ábrelo.",
                en: "If you prefer to do it yourself, download the official x64 installer from https://aka.ms/vs/17/release/vc_redist.x64.exe and open it.",
            ),
            tr!(
                es: "Si lo hiciste a mano, abre cad2bambu desde el menú Inicio y mira Estado.",
                en: "If you did it by hand, open cad2bambu from the Start menu and look at Status.",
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
        tr!(es: "Instaladas: {}.", en: "Installed: {}.", names.join(", "))
    } else if selected_clients.is_empty() {
        tr!(
            es: "No se encontró ninguna app de IA compatible (Claude, ChatGPT, Codex o Antigravity).",
            en: "No compatible AI app was found (Claude, ChatGPT, Codex or Antigravity).",
        )
    } else {
        let names: Vec<&str> = missing_selected
            .iter()
            .map(|k| client_install_spec(k).display_name)
            .collect();
        tr!(
            es: "Falta instalar las apps de IA que elegiste: {}.",
            en: "These AI apps that you chose are not installed: {}.",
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
        manual_steps.push(install_from_website(&spec));
    }
    manual_steps.push(tr!(
        es: "Abre la app e inicia sesión con tu cuenta.",
        en: "Open the app. Sign in with your account.",
    ));
    manual_steps.push(connect_from_window());
    manual_steps.push(
        tr!(
            es: "Cierra la app por completo, también en la bandeja junto al reloj, y vuelve a abrirla para que vea cad2bambu.",
            en: "Close the app completely, also in the system tray next to the clock, and open it again so that it sees cad2bambu.",
        ),
    );

    let item = CheckItem {
        id: "agent_clients".into(),
        title: tr!(
            es: "App de IA instalada (Claude, ChatGPT, Codex o Antigravity)",
            en: "AI app installed (Claude, ChatGPT, Codex or Antigravity)",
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
    let overridden = override_path(probe, "CAD2BAMBU_BAMBU_EXE");
    let found_exe = match &overridden {
        Some(exe) => probe.file_exists(exe).then(|| exe.clone()),
        None => bambu_studio_candidates(probe)
            .into_iter()
            .find(|exe| probe.file_exists(exe)),
    };
    let profiles_dir = override_path(probe, "CAD2BAMBU_BAMBU_PROFILES_DIR").or_else(|| {
        let dir = found_exe.as_ref()?.parent()?;
        Some(dir.join("resources").join("profiles").join("BBL"))
    });
    let profiles = profiles_dir.map(|dir| probe.prepare_p2s_profiles(&dir));

    let (passed, detail) = match (&found_exe, &overridden, profiles) {
        (Some(exe), _, Some(Ok(()))) => (true, describe_bambu_studio(probe, exe)),
        (Some(exe), _, problem) => (
            false,
            with_technical_detail(
                &tr!(
                    es: "Bambu Studio está instalado, pero sus perfiles de la P2S no se pueden preparar.",
                    en: "Bambu Studio is installed, but its P2S profiles cannot be prepared.",
                ),
                &format!(
                    "{}: {}",
                    exe.display(),
                    problem.and_then(Result::err).unwrap_or_default()
                ),
            ),
        ),
        (None, Some(exe), _) => (
            false,
            tr!(
                es: "CAD2BAMBU_BAMBU_EXE apunta a una ruta inexistente ({}).",
                en: "CAD2BAMBU_BAMBU_EXE points to a path that does not exist ({}).",
                exe.display(),
            ),
        ),
        (None, None, _) => (
            false,
            tr!(es: "No se encontró Bambu Studio.", en: "Bambu Studio was not found."),
        ),
    };

    let item = CheckItem {
        id: "bambu_studio_p2s".into(),
        title: tr!(
            es: "Bambu Studio con los perfiles de la P2S",
            en: "Bambu Studio with the P2S profiles",
        ),
        passed,
        detail,
        official_url: Some("https://bambulab.com/en/download/studio".into()),
        manual_steps: bambu_steps(probe),
        auto_install_cmd: overridden
            .is_none()
            .then(|| winget_install!("Bambulab.Bambustudio").into()),
    };

    (item, found_exe)
}

fn bambu_steps(probe: &dyn SystemProbe) -> Vec<String> {
    let overrides: Vec<&str> = ["CAD2BAMBU_BAMBU_EXE", "CAD2BAMBU_BAMBU_PROFILES_DIR"]
        .into_iter()
        .filter(|variable| override_path(probe, variable).is_some())
        .collect();
    let mut steps = Vec::new();
    if !overrides.is_empty() {
        steps.push(tr!(
            es: "Corrige la ruta de {} o elimina esa variable.",
            en: "Fix the path in {} or remove that variable.",
            overrides.join(", "),
        ));
    }
    // Con una ubicación puesta a mano, `setup` no instala nada.
    let installable = override_path(probe, "CAD2BAMBU_BAMBU_EXE").is_none();
    if installable {
        steps.push(repair_and_accept());
    }
    steps.extend([
        tr!(
            es: "Si prefieres hacerlo tú, descarga Bambu Studio estable (NO Bambu Connect beta) desde https://bambulab.com/en/download/studio.",
            en: "If you prefer to do it yourself, download the stable Bambu Studio (NOT the Bambu Connect beta) from https://bambulab.com/en/download/studio.",
        ),
        tr!(
            es: "Si ya lo tenías, ábrelo y actualízalo.",
            en: "If you already had it, open it and update it.",
        ),
    ]);
    if !installable {
        steps.push(repair_from_window());
    }
    steps
}

/// Otra versión sirve si sus perfiles se preparan bien: se avisa y no se pide cambiarla.
fn describe_bambu_studio(probe: &dyn SystemProbe, exe: &Path) -> String {
    match probe.file_version(exe) {
        Ok(version) if version == BAMBU_STUDIO_VERSION => tr!(
            es: "Bambu Studio {version} está instalado y sus perfiles se pueden preparar.",
            en: "Bambu Studio {version} is installed and its profiles can be prepared.",
        ),
        Ok(version) => tr!(
            es: "Bambu Studio {version} está instalado y sus perfiles se pueden preparar. Aviso: cad2bambu se probó con la {BAMBU_STUDIO_VERSION}; revisa el resultado en Bambu Studio antes de imprimir.",
            en: "Bambu Studio {version} is installed and its profiles can be prepared. Notice: cad2bambu was tested with {BAMBU_STUDIO_VERSION}; check the result in Bambu Studio before printing.",
        ),
        Err(why) => with_technical_detail(
            &tr!(
                es: "Bambu Studio está instalado y sus perfiles se pueden preparar. Aviso: no se pudo leer su versión.",
                en: "Bambu Studio is installed and its profiles can be prepared. Notice: its version could not be read.",
            ),
            &why,
        ),
    }
}

/// La ventana repite la revisión y arregla lo que falte con un botón.
pub(crate) fn repair_from_window() -> String {
    tr!(
        es: "Abre cad2bambu desde el menú Inicio y pulsa «Reparar» en Estado.",
        en: "Open cad2bambu from the Start menu and press \"Repair\" under Status.",
    )
}

fn repair_and_accept() -> String {
    tr!(
        es: "Abre cad2bambu desde el menú Inicio, pulsa «Reparar» en Estado y acepta cuando la ventana negra te pregunte: se instala solo. Hace falta internet.",
        en: "Open cad2bambu from the Start menu, press \"Repair\" under Status and accept when the black window asks you: it installs by itself. It needs the internet.",
    )
}

pub(crate) fn connect_from_window() -> String {
    tr!(
        es: "Abre cad2bambu desde el menú Inicio y pulsa «Conectar» en Conexiones.",
        en: "Open cad2bambu from the Start menu and press \"Connect\" under Connections.",
    )
}

pub(crate) fn install_from_website(spec: &ClientInstallSpec) -> String {
    tr!(
        es: "Instala {} desde su web oficial: {}",
        en: "Install {} from its official website: {}",
        spec.display_name,
        spec.official_url,
    )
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
                es: "Bambu Studio no se ha abierto todavía en esta cuenta.",
                en: "Bambu Studio has not been opened in this account yet.",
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
                    es: "Bambu Studio lo da por terminado.",
                    en: "Bambu Studio marks it as finished.",
                ),
            ),
            Ok(false) => (
                false,
                tr!(
                    es: "Bambu Studio todavía no lo tiene terminado.",
                    en: "Bambu Studio has not finished it yet.",
                ),
            ),
            Err(err) => (
                false,
                with_technical_detail(
                    &tr!(
                        es: "No se pudo leer la configuración de Bambu Studio.",
                        en: "The settings of Bambu Studio could not be read.",
                    ),
                    &format!("{}: {err}", conf_path.display()),
                ),
            ),
        }
    };

    CheckItem {
        id: "bambu_firstguide".into(),
        title: tr!(
            es: "Asistente inicial de Bambu Studio terminado",
            en: "Bambu Studio setup wizard finished",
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
            repair_from_window(),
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
    let orca_issues = match &orca_exe {
        Ok(exe) => {
            let mut issues = orca_folder_issues(probe, exe);
            let version = probe.orca_version(exe);
            issues.extend(version_issue(
                "OrcaSlicer",
                ORCA_VERSION,
                version,
                |answer| answer == ORCA_VERSION,
            ));
            issues
        }
        Err(missing) => vec![format!("OrcaSlicer {ORCA_VERSION}: {missing}")],
    };
    let orca_ready = orca_issues.is_empty();
    packaged_issues.extend(orca_issues);

    // Un uv de otra versión podría instalar cad de otra forma: solo vale el del instalador.
    let uv_exe = base.join("bin").join("uv.exe");
    let uv_issue = if probe.file_exists(&uv_exe) {
        version_issue("uv", UV_VERSION, tool_answer(probe, &uv_exe), |answer| {
            answer.split_whitespace().take(2).eq(["uv", UV_VERSION])
        })
    } else {
        Some(tr!(
            es: "uv {UV_VERSION}: no está en la carpeta de cad2bambu",
            en: "uv {UV_VERSION}: it is not in the cad2bambu folder",
        ))
    };
    let uv_ready = uv_issue.is_none();
    packaged_issues.extend(uv_issue);

    let cad_exe = locate_tool(probe, "CAD2BAMBU_CAD_EXE", cad_tool::cad_exe(base));
    let cad_issue = match &cad_exe {
        Ok(exe) => version_issue(
            "cad",
            cad_tool::CAD_VERSION,
            tool_answer(probe, exe),
            ToolchainPaths::is_our_cad_version,
        ),
        Err(missing) => Some(format!("cad {}: {missing}", cad_tool::CAD_VERSION)),
    };
    let cad_ready = cad_issue.is_none();

    let mut issues = packaged_issues.clone();
    let mut repairs = Vec::new();
    if !packaged_issues.is_empty() {
        repairs.push(packaged_tools_repair(probe, &packaged_issues));
    }
    if let Some(issue) = cad_issue {
        repairs.push(cad_repair(probe, base, &uv_exe, uv_ready, &issue));
        issues.push(issue);
    }

    let passed = issues.is_empty();
    let item = CheckItem {
        id: "bundled_tools".into(),
        title: tr!(
            es: "Herramientas de cad2bambu (OrcaSlicer, uv y cad)",
            en: "cad2bambu tools (OrcaSlicer, uv and cad)",
        ),
        passed,
        detail: if passed {
            tr!(
                es: "Arrancan y responden con su versión: OrcaSlicer {ORCA_VERSION}, uv {UV_VERSION} y cad {}.",
                en: "They start and answer with their version: OrcaSlicer {ORCA_VERSION}, uv {UV_VERSION} and cad {}.",
                cad_tool::CAD_VERSION,
            )
        } else {
            tr!(
                es: "Hay que reponer:\n  {}",
                en: "These need to be replaced:\n  {}",
                one_per_line(&issues),
            )
        },
        official_url: repairs
            .first()
            .and_then(|repair| repair.official_url.clone()),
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
        orca_exe: orca_exe.ok().filter(|_| orca_ready),
        uv_exe: uv_ready.then_some(uv_exe),
        cad_exe: cad_exe.ok().filter(|_| cad_ready),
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
        None => Err(tr!(
            es: "no está en la carpeta de cad2bambu",
            en: "it is not in the cad2bambu folder",
        )),
    }
}

fn tool_answer(probe: &dyn SystemProbe, exe: &Path) -> Result<String, String> {
    let out = probe.run_command(&exe.to_string_lossy(), &["--version"])?;
    if out.success {
        return Ok(out.stdout.trim().to_string());
    }
    Err(tr!(
        es: "{} terminó con {}. {}",
        en: "{} ended with {}. {}",
        exe.display(),
        describe_exit(out.status_code),
        out.stderr.trim(),
    )
    .trim_end()
    .into())
}

fn version_issue(
    name: &str,
    wanted: &str,
    answer: Result<String, String>,
    is_wanted: impl FnOnce(&str) -> bool,
) -> Option<String> {
    match answer {
        Ok(answer) if is_wanted(&answer) => None,
        Ok(answer) => Some(tr!(
            es: "{name}: se necesita la versión {wanted} y responde «{answer}»",
            en: "{name}: version {wanted} is needed and it answers \"{answer}\"",
        )),
        Err(why) => Some(with_technical_detail(
            &tr!(
                es: "{name} {wanted}: no arranca o está dañado.",
                en: "{name} {wanted}: it does not start or it is damaged.",
            ),
            &why,
        )),
    }
}

/// Un problema por línea: cada uno puede traer debajo su detalle técnico.
fn one_per_line(issues: &[String]) -> String {
    let indented = issues.iter().map(|issue| issue.replace('\n', "\n  "));
    indented.collect::<Vec<_>>().join("\n  ")
}

fn orca_folder_issues(probe: &dyn SystemProbe, exe: &Path) -> Vec<String> {
    let Some(root) = exe.parent() else {
        return Vec::new();
    };
    let mut issues = Vec::new();
    if !probe.file_exists(&root.join("vcruntime140.dll")) {
        issues.push(tr!(
            es: "falta vcruntime140.dll en la carpeta de OrcaSlicer",
            en: "vcruntime140.dll is missing from the OrcaSlicer folder",
        ));
    }
    let license_path = root.join("LICENSE.txt");
    match probe.read_to_string(&license_path) {
        Ok(text) => {
            let upper = text.to_ascii_uppercase();
            if !upper.contains("AGPL") && !upper.contains("GNU AFFERO GENERAL PUBLIC LICENSE") {
                issues.push(tr!(
                    es: "LICENSE.txt de OrcaSlicer no contiene la licencia GNU AGPLv3 esperada",
                    en: "The LICENSE.txt of OrcaSlicer does not contain the expected GNU AGPLv3 license",
                ));
            }
        }
        Err(_) => issues.push(tr!(
            es: "falta LICENSE.txt (GNU AGPLv3) en la carpeta de OrcaSlicer",
            en: "LICENSE.txt (GNU AGPLv3) is missing from the OrcaSlicer folder",
        )),
    }
    issues
}

fn packaged_tools_repair(probe: &dyn SystemProbe, issues: &[String]) -> CheckItem {
    let mut manual_steps = vec![tr!(
        es: "Vuelve a ejecutar el instalador de cad2bambu: repone OrcaSlicer y uv en su carpeta.",
        en: "Run the cad2bambu installer again: it puts OrcaSlicer and uv back in their folder.",
    )];
    if override_path(probe, "CAD2BAMBU_ORCA_EXE").is_some() {
        manual_steps.push(tr!(
            es: "Corrige la ruta de CAD2BAMBU_ORCA_EXE o elimina esa variable.",
            en: "Fix the path in CAD2BAMBU_ORCA_EXE or remove that variable.",
        ));
    }
    CheckItem {
        id: "packaged_tools".into(),
        title: tr!(
            es: "OrcaSlicer 2.5.5 y uv 0.14.0 incluidos en el instalador",
            en: "OrcaSlicer 2.5.5 and uv 0.14.0, included in the installer",
        ),
        passed: false,
        detail: one_per_line(issues),
        official_url: Some("https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5".into()),
        manual_steps,
        auto_install_cmd: None,
    }
}

fn cad_repair(
    probe: &dyn SystemProbe,
    base: &Path,
    uv: &Path,
    uv_ready: bool,
    issue: &str,
) -> CheckItem {
    let overridden = override_path(probe, "CAD2BAMBU_CAD_EXE").is_some();
    let mut manual_steps = vec![repair_from_window()];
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
                es: "Primero vuelve a ejecutar el instalador de cad2bambu: falta una pieza que trae él.",
                en: "First run the cad2bambu installer again: a part that it brings is missing.",
            ),
        );
    }
    CheckItem {
        id: cad_tool::CAD_STEP_ID.into(),
        title: tr!(
            es: "cad {}, el programa que crea las piezas",
            en: "cad {}, the program that creates the parts",
            cad_tool::CAD_VERSION,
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
    let mut run = |program: &str, args: &[&str], shown: String, remedy: String| {
        let why = match probe.run_command(program, args) {
            Ok(out) if out.success => {
                executed.push(shown);
                return Ok(());
            }
            Ok(out) => format!("{}. {}", describe_exit(out.status_code), out.stderr.trim()),
            Err(why) => why,
        };
        let raw = tr!(es: "Falló «{shown}»: {why}", en: "\"{shown}\" failed: {why}");
        Err(CoreError::new(
            ErrorCode::ProcessFailed,
            with_technical_detail(
                &tr!(
                    es: "No se pudo cambiar ese ajuste de cad.",
                    en: "That cad setting could not be changed.",
                ),
                &raw,
            ),
            remedy,
        ))
    };

    for args in [&["telemetry", "off"][..], &["update", "auto", "off"][..]] {
        let shown = format!("{cad_str} {}", args.join(" "));
        let remedy = tr!(
            es: "Repite la configuración como se indica abajo.",
            en: "Repeat the setup as shown below.",
        );
        run(&cad_str, args, shown, remedy)?;
    }

    let env_pairs = [
        ("CAD_TELEMETRY", "0"),
        ("CAD_UPDATE_CHECK", "0"),
        ("DO_NOT_TRACK", "1"),
    ];
    for (key, val) in env_pairs {
        // La persona puede usar otro cad con su propio valor. El nuestro recibe el suyo al arrancar.
        let script = format!(
            "if ($null -eq [Environment]::GetEnvironmentVariable('{key}', 'User')) {{ \
             [Environment]::SetEnvironmentVariable('{key}', '{val}', 'User') }}"
        );
        let args = utf8_powershell_args(&script);
        let args = args.each_ref().map(String::as_str);
        let remedy = tr!(
            es: "Agrega {key} con el valor {val} en las variables de entorno de tu cuenta de Windows.",
            en: "Add {key} with the value {val} to the environment variables of your Windows account.",
        );
        run("powershell", &args, format!("{key}={val}"), remedy)?;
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
    fn versions_are_read_from_the_programs_themselves() {
        let probe = WindowsSystemProbe::new();
        let windows = std::env::var("SystemRoot").unwrap();
        let cmd = Path::new(&windows).join("System32").join("cmd.exe");
        let version = probe.file_version(&cmd).unwrap();
        assert!(version.starts_with("10."), "{version}");

        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Íñigo O'Neil");
        std::fs::create_dir(&folder).unwrap();
        let plain = folder.join("sin versión.exe");
        std::fs::write(&plain, "x").unwrap();
        assert!(probe.file_version(&plain).is_err());

        // OrcaSlicer escribe su registro en la carpeta desde la que se lanza.
        let orca = folder.join("orca.cmd");
        let log = "[2026-12-29] cli mode, Current OrcaSlicer Version 2.5.5";
        std::fs::write(&orca, format!("@echo {log}> 00000.log\r\n")).unwrap();
        assert_eq!(probe.orca_version(&orca).as_deref(), Ok("2.5.5"));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 2);
        std::fs::write(&orca, "@exit /b 9\r\n").unwrap();
        let err = probe.orca_version(&orca).unwrap_err();
        assert!(err.contains('9'), "{err}");
    }

    /// Un programa de ventana que hace lo que OrcaSlicer con la consola de quien lo lanza, y anota en
    /// cuál acabó.
    const ORCA_DOUBLE: &str = r#"
        using System;
        using System.IO;
        using System.Runtime.InteropServices;
        static class Orca {
            [DllImport("kernel32")] static extern bool AttachConsole(int pid);
            [DllImport("kernel32")] static extern uint GetConsoleProcessList(uint[] ids, uint count);
            static void Main() {
                var seen = AttachConsole(-1).ToString();
                var ids = new uint[16];
                var count = GetConsoleProcessList(ids, 16);
                for (var i = 0; i < count; i++) seen += " " + ids[i];
                File.WriteAllText(Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "consola.txt"), seen);
                System.Threading.Thread.Sleep(1000);
                File.WriteAllText("00000.log", "Current OrcaSlicer Version 2.5.5");
            }
        }"#;

    #[test]
    #[cfg(windows)]
    fn orca_never_gets_our_console_to_write_its_help_in() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Íñigo O'Neil & %TEMP%");
        std::fs::create_dir(&folder).unwrap();
        let orca = folder.join("orca slicer.exe");
        let build = "Add-Type -TypeDefinition $env:DOUBLE_CODE -OutputAssembly $env:DOUBLE_EXE \
                     -OutputType WindowsApplication";
        let built = std::process::Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", build])
            .env("DOUBLE_CODE", ORCA_DOUBLE)
            .env("DOUBLE_EXE", &orca)
            .output()
            .unwrap();
        let why = String::from_utf8_lossy(&built.stderr);
        assert!(orca.is_file(), "{why}");

        let version = WindowsSystemProbe::new().orca_version(&orca);
        assert_eq!(version.as_deref(), Ok("2.5.5"));
        let seen = std::fs::read_to_string(folder.join("consola.txt")).unwrap();
        let mut seen = seen.split(' ');
        assert_eq!(seen.next(), Some("True"), "se quedó sin consola propia");
        let ours = std::process::id().to_string();
        assert!(!seen.any(|id| id == ours), "entró en nuestra consola");
    }

    #[test]
    fn p2s_profiles_are_prepared_for_real() {
        let probe = WindowsSystemProbe::new();
        let temp = tempfile::tempdir().unwrap();
        let spec = PrinterSpec::bambu_p2s_default();
        let profiles = [
            ("machine", &spec.machine_profile_name),
            ("process", &spec.process_profile_name),
            ("filament", &spec.filament_profile_name),
        ];
        for (folder, name) in profiles {
            let folder = temp.path().join(folder);
            std::fs::create_dir(&folder).unwrap();
            let profile = format!("{{\"name\": \"{name}\", \"inherits\": \"base\"}}");
            std::fs::write(folder.join(format!("{name}.json")), profile).unwrap();
        }
        let err = probe.prepare_p2s_profiles(temp.path()).unwrap_err();
        assert!(err.contains("base"), "{err}");
        for (folder, _) in profiles {
            let base = temp.path().join(folder).join("base.json");
            std::fs::write(base, "{\"name\": \"base\"}").unwrap();
        }
        assert_eq!(probe.prepare_p2s_profiles(temp.path()), Ok(()));
    }

    #[test]
    fn the_saved_windows_path_is_readable() {
        assert!(find_executable(None, persisted_path, "cmd.exe").is_some());
    }
}
