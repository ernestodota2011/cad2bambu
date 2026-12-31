use std::path::{Path, PathBuf};

use base64::Engine;
use base64::prelude::BASE64_STANDARD;
use cad2bambu_core::history::{RecentPiece, recent_pieces};
use cad2bambu_core::settings::{self, Theme};
use cad2bambu_core::update::{Outcome, Updates};
use cad2bambu_core::{CoreError, ErrorCode, Language, config, filaments, lang, tr};
use cad2bambu_mcp::default_install_dir;
use cad2bambu_setup::connections::{
    AppConnection, AppFamily, app_connections, connect_app, disconnect_app,
};
use cad2bambu_setup::preflight::{SystemProbe, WindowsSystemProbe, check_bambu_studio_p2s};
use cad2bambu_setup::running_apps::{Reopened, RunningApps, StillOpen};
use serde::Serialize;
use tauri::{AppHandle, CloseRequestApi, Manager, State, WebviewWindow, Window};

use crate::components::{self, Component, ComponentStatus};
use crate::launch;
use crate::pieces::{self, PieceCard, SHOWN};

const HELP_ES: &str = "https://github.com/ernestodota2011/cad2bambu/blob/main/README.es.md";
const HELP_EN: &str = "https://github.com/ernestodota2011/cad2bambu/blob/main/README.md";

/// Lo que la ventana le muestra a la persona cuando algo no sale.
#[derive(Debug, Serialize)]
pub struct Problem {
    message: String,
    remedy: String,
}

impl From<CoreError> for Problem {
    fn from(err: CoreError) -> Self {
        Self {
            message: err.message,
            remedy: err.remedy,
        }
    }
}

type Answer<T> = Result<T, Problem>;

/// Las comprobaciones esperan a otros programas: fuera del hilo de la ventana, que no debe congelarse.
async fn in_background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CoreError> + Send + 'static,
) -> Answer<T> {
    match tauri::async_runtime::spawn_blocking(work).await {
        Ok(result) => result.map_err(Problem::from),
        Err(why) => Err(unexpected(&why.to_string()).into()),
    }
}

fn unexpected(why: &str) -> CoreError {
    CoreError::new(
        ErrorCode::ConfigError,
        tr!(es: "Algo falló dentro del panel: {why}", en: "Something failed inside the panel: {why}"),
        tr!(es: "Cierra el panel y ábrelo otra vez.", en: "Close the panel and open it again."),
    )
}

fn config_file() -> Result<PathBuf, CoreError> {
    config::config_path().ok_or_else(|| {
        unexpected(&tr!(
            es: "Windows no dice en qué carpeta está cad2bambu",
            en: "Windows does not say which folder cad2bambu is in",
        ))
    })
}

fn cad2bambu_exe() -> Result<PathBuf, CoreError> {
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

#[derive(Debug, Serialize)]
pub struct Settings {
    version: &'static str,
    language: &'static str,
    theme: Theme,
    filaments: usize,
    max_filaments: usize,
    notifications: bool,
    /// Ajustes guardados que no se pudieron leer: se está usando el valor normal.
    warnings: Vec<String>,
    /// Cómo terminó la actualización pedida desde la ventana anterior.
    updated: Option<Outcome>,
}

#[tauri::command]
pub async fn settings(app: AppHandle) -> Answer<Settings> {
    in_background(move || {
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
            updated: app.state::<Updates>().take_outcome(),
        })
    })
    .await
}

