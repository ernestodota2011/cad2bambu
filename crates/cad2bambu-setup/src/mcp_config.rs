use cad2bambu_core::tr;
use std::collections::HashMap;
use std::fs;
use std::io::Write;
use std::ops::Range;
use std::path::{Path, PathBuf};

use cad2bambu_core::{CoreError, ErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use tempfile::NamedTempFile;
use toml_edit::{
    Array, Document, InlineTable, Item, Table, TableLike, TomlError, Value as TomlValue,
};

use crate::preflight::{SystemProbe, client_install_spec, connect_from_window};
use crate::skill::{self, SkillChanges};
use crate::{AgentClientKind, CheckItem};

const SERVER_NAME: &str = "cad2bambu";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpTargetPaths {
    /// Perfil de la persona, donde cada app tiene su carpeta de skills.
    pub user_home: PathBuf,
    pub claude_json: PathBuf,
    pub claude_desktop_roaming_config: PathBuf,
    pub claude_msix_configs: Vec<PathBuf>,
    pub codex_config_toml: PathBuf,
    pub antigravity_mcp_json: PathBuf,
}

impl McpTargetPaths {
    pub fn from_probe(probe: &dyn SystemProbe) -> Result<Self, CoreError> {
        let userprofile = probe.env_var("USERPROFILE").filter(|home| !home.is_empty());
        let userprofile = userprofile.map(PathBuf::from).ok_or_else(|| {
            CoreError::new(
                ErrorCode::ConfigError,
                tr!(
                    es: "Windows no dice cuál es tu carpeta de usuario (falta USERPROFILE), y sin ella no se sabe dónde guardan su configuración tus apps de IA.",
                    en: "Windows does not say which your user folder is (USERPROFILE is missing), and without it there is no way to know where your AI apps keep their settings.",
                ),
                tr!(
                    es: "Cierra la sesión de Windows, vuelve a entrar y abre cad2bambu otra vez.",
                    en: "Sign out of Windows, sign in again and open cad2bambu again.",
                ),
            )
        })?;
        let appdata = probe
            .env_var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| userprofile.join("AppData").join("Roaming"));
        let local_appdata = probe
            .env_var("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| userprofile.join("AppData").join("Local"));

        let claude_msix_configs = probe
            .glob_matching_dirs(&local_appdata.join("Packages"), "Claude_")
            .into_iter()
            .map(|pkg_dir| {
                pkg_dir
                    .join("LocalCache")
                    .join("Roaming")
                    .join("Claude")
                    .join("claude_desktop_config.json")
            })
            .collect();

        Ok(Self {
            claude_json: userprofile.join(".claude.json"),
            claude_desktop_roaming_config: appdata
                .join("Claude")
                .join("claude_desktop_config.json"),
            claude_msix_configs,
            codex_config_toml: userprofile.join(".codex").join("config.toml"),
            antigravity_mcp_json: userprofile
                .join(".gemini")
                .join("config")
                .join("mcp_config.json"),
            user_home: userprofile,
        })
    }

    /// Los archivos donde `client` lee sus servidores MCP y cómo se escribe la entrada en cada uno.
    pub(crate) fn files_of(&self, client: &AgentClientKind) -> Vec<(&Path, EntryWriter)> {
        let claude_code = (&*self.claude_json, with_claude_code_entry as EntryWriter);
        match client {
            AgentClientKind::ClaudeDesktop => {
                let desktop = std::iter::once(&self.claude_desktop_roaming_config)
                    .chain(&self.claude_msix_configs)
                    .map(|path| (&**path, with_json_entry as EntryWriter));
                std::iter::once(claude_code).chain(desktop).collect()
            }
            AgentClientKind::ClaudeCli => vec![claude_code],
            AgentClientKind::OpenAiDesktop | AgentClientKind::CodexCli => {
                vec![(&self.codex_config_toml, with_toml_entry)]
            }
            AgentClientKind::AntigravityDesktop | AgentClientKind::AgyCli => {
                vec![(&self.antigravity_mcp_json, with_antigravity_entry)]
            }
        }
    }

    /// El programa al que apunta la entrada de `path`, vacío si no dice ninguno, o `None` si no
    /// hay entrada.
    pub(crate) fn command_in(&self, path: &Path) -> Result<Option<String>, String> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let (_, body) = split_bom(&raw);
        if path == self.codex_config_toml {
            command_in_toml(body)
        } else {
            command_in_json(body)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct McpRegistrationReport {
    pub updated_files: Vec<PathBuf>,
    /// Los archivos que no se pudieron cambiar. Las apps que los usan siguen sin el servidor.
    pub problems: Vec<CoreError>,
    pub skill_folders: Vec<PathBuf>,
    /// Carpetas de skills que se dejaron como estaban. El servidor MCP funciona sin la skill.
    pub skill_problems: Vec<CoreError>,
}

pub fn antigravity_cli_add_args(cad2bambu_exe: &Path) -> Vec<String> {
    vec![
        "mcp".into(),
        "add".into(),
        "-t".into(),
        "stdio".into(),
        "cad2bambu".into(),
        "--".into(),
        cad2bambu_exe.to_string_lossy().into_owned(),
        "mcp".into(),
    ]
}

pub fn atomic_write_text(path: &Path, contents: &str) -> Result<(), CoreError> {
    let saved = prepare_text(path, contents).and_then(|temp| Ok(temp.persist(path)?));
    saved.map(drop).map_err(|e| not_saved(path, &e))
}

/// Deja el texto en un archivo temporal junto a `path`, listo para ocupar su lugar.
fn prepare_text(path: &Path, contents: &str) -> std::io::Result<NamedTempFile> {
    let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(contents.as_bytes())?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn not_saved(path: &Path, error: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(es: "No se pudo guardar {}: {error}", en: "Could not save {}: {error}", path.display()),
        tr!(
            es: "Cierra la app que lo usa, comprueba que puedes escribir en esa carpeta y que queda espacio en el disco, y vuelve a intentarlo.",
            en: "Close the app that uses it, check that you can write to that folder and that the disk has free space, and try again.",
        ),
    )
}

/// Cuántas veces se vuelve a empezar si la app guarda su archivo mientras se prepara el cambio.
const EDIT_ATTEMPTS: usize = 5;

/// Cambia la configuración de una app con lo que devuelva `edit`, o la deja igual si es `None`.
/// Los motivos de `edit` y los de lectura llegan a la persona a través de `problem`.
fn edit_file(
    path: &Path,
    edit: &dyn Fn(&str) -> Result<Option<String>, String>,
    problem: fn(&Path, &str) -> CoreError,
) -> Result<bool, CoreError> {
    let file = &real_file(path).map_err(|why| problem(path, &why))?;
    let read = || match fs::read_to_string(file) {
        Ok(raw) => Ok(Some(raw)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(problem(path, &e.to_string())),
    };
    for _ in 0..EDIT_ATTEMPTS {
        let raw = read()?;
        let (bom, body) = split_bom(raw.as_deref().unwrap_or_default());
        let Some(text) = edit(body).map_err(|why| problem(path, &why))? else {
            return Ok(false);
        };
        let temp = prepare_text(file, &format!("{bom}{text}")).map_err(|e| not_saved(path, &e))?;
        if read()? == raw {
            let saved = temp.persist(file).map_err(|e| not_saved(path, &e.error));
            return saved.map(|_| true);
        }
    }
    Err(problem(
        path,
        &tr!(
            es: "una app lo está guardando una y otra vez; ciérrala por completo antes de repetirlo",
            en: "an app keeps saving it; close that app completely before trying again",
        ),
    ))
}

/// Reemplazar un enlace simbólico lo convertiría en un archivo suelto, separado del que la persona
/// mantiene en otra carpeta: se cambia el archivo al que apunta.
fn real_file(path: &Path) -> Result<PathBuf, String> {
    if !path.is_symlink() {
        return Ok(path.to_path_buf());
    }
    fs::canonicalize(path).map_err(|e| {
        tr!(
            es: "es un enlace a un archivo que no se puede abrir ({e})",
            en: "it is a link to a file that cannot be opened ({e})",
        )
    })
}

pub fn merge_mcp_servers_json(path: &Path, cad2bambu_exe: &Path) -> Result<(), CoreError> {
    write_entry(path, cad2bambu_exe, with_json_entry)
}

pub fn merge_codex_toml(path: &Path, cad2bambu_exe: &Path) -> Result<(), CoreError> {
    write_entry(path, cad2bambu_exe, with_toml_entry)
}

/// Devuelve el texto con la entrada puesta al día y el resto byte a byte igual, por la misma razón
/// que [`EntryRemover`].
type EntryWriter = fn(&str, &Path) -> Result<String, String>;

fn write_entry(path: &Path, exe: &Path, writer: EntryWriter) -> Result<(), CoreError> {
    let edit = |body: &str| {
        // Repetirlo no cambia nada, pero vuelve a leer el resultado antes de tocar el archivo.
        let text = writer(body, exe).and_then(|text| writer(&text, exe))?;
        Ok((text != body).then_some(text))
    };
    edit_file(path, &edit, not_registered).map(drop)
}

fn not_registered(path: &Path, why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(
            es: "No se pudo registrar cad2bambu en {}, que quedó sin cambios: {why}",
            en: "Could not register cad2bambu in {}, which was left unchanged: {why}",
            path.display(),
        ),
        tr!(
            es: "Abre ese archivo, corrige lo que dice el motivo sin borrar lo demás y, en la ventana de cad2bambu, pulsa «Conectar» en Conexiones.",
            en: "Open that file, fix what the reason says without deleting the rest and, in the cad2bambu window, press \"Connect\" under Connections.",
        ),
    )
}

/// El Bloc de notas y PowerShell 5 guardan "UTF-8 con BOM", que los lectores de JSON y TOML rechazan.
fn split_bom(raw: &str) -> (&str, &str) {
    let body = raw.trim_start_matches('\u{feff}');
    raw.split_at(raw.len() - body.len())
}

fn line_break_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

/// La primera pieza (con descarga) o un disco lento tardan más que el límite de fábrica de las apps.
const TOOL_TIMEOUT_SECS: i64 = 3600;

/// Claude Code lo cuenta en milisegundos: https://code.claude.com/docs/en/mcp
fn with_claude_code_entry(text: &str, exe: &Path) -> Result<String, String> {
    with_limited_json_entry(text, exe, Some(("timeout", TOOL_TIMEOUT_SECS * 1000)))
}

/// En segundos: https://antigravity.google/docs/mcp
fn with_antigravity_entry(text: &str, exe: &Path) -> Result<String, String> {
    with_limited_json_entry(text, exe, Some(("timeoutSeconds", TOOL_TIMEOUT_SECS)))
}

fn with_json_entry(text: &str, exe: &Path) -> Result<String, String> {
    with_limited_json_entry(text, exe, None)
}

fn with_limited_json_entry(
    text: &str,
    exe: &Path,
    limit: Option<(&str, i64)>,
) -> Result<String, String> {
    let line_break = line_break_of(text);
    let outside = JsonLayout {
        member: line_break.into(),
        step: "  ".into(),
    };
    let entry = |current: Option<&str>, layout: &JsonLayout| {
        let current = current.filter(|raw| raw.starts_with('{')).unwrap_or("{}");
        let mut wanted = vec![
            ("command", json!(exe.to_string_lossy())),
            ("args", json!(["mcp"])),
        ];
        // El límite que haya puesto la persona se respeta.
        let limit = limit.filter(|(key, _)| {
            json_members(current).is_ok_and(|fields| !fields.contains_key(*key))
        });
        wanted.extend(limit.map(|(key, value)| (key, json!(value))));
        wanted
            .iter()
            .try_fold(current.to_string(), |entry, (key, wanted)| {
                set_json_member(&entry, key, layout, &|_, _| Ok(wanted.to_string()))
            })
    };
    let servers = |current: Option<&str>, layout: &JsonLayout| {
        set_json_member(current.unwrap_or("{}"), SERVER_NAME, layout, &entry).map_err(|_| {
            tr!(es: "'mcpServers' no es un objeto JSON", en: "'mcpServers' is not a JSON object")
        })
    };
    let root = text.trim();
    if root.is_empty() {
        let created = set_json_member("{}", "mcpServers", &outside, &servers)?;
        return Ok(created + line_break);
    }
    let merged = set_json_member(root, "mcpServers", &outside, &servers)?;
    let start = text.len() - text.trim_start().len();
    Ok(format!(
        "{}{merged}{}",
        &text[..start],
        &text[start + root.len()..]
    ))
}

/// Cómo están escritos los miembros de un objeto, para que uno nuevo siga el estilo del archivo.
struct JsonLayout {
    /// Salto de línea y sangría de cada miembro; vacío si van seguidos en una línea.
    member: String,
    step: String,
}

impl JsonLayout {
    fn inside(&self, object: &str) -> Self {
        let content = &object[1..object.len() - 1];
        let step = self.step.clone();
        if content.trim().is_empty() {
            let member = match self.member.as_str() {
                "" => String::new(),
                outer => format!("{outer}{step}"),
            };
            return Self { member, step };
        }
        let last_line = |blank: &str| blank.rfind('\n').map(|at| blank[at + 1..].to_string());
        let Some(indent) = last_line(&content[..content.len() - content.trim_start().len()]) else {
            return Self {
                member: String::new(),
                step,
            };
        };
        let closing = last_line(&content[content.trim_end().len()..]).unwrap_or_default();
        let own_step = indent
            .strip_prefix(&closing)
            .filter(|step| !step.is_empty());
        Self {
            member: format!("{}{indent}", line_break_of(content)),
            step: own_step.map_or(step, str::to_string),
        }
    }
}

type JsonValueWriter<'a> = &'a dyn Fn(Option<&str>, &JsonLayout) -> Result<String, String>;

/// Pone en `object` el miembro `key` con lo que devuelva `value`, que recibe el valor que ya había.
fn set_json_member(
    object: &str,
    key: &str,
    outside: &JsonLayout,
    value: JsonValueWriter,
) -> Result<String, String> {
    let members = json_members(object)?;
    let layout = outside.inside(object);
    let current = members.get(key).map(|raw| raw.get());
    let value = value(current, &layout)?;
    if let Some(current) = current {
        let (before, after) = around(object, current);
        return Ok(format!("{before}{value}{after}"));
    }
    let last = members
        .values()
        .map(|raw| raw.get())
        .max_by_key(|raw| raw.as_ptr().addr());
    let member = &layout.member;
    Ok(match last {
        Some(last) => {
            let (_, after) = around(object, last);
            let before = &object[..object.len() - after.len()];
            let separator = if member.is_empty() { " " } else { member };
            format!("{before},{separator}\"{key}\": {value}{after}")
        }
        None => format!("{{{member}\"{key}\": {value}{}}}", outside.member),
    })
}

/// Lo que hay antes y después de `part`, que es una porción del propio `text`.
fn around<'a>(text: &'a str, part: &str) -> (&'a str, &'a str) {
    let start = part.as_ptr().addr() - text.as_ptr().addr();
    (&text[..start], &text[start + part.len()..])
}

const CODEX_TOOL_TIMEOUT: &str = "tool_timeout_sec";

fn with_toml_entry(text: &str, exe: &Path) -> Result<String, String> {
    let doc = Document::parse(text).map_err(|e| toml_problem(text, &e))?;
    let line_break = line_break_of(text);
    let mut fields = vec![
        ("command", TomlValue::from(&*exe.to_string_lossy())),
        ("args", TomlValue::Array(Array::from_iter(["mcp"]))),
    ];
    let servers = doc.get("mcp_servers");
    let entry = servers.and_then(|servers| servers.get(SERVER_NAME));
    for (item, name) in [(servers, "mcp_servers"), (entry, "mcp_servers.cad2bambu")] {
        if item.is_some_and(|item| !item.is_table_like()) {
            return Err(
                tr!(es: "'{name}' no es una tabla TOML", en: "'{name}' is not a TOML table"),
            );
        }
    }

    let is_dotted = entry.and_then(Item::as_table).is_some_and(Table::is_dotted);
    let has_timeout = entry.is_some_and(|entry| entry.get(CODEX_TOOL_TIMEOUT).is_some());
    // A una entrada escrita con claves punteadas no se le pueden añadir campos.
    if !has_timeout && !is_dotted {
        fields.push((CODEX_TOOL_TIMEOUT, TOOL_TIMEOUT_SECS.into()));
    }

    let written = entry.filter(|entry| {
        !entry
            .as_table()
            .is_some_and(|table| table.is_implicit() && !table.is_dotted())
    });
    if let Some(entry) = written {
        return set_toml_fields(text, entry, &fields);
    }
    if let Some(servers) = servers.filter(|servers| servers.is_value()) {
        let entry = TomlValue::InlineTable(InlineTable::from_iter(fields));
        return set_toml_fields(text, servers, &[(SERVER_NAME, entry)]);
    }
    let (separator, ending) = match text {
        "" => (String::new(), line_break),
        _ if text.ends_with('\n') => (line_break.into(), line_break),
        _ => (line_break.repeat(2), ""),
    };
    let fields = toml_assignments(&fields).join(line_break);
    Ok(format!(
        "{text}{separator}[mcp_servers.{SERVER_NAME}]{line_break}{fields}{ending}"
    ))
}

/// Reemplaza en `text` el valor de los campos que `table` ya tiene y añade los que le faltan.
fn set_toml_fields(
    text: &str,
    table: &Item,
    fields: &[(&str, TomlValue)],
) -> Result<String, String> {
    let line_break = line_break_of(text);
    let (present, missing): (Vec<_>, Vec<_>) = fields
        .iter()
        .cloned()
        .partition(|(key, _)| table.get(key).is_some());
    let mut edits: Vec<(Range<usize>, String)> = Vec::new();
    for (key, value) in present {
        let span = table.get(key).and_then(Item::span);
        edits.push((span.ok_or_else(toml_shape_problem)?, value.to_string()));
    }
    if !missing.is_empty() {
        let missing = toml_assignments(&missing);
        let is_dotted = table.as_table().is_some_and(Table::is_dotted);
        let span = table.span().filter(|_| !is_dotted);
        let span = span.ok_or_else(toml_shape_problem)?;
        edits.push(if table.is_table() {
            match text[span.end..].find('\n') {
                Some(at) => {
                    let next_line = span.end + at + 1;
                    (next_line..next_line, missing.join(line_break) + line_break)
                }
                None => (
                    text.len()..text.len(),
                    line_break.to_string() + &missing.join(line_break),
                ),
            }
        } else if table.as_table_like().is_some_and(TableLike::is_empty) {
            (span, format!("{{ {} }}", missing.join(", ")))
        } else {
            let mut values = Vec::new();
            for (_, value) in table.as_table_like().into_iter().flat_map(TableLike::iter) {
                collect_toml_blocks(value, &mut values);
            }
            let end = values.iter().map(|value| value.end).max();
            let end = end.ok_or_else(toml_shape_problem)?;
            (end..end, format!(", {}", missing.join(", ")))
        });
    }
    edits.sort_by_key(|(span, _)| std::cmp::Reverse(span.start));
    let mut text = text.to_string();
    for (span, new) in edits {
        text.replace_range(span, &new);
    }
    Ok(text)
}

fn toml_assignments(fields: &[(&str, TomlValue)]) -> Vec<String> {
    let assignment = |(key, value): &(&str, TomlValue)| format!("{key} = {value}");
    fields.iter().map(assignment).collect()
}

fn toml_shape_problem() -> String {
    tr!(
        es: "la entrada 'cad2bambu' está incompleta y escrita de una forma que no se puede corregir sola; bórrala",
        en: "the 'cad2bambu' entry is incomplete and written in a way that cannot be fixed automatically; delete it",
    )
}

/// Registra el servidor en la configuración de cada app e instala la skill donde esa app la busca.
/// Un archivo con problemas no impide seguir con los demás.
pub fn register_mcp_for_clients(
    targets: &McpTargetPaths,
    clients: &[AgentClientKind],
    cad2bambu_exe: &Path,
) -> McpRegistrationReport {
    let mut updated: Vec<PathBuf> = Vec::new();
    let mut failed: Vec<(PathBuf, CoreError)> = Vec::new();
    let mut registered = Vec::new();
    for client in clients {
        let files = targets.files_of(client);
        for (path, writer) in &files {
            if updated
                .iter()
                .chain(failed.iter().map(|(path, _)| path))
                .any(|seen| seen == path)
            {
                continue;
            }
            match write_entry(path, cad2bambu_exe, *writer) {
                Ok(()) => updated.push(path.to_path_buf()),
                Err(problem) => failed.push((path.to_path_buf(), problem)),
            }
        }
        // Sin el servidor, la skill mandaría a la IA a usar herramientas que no tiene.
        if files
            .iter()
            .any(|(path, _)| updated.iter().any(|done| done == path))
        {
            registered.push(client.clone());
        }
    }

    let skills = skill::install(&targets.user_home, &registered);
    McpRegistrationReport {
        updated_files: updated,
        problems: failed.into_iter().map(|(_, problem)| problem).collect(),
        skill_folders: skills.folders,
        skill_problems: skills.problems,
    }
}

/// Qué apps tienen cad2bambu conectado con un ejecutable que existe. Solo lee.
pub fn check_registered_apps(probe: &dyn SystemProbe, clients: &[AgentClientKind]) -> CheckItem {
    let (mut connected, mut not_connected, mut problems) = (Vec::new(), Vec::new(), Vec::new());
    match McpTargetPaths::from_probe(probe) {
        Ok(targets) => {
            for client in clients {
                let name = client_install_spec(client).display_name.to_string();
                match is_registered(&targets, client) {
                    Ok(true) => connected.push(name),
                    Ok(false) => not_connected.push(name),
                    Err(why) => problems.push(format!("{name}: {why}")),
                }
            }
        }
        Err(err) => problems.push(err.message),
    }
    let mut detail = Vec::new();
    if !connected.is_empty() {
        detail.push(tr!(es: "Conectadas: {}.", en: "Connected: {}.", connected.join(", ")));
    }
    if !not_connected.is_empty() {
        let names = not_connected.join(", ");
        detail.push(tr!(es: "Sin conectar: {names}.", en: "Not connected: {names}."));
    }
    if !problems.is_empty() {
        let problems = problems.join("; ");
        detail.push(tr!(es: "Con problemas: {problems}.", en: "With problems: {problems}."));
    }
    if detail.is_empty() {
        detail.push(tr!(es: "No hay ninguna app de IA.", en: "There is no AI app."));
    }
    CheckItem {
        id: "registered_apps".into(),
        title: tr!(
            es: "cad2bambu conectado a tus apps de IA",
            en: "cad2bambu connected to your AI apps",
        ),
        passed: !connected.is_empty() && problems.is_empty(),
        detail: detail.join(" "),
        official_url: None,
        manual_steps: vec![connect_from_window()],
        auto_install_cmd: None,
    }
}

fn is_registered(targets: &McpTargetPaths, client: &AgentClientKind) -> Result<bool, String> {
    let mut registered = false;
    for (path, _) in targets.files_of(client) {
        // La app de escritorio lee además el archivo de Claude Code, pero solo en su pestaña Code.
        if *client == AgentClientKind::ClaudeDesktop && path == targets.claude_json {
            continue;
        }
        let shown = path.display();
        let command = targets.command_in(path);
        let Some(command) = command.map_err(|why| format!("{shown}: {why}"))? else {
            continue;
        };
        if !Path::new(&command).is_file() {
            return Err(tr!(
                es: "{shown} apunta a un programa que no existe ({command})",
                en: "{shown} points to a program that does not exist ({command})",
            ));
        }
        registered = true;
    }
    Ok(registered)
}

fn command_in_json(text: &str) -> Result<Option<String>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let root = json_members(text)?;
    let servers = root.get("mcpServers").map(|servers| servers.get());
    let servers: Value = serde_json::from_str(servers.unwrap_or("null")).unwrap_or_default();
    let entry = servers.get(SERVER_NAME);
    Ok(entry.map(|entry| entry["command"].as_str().unwrap_or_default().into()))
}

fn command_in_toml(text: &str) -> Result<Option<String>, String> {
    let doc = Document::parse(text).map_err(|e| toml_problem(text, &e))?;
    let servers = doc.get("mcp_servers");
    let entry = servers.and_then(|servers| servers.get(SERVER_NAME));
    Ok(entry.map(|entry| {
        let command = entry.get("command").and_then(Item::as_str);
        command.unwrap_or_default().into()
    }))
}

#[derive(Debug, Default)]
pub struct McpRemovalReport {
    pub updated_files: Vec<PathBuf>,
    pub skill_folders: Vec<PathBuf>,
    /// Lo que se dejó como estaba: archivos que no se pudieron leer, entender o reemplazar, y skills
    /// que la persona cambió.
    pub problems: Vec<CoreError>,
}

impl McpRemovalReport {
    pub(crate) fn add_skills(&mut self, skills: SkillChanges) {
        self.skill_folders.extend(skills.folders);
        self.problems.extend(skills.problems);
    }
}

/// Pone al día la skill donde ya la instaló cad2bambu, sin cambiar qué apps están conectadas.
pub fn refresh_skill(targets: &McpTargetPaths) -> McpRegistrationReport {
    let skills = skill::refresh(&targets.user_home);
    McpRegistrationReport {
        skill_folders: skills.folders,
        skill_problems: skills.problems,
        ..Default::default()
    }
}

/// Quita la entrada `cad2bambu` de todos los archivos que puede escribir
/// [`register_mcp_for_clients`], solo si apunta a `cad2bambu_exe`. No crea archivos ni toca los que
/// no la tienen, y un archivo con problemas no impide seguir con los demás. También borra la skill
/// que instaló, si nadie la cambió.
pub fn unregister_mcp(targets: &McpTargetPaths, cad2bambu_exe: &Path) -> McpRemovalReport {
    let files = [
        &targets.claude_json,
        &targets.claude_desktop_roaming_config,
        &targets.antigravity_mcp_json,
    ]
    .into_iter()
    .chain(&targets.claude_msix_configs)
    .chain([&targets.codex_config_toml]);
    let mut report = remove_entries(targets, files.map(PathBuf::as_path), cad2bambu_exe);
    let every_app = &AgentClientKind::ALL;
    report.add_skills(skill::remove(&targets.user_home, every_app, &[]));
    report
}

pub(crate) fn remove_entries<'a>(
    targets: &McpTargetPaths,
    files: impl IntoIterator<Item = &'a Path>,
    cad2bambu_exe: &Path,
) -> McpRemovalReport {
    let mut report = McpRemovalReport::default();
    for path in files {
        let remover = if path == targets.codex_config_toml {
            without_toml_entry
        } else {
            without_json_entry
        };
        match remove_entry(path, cad2bambu_exe, remover) {
            Ok(true) => report.updated_files.push(path.to_path_buf()),
            Ok(false) => {}
            Err(problem) => report.problems.push(problem),
        }
    }
    report
}

