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

use crate::AgentClientKind;
use crate::preflight::SystemProbe;
use crate::skill;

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
    pub fn from_probe(probe: &dyn SystemProbe) -> Self {
        let userprofile = probe
            .env_var("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Users\Public"));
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

        Self {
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
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpRegistrationReport {
    pub updated_files: Vec<PathBuf>,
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
    let parent = path.parent().ok_or_else(|| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "Ruta sin directorio padre: {}",
                en: "The path has no parent folder: {}",
                path.display(),
            ),
            tr!(es: "Proporciona una ruta de archivo válida.", en: "Give a valid file path."),
        )
    })?;

    fs::create_dir_all(parent).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo crear el directorio {}: {e}",
                en: "Could not create the folder {}: {e}",
                parent.display(),
            ),
            tr!(
                es: "Verifica los permisos de escritura del usuario.",
                en: "Check that your user can write there.",
            ),
        )
    })?;

    let mut temp = NamedTempFile::new_in(parent).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "No se pudo crear archivo temporal en {}: {e}",
                en: "Could not create a temporary file in {}: {e}",
                parent.display(),
            ),
            tr!(
                es: "Verifica espacio en disco y permisos en la carpeta destino.",
                en: "Check the free disk space and the permissions of the destination folder.",
            ),
        )
    })?;

    temp.write_all(contents.as_bytes()).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "Error escribiendo archivo temporal para {}: {e}",
                en: "Could not write the temporary file for {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Reintenta la operación de registro MCP.",
                en: "Try registering the MCP server again.",
            ),
        )
    })?;
    temp.flush().map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "Error haciendo flush para {}: {e}",
                en: "Could not flush the data of {}: {e}",
                path.display(),
            ),
            tr!(
                es: "Reintenta la operación de registro MCP.",
                en: "Try registering the MCP server again.",
            ),
        )
    })?;
    temp.as_file().sync_all().map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "Error en sync_all para {}: {e}",
                en: "Could not sync {} to disk: {e}",
                path.display(),
            ),
            tr!(
                es: "Reintenta la operación de registro MCP.",
                en: "Try registering the MCP server again.",
            ),
        )
    })?;

    temp.persist(path).map_err(|e| {
        CoreError::new(
            ErrorCode::IoError,
            tr!(
                es: "Error reemplazando atómicamente {}: {}",
                en: "Could not replace {} atomically: {}",
                path.display(),
                e.error,
            ),
            tr!(
                es: "Cierra temporalmente el cliente si bloquea el archivo y reintenta.",
                en: "If the client is using the file, close it for a moment and try again.",
            ),
        )
    })?;

    Ok(())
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
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(CoreError::new(
                ErrorCode::IoError,
                tr!(es: "No se pudo leer {}: {e}", en: "Could not read {}: {e}", path.display()),
                tr!(
                    es: "Verifica los permisos del archivo de configuración.",
                    en: "Check the permissions of the configuration file.",
                ),
            ));
        }
    };
    let (bom, body) = split_bom(&raw);
    // Repetirlo no cambia nada, pero vuelve a leer el resultado antes de tocar el archivo.
    let text = writer(body, exe).and_then(|text| writer(&text, exe));
    let text = text.map_err(|why| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se pudo registrar cad2bambu en {}, que quedó sin cambios: {why}",
                en: "Could not register cad2bambu in {}, which was left unchanged: {why}",
                path.display(),
            ),
            tr!(
                es: "Corrige ese archivo sin perder tus servidores MCP y vuelve a registrar cad2bambu.",
                en: "Fix that file, keeping your MCP servers, and register cad2bambu again.",
            ),
        )
    })?;
    if text == body {
        return Ok(());
    }
    atomic_write_text(path, &format!("{bom}{text}"))
}

/// El Bloc de notas y PowerShell 5 guardan "UTF-8 con BOM", que los lectores de JSON y TOML rechazan.
fn split_bom(raw: &str) -> (&str, &str) {
    let body = raw.trim_start_matches('\u{feff}');
    raw.split_at(raw.len() - body.len())
}

