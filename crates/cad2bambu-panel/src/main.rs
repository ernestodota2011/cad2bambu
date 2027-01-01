// En release no debe abrirse una consola detrás de la ventana.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod apps;
mod art;
mod background;
mod components;
mod desk;
mod figure;
mod launch;
mod logic;
mod look;
mod model;
mod notice;
mod options;
mod parts;
mod pieces;
mod scene;
mod solids;
mod status;
mod texts;
mod updating;

use std::sync::Arc;

use gpui::{
    App, AppContext, Bounds, QuitMode, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use windows::UI::ViewManagement::UISettings;

use crate::desk::Desk;
use crate::look::{Appearance, HEIGHT, WIDTH};
use crate::notice::Told;

/// La carpeta de datos de todas las versiones: ahí puede haber una actualización a medias.
const IDENTIFIER: &str = "com.aetherlogik.cad2bambu";

fn main() {
    cad2bambu_core::lang::init();
    let (updates, apps) = logic::updates(IDENTIFIER);
    // Otra ventana abierta ahora no dejaría cambiar los archivos.
    if updates.is_installing() {
        launch::show_updating();
        return;
    }
    launch::tell_if_it_stops();
    let (updates, apps) = (Arc::new(updates), Arc::new(apps));
    gpui_platform::application()
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            desk::bind_keys(cx);
            parts::bind_keys(cx);
            cx.set_global(Appearance::new(logic::saved_theme(), cx));
            cx.set_global(Told::default());
            // Si Windows no contesta, se mueve: es lo que trae de fábrica.
            let moves = UISettings::new().and_then(|windows| windows.AnimationsEnabled());
            cx.set_reduce_motion(!moves.unwrap_or(true));
            let room = cx.primary_display().map_or(1.0, |display| {
                let screen = display.bounds().size;
                // La barra de tareas también ocupa.
                let high = (screen.height - px(60.0)) / px(HEIGHT);
                f32::min(screen.width / px(WIDTH), high).min(1.0)
            });
            let bounds = Bounds::centered(None, size(px(WIDTH * room), px(HEIGHT * room)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(720.0), px(460.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some("cad2bambu".into()),
                    appears_transparent: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let opened = cx.open_window(options, |window, cx| {
                cx.new(|cx| Desk::new(updates, apps, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(why) = opened.await {
                    launch::show_window_error(&why.to_string());
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