/// Devuelve el texto sin la entrada, o `None` si no hay ninguna que apunte al ejecutable. El resto
/// del texto queda byte a byte igual: volver a serializar cambiaría el orden, el formato o los números.
type EntryRemover = fn(&str, &Path) -> Result<Option<String>, String>;

fn remove_entry(path: &Path, exe: &Path, remover: EntryRemover) -> Result<bool, CoreError> {
    let edit = |body: &str| {
        if body.trim().is_empty() {
            return Ok(None);
        }
        let mut text = body.to_string();
        // Se repite hasta que no quede ninguna: así lo que se guarda siempre se volvió a leer antes.
        while let Some(next) = remover(&text, exe)? {
            text = next;
        }
        Ok((text != body).then_some(text))
    };
    edit_file(path, &edit, not_checked)
}

fn not_checked(path: &Path, why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(
            es: "No se pudo revisar {}, que quedó sin cambios: {why}",
            en: "Could not check {}, which was left unchanged: {why}",
            path.display(),
        ),
        tr!(
            es: "Si ese archivo tiene una entrada 'cad2bambu', bórrala a mano.",
            en: "If that file has a 'cad2bambu' entry, delete it yourself.",
        ),
    )
}

/// Compara el archivo real y no el texto: la misma ruta puede estar escrita de varias formas.
pub(crate) fn is_same_executable(command: Option<&str>, exe: &Path) -> bool {
    command
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .and_then(|path| Some(fs::canonicalize(path).ok()? == fs::canonicalize(exe).ok()?))
        .unwrap_or(false)
}

