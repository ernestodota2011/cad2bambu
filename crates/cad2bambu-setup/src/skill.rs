use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use cad2bambu_core::{CoreError, ErrorCode, tr};

use crate::AgentClientKind;
use crate::mcp_config::atomic_write_text;

const SKILL: &str = include_str!("../skill/SKILL.md");
const FILE_NAME: &str = "SKILL.md";
const MARK_START: &str = "\n<!-- installed by cad2bambu ";
const MARK_END: &str = " -->\n";

/// Carpetas donde cada app busca las skills de la persona, dentro de su perfil.
const CLAUDE: [&str; 3] = [".claude", "skills", "cad2bambu"];
const CODEX: [&str; 3] = [".agents", "skills", "cad2bambu"];
const ANTIGRAVITY: [&str; 4] = [".gemini", "config", "skills", "cad2bambu"];

#[derive(Debug, Default)]
pub(crate) struct SkillChanges {
    pub folders: Vec<PathBuf>,
    /// Carpetas que se dejaron como estaban.
    pub problems: Vec<CoreError>,
}

enum Found {
    /// No hay nada, o hay una carpeta vacía.
    Free,
    /// La instaló cad2bambu y nadie la ha cambiado.
    Ours {
        up_to_date: bool,
    },
    /// La instaló cad2bambu y alguien la cambió o le añadió archivos.
    Changed,
    Foreign,
}

fn places_of(clients: &[AgentClientKind]) -> Vec<&'static [&'static str]> {
    let mut places: Vec<&[&str]> = Vec::new();
    for client in clients {
        let place: &[&str] = match client {
            AgentClientKind::ClaudeDesktop | AgentClientKind::ClaudeCli => &CLAUDE,
            AgentClientKind::OpenAiDesktop | AgentClientKind::CodexCli => &CODEX,
            AgentClientKind::AntigravityDesktop | AgentClientKind::AgyCli => &ANTIGRAVITY,
        };
        if !places.contains(&place) {
            places.push(place);
        }
    }
    places
}

pub(crate) fn install(home: &Path, clients: &[AgentClientKind]) -> SkillChanges {
    let (linked, real): (Vec<_>, Vec<_>) = places_of(clients)
        .into_iter()
        .map(|place| (folder(home, place), link_in(home, place)))
        .partition(|(_, link)| link.is_some());
    let covered: Vec<PathBuf> = real.iter().map(|(folder, _)| resolved(folder)).collect();

    let mut changes = SkillChanges::default();
    for (folder, _) in real {
        match install_in(&folder) {
            Ok(()) => changes.folders.push(folder),
            Err(problem) => changes.problems.push(problem),
        }
    }
    for (folder, link) in linked {
        // Un enlace hacia otra de estas carpetas ya muestra la skill, recién instalada o de antes.
        let shows_the_skill = || matches!(inspect(&folder), Ok(Found::Ours { up_to_date: true }));
        if let Some(link) = link
            && !covered.contains(&resolved(&folder))
            && !shows_the_skill()
        {
            changes.problems.push(is_a_link(&link));
        }
    }
    changes
}

/// Pone al día la skill donde ya la instaló cad2bambu. No la añade a ninguna app.
pub(crate) fn refresh(home: &Path) -> SkillChanges {
    let mut changes = SkillChanges::default();
    for place in places_of(&AgentClientKind::ALL) {
        let folder = folder(home, place);
        if link_in(home, place).is_some()
            || !matches!(
                inspect(&folder),
                Ok(Found::Ours { up_to_date: false } | Found::Changed) | Err(_)
            )
        {
            continue;
        }
        match install_in(&folder) {
            Ok(()) => changes.folders.push(folder),
            Err(problem) => changes.problems.push(problem),
        }
    }
    changes
}

/// Borra la skill que usan `clients`, salvo la carpeta que también usa alguno de `still_used_by`.
/// Lo que hay detrás de un enlace no se toca: o es otra de estas carpetas, que se revisa por su
/// ruta real, o no lo escribió [`install`].
pub(crate) fn remove(
    home: &Path,
    clients: &[AgentClientKind],
    still_used_by: &[AgentClientKind],
) -> SkillChanges {
    let real_folders = |clients: &[AgentClientKind]| -> Vec<PathBuf> {
        let places = places_of(clients).into_iter();
        places.map(|place| resolved(&folder(home, place))).collect()
    };
    let (unused, used) = (real_folders(clients), real_folders(still_used_by));

    let mut changes = SkillChanges::default();
    for place in places_of(&AgentClientKind::ALL) {
        let folder = folder(home, place);
        let real = resolved(&folder);
        if link_in(home, place).is_some() || !unused.contains(&real) || used.contains(&real) {
            continue;
        }
        match remove_from(&folder) {
            Ok(true) => changes.folders.push(folder),
            Ok(false) => {}
            Err(problem) => changes.problems.push(problem),
        }
    }
    changes
}

