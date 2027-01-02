//! Lo que hace la ventana, sin nada de cómo se dibuja. Casi todo espera a otros programas o al disco:
//! quien la llame lo hace fuera del hilo de la ventana, que no debe congelarse.

use std::path::{Path, PathBuf};

use cad2bambu_core::history::{RecentPiece, recent_pieces};
use cad2bambu_core::settings::{self, Theme};
use cad2bambu_core::update::{Cancel, Outcome, Updates};
use cad2bambu_core::{CoreError, ErrorCode, Language, config, filaments, lang, tr};
use cad2bambu_mcp::default_install_dir;
use cad2bambu_setup::connections::{
    AppConnection, AppFamily, app_connections, connect_app, disconnect_app,
};
use cad2bambu_setup::preflight::{SystemProbe, WindowsSystemProbe, check_bambu_studio_p2s};
use cad2bambu_setup::running_apps::{RunningApps, StillOpen};
use serde::Serialize;

use crate::components::{self, Component, ComponentStatus};
use crate::launch;
use crate::pieces::{self, SHOWN};

const HELP_ES: &str = "https://github.com/ernestodota2011/cad2bambu/blob/main/README.es.md";
const HELP_EN: &str = "https://github.com/ernestodota2011/cad2bambu/blob/main/README.md";

type Answer<T> = Result<T, CoreError>;

pub fn unexpected(why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "Algo falló dentro del panel: {why}", en: "Something failed inside the panel: {why}"),
        tr!(es: "Cierra el panel y ábrelo otra vez.", en: "Close the panel and open it again."),
    )
}

fn config_file() -> Answer<PathBuf> {
    config::config_path().ok_or_else(|| {
        unexpected(&tr!(
            es: "Windows no indica cuál es la carpeta de tu usuario",
            en: "Windows does not say which folder is your user folder",
        ))
    })
}

fn cad2bambu_exe() -> Answer<PathBuf> {
    let exe = default_install_dir().join("cad2bambu.exe");
    if exe.is_file() {
        return Ok(exe);
    }
    Err(CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "No existe {}.", en: "{} does not exist.", exe.display()),
        tr!(
            es: "Instala cad2bambu otra vez con su instalador.",
            en: "Install cad2bambu again with its installer.",
        ),
    ))
}

/// Dónde está el programa de esta ventana, que es lo que cambia una actualización.
pub fn own_folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_else(default_install_dir)
}

/// Dentro de la carpeta de datos de la ventana, que el desinstalador también borra.
fn updates_folder(identifier: &str) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join(identifier)
        .join("updates")
}

pub fn updates(identifier: &str) -> (Updates, RunningApps) {
    let folder = updates_folder(identifier);
    let closed_apps = folder.join("closed-apps.json");
    (
        Updates::new(folder, own_folder()),
        RunningApps::on_this_pc(default_install_dir(), closed_apps),
    )
}

#[derive(Debug, Serialize)]
pub struct Settings {
    pub version: &'static str,
    pub language: &'static str,
    pub theme: Theme,
    pub filaments: usize,
    pub max_filaments: usize,
    pub notifications: bool,
    /// Ajustes guardados que no se pudieron leer: se está usando el valor normal.
    pub warnings: Vec<String>,
    /// Cómo terminó la actualización pedida desde la ventana anterior.
    pub updated: Option<Outcome>,
}

pub fn settings(updates: &Updates) -> Answer<Settings> {
    let file = config_file()?;
    let slots = filaments::detect();
    let mut warnings: Vec<String> = slots.warning.iter().map(ToString::to_string).collect();
    let mut or_default = |err: CoreError| warnings.push(err.message);
    let theme = settings::theme(&file).unwrap_or_else(|err| {
        or_default(err);
        Theme::System
    });
    let notifications = settings::notifications(&file).unwrap_or_else(|err| {
        or_default(err);
        true
    });
    warnings.dedup();
    Ok(Settings {
        version: env!("CARGO_PKG_VERSION"),
        language: lang::current().code(),
        theme,
        filaments: slots.count,
        max_filaments: filaments::MAX_FILAMENTS,
        notifications,
        warnings,
        updated: updates.take_outcome(),
    })
}

/// Si no se puede leer, `settings` se lo dice a la persona en cuanto se abre la ventana.
pub fn saved_theme() -> Theme {
    config_file()
        .and_then(|file| settings::theme(&file))
        .unwrap_or(Theme::System)
}