type JsonMembers<'a> = HashMap<String, &'a RawValue>;

/// El error lleva solo la posición: el texto de serde_json cita valores, y ahí puede haber un token.
fn json_members(object: &str) -> Result<JsonMembers<'_>, String> {
    serde_json::from_str(object).map_err(|e| {
        let (line, column) = (e.line(), e.column());
        if e.is_data() {
            tr!(es: "la raíz no es un objeto JSON", en: "the root is not a JSON object")
        } else {
            tr!(
                es: "JSON inválido en la línea {line}, columna {column}",
                en: "invalid JSON at line {line}, column {column}",
            )
        }
    })
}

fn without_json_entry(text: &str, exe: &Path) -> Result<Option<String>, String> {
    let root = json_members(text)?;
    let entry = root
        .get("mcpServers")
        .and_then(|servers| serde_json::from_str::<JsonMembers>(servers.get()).ok())
        .and_then(|servers| servers.get(SERVER_NAME).copied());
    let Some(entry) = entry.map(RawValue::get) else {
        return Ok(None);
    };
    let fields: Value = serde_json::from_str(entry).unwrap_or_default();
    if !is_same_executable(fields["command"].as_str(), exe) {
        return Ok(None);
    }
    let (before, after) = around(text, entry);
    Ok(cut_member(before, ':', after))
}