fn install_in(folder: &Path) -> Result<(), CoreError> {
    match inspect(folder).map_err(|e| not_usable(folder, &e))? {
        Found::Ours { up_to_date: true } => Ok(()),
        Found::Free | Found::Ours { up_to_date: false } => {
            atomic_write_text(&folder.join(FILE_NAME), &marked(SKILL))
        }
        Found::Changed => Err(left_alone(
            tr!(
                es: "La skill de {} tiene cambios que no hizo cad2bambu, así que no se actualizó.",
                en: "The skill in {} has changes that cad2bambu did not make, so it was not updated.",
                folder.display(),
            ),
            reinstall_advice(),
        )),
        Found::Foreign => Err(left_alone(
            tr!(
                es: "Ya existe {} y no la creó cad2bambu, así que su skill no se instaló ahí.",
                en: "{} already exists and cad2bambu did not create it, so its skill was not installed there.",
                folder.display(),
            ),
            reinstall_advice(),
        )),
    }
}

fn remove_from(folder: &Path) -> Result<bool, CoreError> {
    match inspect(folder).map_err(|e| not_usable(folder, &e))? {
        Found::Free | Found::Foreign => Ok(false),
        Found::Ours { .. } => fs::remove_file(folder.join(FILE_NAME))
            // Nunca recursivo: si apareció otro archivo, la carpeta se queda.
            .and_then(|()| fs::remove_dir(folder))
            .map(|()| true)
            .map_err(|e| not_usable(folder, &e)),
        Found::Changed => Err(left_alone(
            tr!(
                es: "La skill de {} tiene cambios que no hizo cad2bambu, así que no se borró.",
                en: "The skill in {} has changes that cad2bambu did not make, so it was not deleted.",
                folder.display(),
            ),
            tr!(
                es: "Borra esa carpeta si ya no la necesitas.",
                en: "Delete that folder if you no longer need it.",
            ),
        )),
    }
}

fn inspect(folder: &Path) -> std::io::Result<Found> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Found::Free),
        Err(e) if e.kind() == ErrorKind::NotADirectory => return Ok(Found::Foreign),
        Err(e) => return Err(e),
    };
    let names = entries
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    if names.is_empty() {
        return Ok(Found::Free);
    }

    let text = match fs::read_to_string(folder.join(FILE_NAME)) {
        Ok(text) => with_lf(&text),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::InvalidData) => {
            return Ok(Found::Foreign);
        }
        Err(e) => return Err(e),
    };
    let Some((body, _)) = text.rsplit_once(MARK_START) else {
        return Ok(Found::Foreign);
    };
    Ok(if names.len() == 1 && marked(body) == text {
        Found::Ours {
            up_to_date: text == marked(SKILL),
        }
    } else {
        Found::Changed
    })
}

/// El texto con una última línea que lleva su huella: así una versión anterior se reconoce sin
/// guardar una lista de todas las publicadas, y cualquier cambio de la persona se nota.
fn marked(text: &str) -> String {
    let text = with_lf(text);
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{text}{MARK_START}{hash:016x}{MARK_END}")
}

fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn folder(home: &Path, place: &[&str]) -> PathBuf {
    home.join(place.iter().collect::<PathBuf>())
}

/// El primer tramo de la ruta, o el propio archivo, que sea un enlace simbólico o una unión de NTFS.
fn link_in(home: &Path, place: &[&str]) -> Option<PathBuf> {
    let mut path = home.to_path_buf();
    place.iter().chain([&FILE_NAME]).find_map(|part| {
        path.push(part);
        let is_link = fs::symlink_metadata(&path).is_ok_and(|meta| meta.file_type().is_symlink());
        is_link.then(|| path.clone())
    })
}

/// La ruta real, también si sus últimas carpetas todavía no existen.
fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|existing| {
            let real = fs::canonicalize(existing).ok()?;
            Some(real.join(path.strip_prefix(existing).ok()?))
        })
        .unwrap_or_else(|| path.to_path_buf())
}

fn is_a_link(link: &Path) -> CoreError {
    left_alone(
        tr!(
            es: "{} es un enlace a otra carpeta, así que la skill de cad2bambu no se instaló ahí.",
            en: "{} is a link to another folder, so the cad2bambu skill was not installed there.",
            link.display(),
        ),
        tr!(
            es: "La app de IA puede usar cad2bambu sin la skill. Para instalarla, cambia el enlace por una carpeta normal y ejecuta 'cad2bambu register-mcp'.",
            en: "The AI app can use cad2bambu without the skill. To install it, replace the link with a regular folder and run 'cad2bambu register-mcp'.",
        ),
    )
}

fn reinstall_advice() -> String {
    tr!(
        es: "La app de IA puede usar cad2bambu sin ella. Para instalar la de cad2bambu, mueve o cambia de nombre esa carpeta y ejecuta 'cad2bambu register-mcp'.",
        en: "The AI app can use cad2bambu without it. To install the one from cad2bambu, move or rename that folder and run 'cad2bambu register-mcp'.",
    )
}

fn left_alone(message: String, remedy: String) -> CoreError {
    CoreError::new(ErrorCode::ConfigError, message, remedy)
}

fn not_usable(folder: &Path, error: &std::io::Error) -> CoreError {
    CoreError::new(
        ErrorCode::IoError,
        tr!(
            es: "No se pudo revisar la skill de {}: {error}",
            en: "Could not check the skill in {}: {error}",
            folder.display(),
        ),
        tr!(
            es: "Verifica que tu usuario pueda leer y escribir en esa carpeta.",
            en: "Check that your user can read and write in that folder.",
        ),
    )
}