pub fn set_language(language: Language) -> Answer<()> {
    lang::save_language(&config_file()?, language)?;
    lang::set_current(language);
    Ok(())
}

pub fn set_theme(theme: Theme) -> Answer<()> {
    settings::save_theme(&config_file()?, theme)
}

pub fn set_filaments(count: usize) -> Answer<()> {
    let count = filaments::slots_from_text(&count.to_string())
        .ok_or_else(|| unexpected(&count.to_string()))?;
    filaments::save_slots(&config_file()?, count)
}

pub fn set_notifications(enabled: bool) -> Answer<()> {
    settings::save_notifications(&config_file()?, enabled)
}

pub fn connections() -> Answer<Vec<AppConnection>> {
    app_connections(&WindowsSystemProbe::new(), &cad2bambu_exe()?)
}

/// Devuelve lo que no se pudo cambiar; lo demás sí quedó hecho.
pub fn connect(family: AppFamily) -> Answer<Vec<CoreError>> {
    let report = connect_app(&WindowsSystemProbe::new(), family, &cad2bambu_exe()?)?;
    let problems = report.problems.into_iter().chain(report.skill_problems);
    Ok(problems.collect())
}

/// Devuelve lo que no se pudo cambiar; lo demás sí quedó hecho.
pub fn disconnect(family: AppFamily) -> Answer<Vec<CoreError>> {
    Ok(disconnect_app(&WindowsSystemProbe::new(), family, &cad2bambu_exe()?)?.problems)
}

pub fn connection_data() -> Answer<String> {
    Ok(cad2bambu_setup::connections::connection_data(
        &cad2bambu_exe()?,
    ))
}

/// La mitad que se comprueba sin esperar a `cad`. Después va `components::with_downloads`.
pub fn component(component: Component) -> ComponentStatus {
    components::check(
        &WindowsSystemProbe::new(),
        &default_install_dir(),
        component,
    )
}

/// Termina cuando la persona cierra la ventana de `setup`, para volver a comprobar entonces.
pub fn repair(component: Component) -> Answer<()> {
    if component == Component::Disk {
        return launch::open_with_windows("ms-settings:storagesense");
    }
    let exe = cad2bambu_exe()?;
    launch::setup_in_console(&exe)
        .and_then(|mut setup| setup.wait())
        .map(drop)
        .map_err(|why| launch::not_started(&exe.display().to_string(), &why))
}

fn piece(id: &str) -> Answer<RecentPiece> {
    pieces::find(recent_pieces(SHOWN)?, id)
}

pub fn open_folder(id: &str) -> Answer<()> {
    launch::open_with_windows(&piece(id)?.folder.to_string_lossy())
}

pub fn open_in_bambu(id: &str) -> Answer<()> {
    let piece = piece(id)?;
    let sliced = pieces::file_of(&piece, &piece.manifest.files.sliced_gcode_3mf)?;
    let (_, exe) = check_bambu_studio_p2s(&WindowsSystemProbe::new());
    let exe = exe.ok_or_else(|| {
        CoreError::new(
            ErrorCode::ConfigError,
            tr!(
                es: "No se encontró Bambu Studio en esta PC.",
                en: "Bambu Studio was not found on this PC.",
            ),
            tr!(
                es: "Ve a Estado y pulsa «Reparar» en Bambu Studio.",
                en: "Go to Status and press \"Repair\" on Bambu Studio.",
            ),
        )
    })?;
    launch::open_file_in(&exe, &sliced)
}

pub fn open_help() -> Answer<()> {
    launch::open_with_windows(match lang::current() {
        Language::Es => HELP_ES,
        Language::En => HELP_EN,
    })
}

/// `false` si la persona la canceló.
pub async fn download_update(updates: &Updates, cancel: &Cancel) -> Answer<bool> {
    let free_bytes = |folder: &Path| WindowsSystemProbe::new().free_disk_bytes(folder);
    updates.download(cancel, free_bytes).await
}

/// El instalador no puede cambiar los archivos de una ventana abierta: ella se cierra y él la reabre.
/// `accepted` es el permiso para cerrar lo que contestó la vez anterior. Si contesta algo, es que hay
/// que cerrarlo y todavía no se instaló.
pub fn install_update(
    updates: &Updates,
    apps: &RunningApps,
    accepted: bool,
) -> Answer<Option<StillOpen>> {
    updates.check_installer()?;
    apps.close_then(accepted, || updates.install())
}
