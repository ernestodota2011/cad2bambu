use std::path::Path;

use cad2bambu_core::{CoreError, ErrorCode, tr};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::mcp_config::{
    McpRegistrationReport, McpRemovalReport, McpTargetPaths, is_same_executable,
    register_mcp_for_clients, remove_entries,
};
use crate::preflight::{SystemProbe, client_install_spec, detect_agent_clients};
use crate::{AgentClientKind, skill};

/// Las apps de una misma empresa, que comparten configuración y skill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AppFamily {
    Claude,
    OpenAi,
    Antigravity,
}

impl AppFamily {
    pub const ALL: [Self; 3] = [Self::Claude, Self::OpenAi, Self::Antigravity];

    pub fn clients(self) -> [AgentClientKind; 2] {
        match self {
            Self::Claude => [AgentClientKind::ClaudeDesktop, AgentClientKind::ClaudeCli],
            Self::OpenAi => [AgentClientKind::OpenAiDesktop, AgentClientKind::CodexCli],
            Self::Antigravity => [AgentClientKind::AntigravityDesktop, AgentClientKind::AgyCli],
        }
    }

    fn installed(self, detected: &[AgentClientKind]) -> Vec<AgentClientKind> {
        let clients = self.clients().into_iter();
        clients.filter(|client| detected.contains(client)).collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionState {
    Connected,
    Broken,
    NotConnected,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConnection {
    pub family: AppFamily,
    pub installed: bool,
    pub state: ConnectionState,
    /// Por qué está rota, para mostrárselo a la persona.
    pub detail: Option<String>,
}

/// Cómo está la conexión de cada familia, en el orden de [`AppFamily::ALL`]. Solo lee.
pub fn app_connections(
    probe: &dyn SystemProbe,
    cad2bambu_exe: &Path,
) -> Result<Vec<AppConnection>, CoreError> {
    let targets = McpTargetPaths::from_probe(probe)?;
    let detected = detect_agent_clients(probe);
    let connection = |family| connection_of(&targets, &detected, family, cad2bambu_exe);
    Ok(AppFamily::ALL.map(connection).into())
}

/// Conecta las apps instaladas de la familia y repara las que estaban mal conectadas.
pub fn connect_app(
    probe: &dyn SystemProbe,
    family: AppFamily,
    cad2bambu_exe: &Path,
) -> Result<McpRegistrationReport, CoreError> {
    let installed = family.installed(&detect_agent_clients(probe));
    if installed.is_empty() {
        return Err(not_installed(family));
    }
    let targets = McpTargetPaths::from_probe(probe)?;
    Ok(register_mcp_for_clients(
        &targets,
        &installed,
        cad2bambu_exe,
    ))
}

/// Quita la conexión de la familia aunque sus apps ya no estén instaladas. Lo que apunta a otra
/// copia se queda y sale en `problems`; la skill también, mientras alguna app conectada la use.
pub fn disconnect_app(
    probe: &dyn SystemProbe,
    family: AppFamily,
    cad2bambu_exe: &Path,
) -> Result<McpRemovalReport, CoreError> {
    let targets = McpTargetPaths::from_probe(probe)?;
    let files = files_of(&targets, &family.clients());
    let mut report = remove_entries(&targets, files.iter().copied(), cad2bambu_exe);
    for path in files {
        // Un archivo que no se puede leer ya está en `problems`.
        if let Ok(Some(command)) = targets.command_in(path)
            && !is_same_executable(Some(&command), cad2bambu_exe)
        {
            report.problems.push(not_ours(path));
        }
    }

    let detected = detect_agent_clients(probe);
    let still_connected: Vec<AgentClientKind> = AppFamily::ALL
        .into_iter()
        .filter(|family| {
            let connection = connection_of(&targets, &detected, *family, cad2bambu_exe);
            connection.state != ConnectionState::NotConnected
        })
        .flat_map(AppFamily::clients)
        .collect();
    report.add_skills(skill::remove(
        &targets.user_home,
        &family.clients(),
        &still_connected,
    ));
    Ok(report)
}

/// El JSON con la conexión, para pegarlo en la configuración de otra app.
pub fn connection_data(cad2bambu_exe: &Path) -> String {
    let command = cad2bambu_exe.to_string_lossy();
    let data = json!({"mcpServers": {"cad2bambu": {"command": command, "args": ["mcp"]}}});
    format!("{data:#}")
}

fn connection_of(
    targets: &McpTargetPaths,
    detected: &[AgentClientKind],
    family: AppFamily,
    cad2bambu_exe: &Path,
) -> AppConnection {
    let installed = family.installed(detected);
    // Sin apps instaladas todavía puede quedar una entrada: no se detectan todas las formas de
    // instalarlas, y la persona debe poder verla y quitarla.
    let files = if installed.is_empty() {
        files_of(targets, &family.clients())
    } else {
        files_of(targets, &installed)
    };

    let (mut has_entry, mut missing, mut problems) = (false, Vec::new(), Vec::new());
    for path in files {
        let shown = path.display();
        match targets.command_in(path) {
            Ok(None) => missing.push(tr!(
                es: "Falta la conexión en {shown}, que también usan tus apps.",
                en: "The connection is missing in {shown}, which your apps also use.",
            )),
            Ok(Some(command)) => {
                has_entry = true;
                if !Path::new(&command).is_file() {
                    problems.push(tr!(
                        es: "La conexión de {shown} lleva a un programa que no se encuentra en esta PC.",
                        en: "The connection in {shown} leads to a program that cannot be found on this PC.",
                    ));
                } else if !is_same_executable(Some(&command), cad2bambu_exe) {
                    problems.push(tr!(
                        es: "La conexión de {shown} lleva a otra copia de cad2bambu, no a esta.",
                        en: "The connection in {shown} leads to another copy of cad2bambu, not to this one.",
                    ));
                }
            }
            Err(why) => problems.push(tr!(
                es: "No se puede leer o entender {shown}, así que no se sabe si la conexión funciona: {why}.",
                en: "{shown} cannot be read or understood, so there is no way to know if the connection works: {why}.",
            )),
        }
    }
    if has_entry && !installed.is_empty() {
        problems.append(&mut missing);
    }

    let state = match (problems.is_empty(), has_entry) {
        (false, _) => ConnectionState::Broken,
        (true, true) => ConnectionState::Connected,
        (true, false) => ConnectionState::NotConnected,
    };
    AppConnection {
        family,
        installed: !installed.is_empty(),
        state,
        detail: (!problems.is_empty()).then(|| problems.join(" ")),
    }
}

/// Los archivos donde `clients` leen sus servidores MCP, sin repetir los que comparten.
fn files_of<'a>(targets: &'a McpTargetPaths, clients: &[AgentClientKind]) -> Vec<&'a Path> {
    let mut files = Vec::new();
    for (path, _) in clients.iter().flat_map(|client| targets.files_of(client)) {
        if !files.contains(&path) {
            files.push(path);
        }
    }
    files
}

fn not_installed(family: AppFamily) -> CoreError {
    let [app, cli] = family.clients().map(|client| client_install_spec(&client));
    let (app_name, cli_name, url) = (app.display_name, cli.display_name, app.official_url);
    CoreError::new(
        ErrorCode::ToolNotFound,
        tr!(
            es: "No se encontró {app_name} ni {cli_name} en esta PC, así que no hay nada que conectar.",
            en: "{app_name} and {cli_name} were not found on this PC, so there is nothing to connect.",
        ),
        tr!(
            es: "Instala la app desde {url}, ábrela una vez y vuelve a conectarla.",
            en: "Install the app from {url}, open it once and connect it again.",
        ),
    )
}

fn not_ours(path: &Path) -> CoreError {
    let shown = path.display();
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(
            es: "La conexión de {shown} no lleva a esta copia de cad2bambu, así que no se quitó.",
            en: "The connection in {shown} does not lead to this copy of cad2bambu, so it was not removed.",
        ),
        tr!(
            es: "Si ya no la necesitas, conecta la app con esta copia y vuelve a desconectarla, o borra la entrada 'cad2bambu' de ese archivo.",
            en: "If you no longer need it, connect the app to this copy and disconnect it again, or delete the 'cad2bambu' entry from that file.",
        ),
    )
}