#[tauri::command]
pub async fn set_language(code: String) -> Answer<()> {
    in_background(move || {
        let language = Language::from_code(&code).ok_or_else(|| unexpected(&code))?;
        lang::save_language(&config_file()?, language)?;
        lang::set_current(language);
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn set_theme(window: WebviewWindow, theme: Theme) -> Answer<()> {
    in_background(move || {
        settings::save_theme(&config_file()?, theme)?;
        show_theme(&window, theme).map_err(|why| unexpected(&why.to_string()))
    })
    .await
}

pub fn apply_saved_theme(window: &WebviewWindow) -> tauri::Result<()> {
    // Si no se puede leer, `settings` se lo dice a la persona en cuanto se abre la ventana.
    let saved = config_file().and_then(|file| settings::theme(&file));
    show_theme(window, saved.unwrap_or(Theme::System))
}

/// La página sigue el tema de la ventana: basta con cambiarlo aquí.
fn show_theme(window: &WebviewWindow, theme: Theme) -> tauri::Result<()> {
    window.set_theme(match theme {
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
        Theme::System => None,
    })
}

#[tauri::command]
pub async fn set_filaments(count: usize) -> Answer<()> {
    in_background(move || {
        let count = filaments::slots_from_text(&count.to_string())
            .ok_or_else(|| unexpected(&count.to_string()))?;
        filaments::save_slots(&config_file()?, count)
    })
    .await
}

#[tauri::command]
pub async fn set_notifications(enabled: bool) -> Answer<()> {
    in_background(move || settings::save_notifications(&config_file()?, enabled)).await
}

#[tauri::command]
pub async fn connections() -> Answer<Vec<AppConnection>> {
    in_background(|| app_connections(&WindowsSystemProbe::new(), &cad2bambu_exe()?)).await
}

/// Devuelve lo que no se pudo cambiar; lo demás sí quedó hecho.
#[tauri::command]
pub async fn connect(family: AppFamily) -> Answer<Vec<Problem>> {
    in_background(move || {
        let report = connect_app(&WindowsSystemProbe::new(), family, &cad2bambu_exe()?)?;
        let problems = report.problems.into_iter().chain(report.skill_problems);
        Ok(problems.map(Problem::from).collect())
    })
    .await
}

#[tauri::command]
pub async fn disconnect(family: AppFamily) -> Answer<Vec<Problem>> {
    in_background(move || {
        let report = disconnect_app(&WindowsSystemProbe::new(), family, &cad2bambu_exe()?)?;
        Ok(report.problems.into_iter().map(Problem::from).collect())
    })
    .await
}

#[tauri::command]
pub async fn connection_data() -> Answer<String> {
    in_background(|| {
        Ok(cad2bambu_setup::connections::connection_data(
            &cad2bambu_exe()?,
        ))
    })
    .await
}

#[tauri::command]
pub async fn component(component: Component) -> Answer<ComponentStatus> {
    let status = in_background(move || {
        let probe = WindowsSystemProbe::new();
        Ok(components::check(&probe, &default_install_dir(), component))
    })
    .await?;
    Ok(if component == Component::Designer {
        components::with_downloads(status).await
    } else {
        status
    })
}

/// Termina cuando la persona cierra la ventana de `setup`, para volver a comprobar entonces.
#[tauri::command]
pub async fn repair(component: Component) -> Answer<()> {
    in_background(move || {
        if component == Component::Disk {
            return launch::open_with_windows("ms-settings:storagesense");
        }
        let exe = cad2bambu_exe()?;
        launch::setup_in_console(&exe)
            .and_then(|mut setup| setup.wait())
            .map(drop)
            .map_err(|why| launch::not_started(&exe.display().to_string(), &why))
    })
    .await
}

#[tauri::command]
pub async fn recent() -> Answer<Vec<PieceCard>> {
    in_background(|| Ok(recent_pieces(SHOWN)?.iter().map(PieceCard::from).collect())).await
}

fn piece(id: &str) -> Result<RecentPiece, CoreError> {
    pieces::find(recent_pieces(SHOWN)?, id)
}

#[tauri::command]
pub async fn preview(id: String) -> Answer<Option<String>> {
    in_background(move || {
        let piece = piece(&id)?;
        let Some(name) = &piece.manifest.files.preview_png else {
            return Ok(None);
        };
        let path = pieces::file_of(&piece, name)?;
        let png = std::fs::read(&path)
            .map_err(|why| launch::not_started(&path.display().to_string(), &why))?;
        Ok(Some(format!(
            "data:image/png;base64,{}",
            BASE64_STANDARD.encode(png)
        )))
    })
    .await
}

#[tauri::command]
pub async fn open_folder(id: String) -> Answer<()> {
    in_background(move || launch::open_with_windows(&piece(&id)?.folder.to_string_lossy())).await
}

#[tauri::command]
pub async fn open_in_bambu(id: String) -> Answer<()> {
    in_background(move || {
        let piece = piece(&id)?;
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
    })
    .await
}

#[tauri::command]
pub async fn open_help() -> Answer<()> {
    in_background(|| {
        launch::open_with_windows(match lang::current() {
            Language::Es => HELP_ES,
            Language::En => HELP_EN,
        })
    })
    .await
}

#[derive(Debug, Serialize)]
pub struct NewVersion {
    version: String,
    /// `false` cuando solo se puede instalar a mano, desde su página.
    installable: bool,
}

#[tauri::command]
pub async fn search_update(
    manual: bool,
    updates: State<'_, Updates>,
) -> Answer<Option<NewVersion>> {
    let found = updates.search(manual).await?;
    Ok(found.map(|release| NewVersion {
        version: release.version.to_string(),
        installable: release.installer.is_some(),
    }))
}

/// `false` si la persona la canceló.
#[tauri::command]
pub async fn download_update(updates: State<'_, Updates>) -> Answer<bool> {
    let free_bytes = |folder: &Path| WindowsSystemProbe::new().free_disk_bytes(folder);
    Ok(updates.download(free_bytes).await?)
}

#[tauri::command(async)]
pub fn update_progress(updates: State<'_, Updates>) -> u64 {
    updates.progress()
}

#[tauri::command]
pub fn cancel_update(updates: State<'_, Updates>) {
    updates.cancel();
}

/// El instalador no puede cambiar los archivos de una ventana abierta: ella se cierra y él la reabre.
/// `accepted` es el permiso para cerrar lo que contestó la vez anterior. Si contesta algo, es que hay
/// que cerrarlo y todavía no se instaló.
#[tauri::command]
pub async fn install_update(app: AppHandle, accepted: bool) -> Answer<Option<StillOpen>> {
    let window = app.clone();
    let still_open = in_background(move || {
        let updates = window.state::<Updates>();
        updates.check_installer()?;
        window
            .state::<RunningApps>()
            .close_then(accepted, || updates.install())
    })
    .await?;
    if still_open.is_none() {
        app.exit(0);
    }
    Ok(still_open)
}

#[tauri::command]
pub async fn reopen_apps(app: AppHandle) -> Answer<Reopened> {
    in_background(move || Ok(app.state::<RunningApps>().reopen())).await
}

/// Si la persona cierra la ventana a medias, antes de irse vuelve a abrir las apps que cerró.
pub fn reopen_apps_before_leaving(window: &Window, closing: &CloseRequestApi) {
    let app = window.app_handle().clone();
    if !app.state::<RunningApps>().has_closed() {
        return;
    }
    closing.prevent_close();
    let _ = window.hide();
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<RunningApps>().abandon();
        app.exit(0);
    });
}

#[tauri::command]
pub async fn open_releases(app: AppHandle) -> Answer<()> {
    in_background(move || launch::open_with_windows(&app.state::<Updates>().page())).await
}