/// `before` termina en la clave y el signo que la separa del valor que se quita; `after` empieza
/// donde acaba ese valor. La coma que sobra es la anterior o, si era el primero, la siguiente.
fn cut_member(before: &str, assign: char, after: &str) -> Option<String> {
    let key = before.trim_end().strip_suffix(assign)?.trim_end();
    let before = [
        format!("\"{SERVER_NAME}\""),
        format!("'{SERVER_NAME}'"),
        SERVER_NAME.to_string(),
    ]
    .iter()
    .find_map(|name| key.strip_suffix(name.as_str()))?;
    let previous = before.trim_end();
    let next = after.trim_start();
    Some(if let Some(previous) = previous.strip_suffix(',') {
        format!("{previous}{after}")
    } else if let Some(next) = next.strip_prefix(',') {
        format!("{before}{}", next.trim_start())
    } else {
        format!("{previous}{next}")
    })
}

fn without_toml_entry(text: &str, exe: &Path) -> Result<Option<String>, String> {
    let doc = Document::parse(text).map_err(|e| toml_problem(text, &e))?;
    let Some(servers) = doc.get("mcp_servers") else {
        return Ok(None);
    };
    let Some(entry) = servers
        .as_table_like()
        .and_then(|servers| servers.get(SERVER_NAME))
    else {
        return Ok(None);
    };
    let command = entry.get("command").and_then(Item::as_str);
    if !is_same_executable(command, exe) {
        return Ok(None);
    }
    if servers.is_value() {
        let around = entry
            .span()
            .map(|span| (&text[..span.start], &text[span.end..]));
        if let Some(cut) = around.and_then(|(before, after)| cut_member(before, '=', after)) {
            return Ok(Some(cut));
        }
        let mut doc = doc.into_mut();
        if let Some(servers) = doc["mcp_servers"].as_table_like_mut() {
            servers.remove(SERVER_NAME);
        }
        return Ok(Some(doc.to_string()));
    }

    let mut blocks = Vec::new();
    collect_toml_blocks(entry, &mut blocks);
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut kept: Vec<&str> = Vec::with_capacity(lines.len());
    let mut at = 0;
    let mut just_cut = false;
    for line in lines {
        let span = at..at + line.len();
        at = span.end;
        let cut = blocks
            .iter()
            .any(|block| block.start < span.end && span.start < block.end);
        // La línea en blanco que separaba la entrada se va con ella.
        let separator = just_cut && line.trim().is_empty() && ends_in_blank_line(&kept);
        if !cut && !separator {
            kept.push(line);
        }
        just_cut = cut;
    }
    if just_cut && ends_in_blank_line(&kept) {
        kept.pop();
    }
    let mut kept = kept.concat();
    if just_cut && !text.ends_with('\n') {
        // La entrada cerraba un archivo sin salto de línea final: el que queda es el de la anterior.
        kept.truncate(kept.trim_end_matches(['\r', '\n']).len());
    }
    Ok(Some(kept))
}