fn line_break_of(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn with_json_entry(text: &str, exe: &Path) -> Result<String, String> {
    let line_break = line_break_of(text);
    let outside = JsonLayout {
        member: line_break.into(),
        step: "  ".into(),
    };
    let entry = |current: Option<&str>, layout: &JsonLayout| {
        let current = current.filter(|raw| raw.starts_with('{')).unwrap_or("{}");
        let wanted = [
            ("command", json!(exe.to_string_lossy())),
            ("args", json!(["mcp"])),
        ];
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

const TOOL_TIMEOUT: &str = "tool_timeout_sec";
/// Codex abandona una herramienta a los 300 s, y la primera pieza (con descarga) o un disco lento tardan más.
const CODEX_TOOL_TIMEOUT_SECS: i64 = 3600;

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
    let has_timeout = entry.is_some_and(|entry| entry.get(TOOL_TIMEOUT).is_some());
    // A una entrada escrita con claves punteadas no se le pueden añadir campos.
    if !has_timeout && !is_dotted {
        fields.push((TOOL_TIMEOUT, CODEX_TOOL_TIMEOUT_SECS.into()));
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
pub fn register_mcp_for_clients(
    targets: &McpTargetPaths,
    clients: &[AgentClientKind],
    cad2bambu_exe: &Path,
) -> Result<McpRegistrationReport, CoreError> {
    let mut updated = Vec::new();
    let mut write_unique =
        |path: &Path, writer: fn(&Path, &Path) -> Result<(), CoreError>| -> Result<(), CoreError> {
            if !updated.iter().any(|existing: &PathBuf| existing == path) {
                writer(path, cad2bambu_exe)?;
                updated.push(path.to_path_buf());
            }
            Ok(())
        };

    for client in clients {
        match client {
            AgentClientKind::ClaudeDesktop => {
                write_unique(&targets.claude_json, merge_mcp_servers_json)?;
                write_unique(
                    &targets.claude_desktop_roaming_config,
                    merge_mcp_servers_json,
                )?;
                for msix in &targets.claude_msix_configs {
                    write_unique(msix, merge_mcp_servers_json)?;
                }
            }
            AgentClientKind::ClaudeCli => {
                write_unique(&targets.claude_json, merge_mcp_servers_json)?;
            }
            AgentClientKind::OpenAiDesktop | AgentClientKind::CodexCli => {
                write_unique(&targets.codex_config_toml, merge_codex_toml)?;
            }
            AgentClientKind::AntigravityDesktop | AgentClientKind::AgyCli => {
                write_unique(&targets.antigravity_mcp_json, merge_mcp_servers_json)?;
            }
        }
    }

    let skills = skill::install(&targets.user_home, clients);
    Ok(McpRegistrationReport {
        updated_files: updated,
        skill_folders: skills.folders,
        skill_problems: skills.problems,
    })
}

#[derive(Debug, Default)]
pub struct McpRemovalReport {
    pub updated_files: Vec<PathBuf>,
    pub skill_folders: Vec<PathBuf>,
    /// Lo que se dejó como estaba: archivos que no se pudieron leer, entender o reemplazar, y skills
    /// que la persona cambió.
    pub problems: Vec<CoreError>,
}

/// Quita la entrada `cad2bambu` de todos los archivos que puede escribir
/// [`register_mcp_for_clients`], solo si apunta a `cad2bambu_exe`. No crea archivos ni toca los que
/// no la tienen, y un archivo con problemas no impide seguir con los demás. También borra la skill
/// que instaló, si nadie la cambió.
pub fn unregister_mcp(targets: &McpTargetPaths, cad2bambu_exe: &Path) -> McpRemovalReport {
    let json_files = [
        &targets.claude_json,
        &targets.claude_desktop_roaming_config,
        &targets.antigravity_mcp_json,
    ]
    .into_iter()
    .chain(&targets.claude_msix_configs)
    .map(|path| (path, without_json_entry as EntryRemover));
    let codex = (
        &targets.codex_config_toml,
        without_toml_entry as EntryRemover,
    );

    let mut report = McpRemovalReport::default();
    for (path, remover) in json_files.chain([codex]) {
        match remove_entry(path, cad2bambu_exe, remover) {
            Ok(true) => report.updated_files.push(path.clone()),
            Ok(false) => {}
            Err(problem) => report.problems.push(problem),
        }
    }
    let skills = skill::remove(&targets.user_home);
    report.skill_folders = skills.folders;
    report.problems.extend(skills.problems);
    report
}

/// Devuelve el texto sin la entrada, o `None` si no hay ninguna que apunte al ejecutable. El resto
/// del texto queda byte a byte igual: volver a serializar cambiaría el orden, el formato o los números.
type EntryRemover = fn(&str, &Path) -> Result<Option<String>, String>;

fn remove_entry(path: &Path, exe: &Path, remover: EntryRemover) -> Result<bool, CoreError> {
    let raw = match fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(not_checked(path, &e.to_string())),
    };
    let (bom, body) = split_bom(&raw);
    if body.trim().is_empty() {
        return Ok(false);
    }

    let mut text = body.to_string();
    // Se repite hasta que no quede ninguna: así lo que se guarda siempre se volvió a leer antes.
    while let Some(next) = remover(&text, exe).map_err(|why| not_checked(path, &why))? {
        text = next;
    }
    if text == body {
        return Ok(false);
    }
    atomic_write_text(path, &format!("{bom}{text}"))?;
    Ok(true)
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
fn is_same_executable(command: Option<&str>, exe: &Path) -> bool {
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
