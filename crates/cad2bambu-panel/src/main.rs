// En release no debe abrirse una consola detrás de la ventana.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod components;
mod launch;
mod pieces;

use std::path::PathBuf;

use cad2bambu_core::update::Updates;
use cad2bambu_mcp::default_install_dir;
use cad2bambu_setup::running_apps::RunningApps;
use tauri::webview::PageLoadEvent;
use tauri::{LogicalSize, Manager, WebviewWindow, WindowEvent};

fn main() {
    cad2bambu_core::lang::init();
    let context = tauri::generate_context!();
    let folder = updates_folder(&context.config().identifier);
    let closed_apps = folder.join("closed-apps.json");
    let updates = Updates::new(folder, own_folder());
    // Otra ventana abierta ahora no dejaría cambiar los archivos.
    if updates.is_installing() {
        launch::show_updating();
        return;
    }
    let started = tauri::Builder::default()
        .manage(updates)
        .manage(RunningApps::on_this_pc(default_install_dir(), closed_apps))
        .setup(|app| {
            if let Some(window) = app.get_webview_window("main") {
                fit_to_screen(&window)?;
                // Con el fondo translúcido de Windows 11, la barra de título conserva el color anterior
                // al cambiar de tema y sus botones dejan de verse.
                window.set_effects(None)?;
                commands::apply_saved_theme(&window)?;
            }
            Ok(())
        })
        // Se muestra ya pintada, para que no aparezca antes un cuadro en blanco.
        .on_page_load(|webview, page| {
            if page.event() == PageLoadEvent::Finished
                && let Err(why) = webview.window().show()
            {
                launch::show_startup_error(&why.to_string());
                webview.app_handle().exit(1);
            }
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                commands::reopen_apps_before_leaving(window, api);
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::settings,
            commands::set_language,
            commands::set_theme,
            commands::set_filaments,
            commands::set_notifications,
            commands::connections,
            commands::connect,
            commands::disconnect,
            commands::connection_data,
            commands::component,
            commands::repair,
            commands::recent,
            commands::preview,
            commands::open_folder,
            commands::open_in_bambu,
            commands::open_help,
            commands::search_update,
            commands::download_update,
            commands::update_progress,
            commands::cancel_update,
            commands::install_update,
            commands::reopen_apps,
            commands::open_releases,
        ])
        .run(context);
    if let Err(why) = started {
        launch::show_startup_error(&why.to_string());
        std::process::exit(1);
    }
}

fn own_folder() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(PathBuf::from))
        .unwrap_or_else(default_install_dir)
}

/// Junto a lo que WebView2 guarda para la ventana, que el desinstalador también borra.
fn updates_folder(identifier: &str) -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join(identifier)
        .join("updates")
}

/// En portátiles pequeños con la escala de Windows al 125 % o más, el tamaño normal no cabe.
fn fit_to_screen(window: &WebviewWindow) -> tauri::Result<()> {
    let Some(monitor) = window.current_monitor()? else {
        return Ok(());
    };
    let screen = monitor
        .work_area()
        .size
        .to_logical::<f64>(monitor.scale_factor());
    let factor = (screen.width / 1080.0).min((screen.height - 40.0) / 690.0);
    if factor < 1.0 {
        window.set_size(LogicalSize::new(1080.0 * factor, 690.0 * factor))?;
        window.center()?;
    }
    Ok(())
}