/// Sin el texto del error, que cita la línea del archivo: ahí puede haber un token.
fn toml_problem(text: &str, error: &TomlError) -> String {
    let at = error.span().map_or(0, |span| span.start);
    let line = text.bytes().take(at).filter(|byte| *byte == b'\n').count() + 1;
    tr!(es: "TOML inválido en la línea {line}", en: "invalid TOML at line {line}")
}

fn ends_in_blank_line(lines: &[&str]) -> bool {
    lines.last().is_some_and(|line| line.trim().is_empty())
}

/// Tramos del texto que ocupa una entrada. Una tabla con cabecera va desde ella hasta su última
/// clave; con claves con puntos (`mcp_servers.x.command = …`) cada clave puede estar en otro sitio.
fn collect_toml_blocks(item: &Item, blocks: &mut Vec<Range<usize>>) {
    let Some(table) = item.as_table() else {
        blocks.extend(item.span());
        return;
    };
    let mut own = Vec::new();
    for (_, child) in table.iter() {
        collect_toml_blocks(child, if child.is_value() { &mut own } else { blocks });
    }
    match table.span().filter(|_| !table.is_dotted()) {
        Some(header) => {
            let end = own.iter().map(|value| value.end).max();
            blocks.push(header.start..end.unwrap_or(header.end));
        }
        None => blocks.append(&mut own),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::{Language, use_in_this_thread};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// La app guarda su configuración mientras se prepara la entrada: `config` hace de ejecutable
    /// para que el escritor sepa qué archivo cambiar.
    fn app_saves_once(text: &str, config: &Path) -> Result<String, String> {
        if !text.contains("reciente") {
            fs::write(config, "{\"reciente\": 1}").unwrap();
        }
        with_json_entry(text, config)
    }

    fn app_never_stops_saving(text: &str, config: &Path) -> Result<String, String> {
        static SAVES: AtomicU32 = AtomicU32::new(0);
        let save = SAVES.fetch_add(1, Ordering::SeqCst);
        fs::write(config, format!("{{\"reciente\": {save}}}")).unwrap();
        with_json_entry(text, config)
    }

    #[test]
    fn what_the_app_saves_while_we_edit_is_not_lost() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        for before in [Some("{\"viejo\": 1}"), None] {
            let start = || {
                let _ = fs::remove_file(&config);
                if let Some(before) = before {
                    fs::write(&config, before).unwrap();
                }
            };
            start();
            write_entry(&config, &config, app_saves_once).unwrap();
            let text = fs::read_to_string(&config).unwrap();
            assert!(
                text.contains("reciente") && text.contains(SERVER_NAME),
                "{text}"
            );

            start();
            let err = write_entry(&config, &config, app_never_stops_saving).unwrap_err();
            assert!(err.message.contains(&config.display().to_string()), "{err}");
            let text = fs::read_to_string(&config).unwrap();
            assert!(
                text.contains("reciente") && !text.contains(SERVER_NAME),
                "{text}"
            );
            assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
        }
    }

    /// Unión de NTFS: Windows la trata como enlace y no pide permisos de administrador.
    fn link_folder(link: &Path, target: &Path) {
        let made = std::process::Command::new("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .args([link, target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    }

    #[test]
    fn a_link_is_followed_and_a_broken_one_is_refused() {
        let _language = use_in_this_thread(Language::Es);
        let dir = tempfile::tempdir().unwrap();
        let (target, link) = (dir.path().join("real"), dir.path().join("config.json"));
        fs::create_dir(&target).unwrap();
        link_folder(&link, &target);
        assert_eq!(
            real_file(&link).unwrap(),
            fs::canonicalize(&target).unwrap()
        );
        assert_eq!(real_file(&target).unwrap(), target);

        fs::remove_dir(&target).unwrap();
        let written = write_entry(&link, &link, with_json_entry);
        let removed = remove_entry(&link, &link, without_json_entry);
        for err in [written.unwrap_err(), removed.unwrap_err()] {
            assert!(err.message.contains(&link.display().to_string()), "{err}");
            assert!(err.message.contains("es un enlace"), "{err}");
        }
        assert!(link.is_symlink());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    #[ignore = "crear un enlace simbólico pide el modo de desarrollador o permisos de administrador"]
    fn a_linked_config_keeps_its_link_and_changes_the_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real.json"), dir.path().join("config.json"));
        fs::write(&real, "{\"a\": 1}").unwrap();
        std::os::windows::fs::symlink_file(&real, &link).unwrap();

        write_entry(&link, &real, with_json_entry).unwrap();
        assert!(link.is_symlink());
        assert!(fs::read_to_string(&real).unwrap().contains(SERVER_NAME));
        assert!(remove_entry(&link, &real, without_json_entry).unwrap());
        assert!(link.is_symlink());
        assert!(!fs::read_to_string(&real).unwrap().contains(SERVER_NAME));
    }
}
