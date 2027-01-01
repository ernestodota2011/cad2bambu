//! «Ajustes».

use std::sync::Arc;

use cad2bambu_core::settings::Theme;
use cad2bambu_core::{CoreError, Language, lang, tr};
use gpui::prelude::*;
use gpui::{Context, Div, EventEmitter, Role, Stateful, Window, div};

use crate::art::Camera;
use crate::figure::Figure;
use crate::logic::{self, Settings};
use crate::look::{Appearance, Look, MARGIN};
use crate::notice::{Notice, hush, tell};
use crate::scene::extent;
use crate::solids;

/// El hueco para dibujar los AMS: esquina y tamaño.
const ROOM: [[f32; 2]; 2] = [[MARGIN, 128.0], [470.0, 390.0]];

/// Lo escrito en el idioma anterior ya no vale.
pub struct LanguageChanged;

pub struct Options {
    settings: Option<Settings>,
    units: Figure,
}

impl EventEmitter<LanguageChanged> for Options {}

impl Options {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            settings: None,
            units: Figure::new(Arc::new(solids::ams(1)), Vec::new()),
        }
    }

    pub fn take(&mut self, settings: Settings, cx: &mut Context<Self>) {
        self.units.show(Arc::new(solids::ams(settings.filaments)));
        self.settings = Some(settings);
        cx.notify();
    }

    /// Son unos pocos bytes: guardarlos aquí mismo respeta el orden de varios clics seguidos.
    fn save(
        &mut self,
        save: impl FnOnce() -> Result<(), CoreError>,
        apply: impl FnOnce(&mut Self, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) {
        match save() {
            Ok(()) => {
                hush(cx);
                apply(self, cx);
            }
            Err(why) => tell(Notice::from(why), cx),
        }
        cx.notify();
    }

    fn set_filaments(&mut self, count: usize, cx: &mut Context<Self>) {
        self.save(
            || logic::set_filaments(count),
            |this, _| {
                if let Some(settings) = &mut this.settings {
                    settings.filaments = count;
                }
                this.units.show(Arc::new(solids::ams(count)));
            },
            cx,
        );
    }

    pub fn set_theme(&mut self, theme: Theme, cx: &mut Context<Self>) {
        self.save(
            || logic::set_theme(theme),
            |_, cx| {
                cx.global_mut::<Appearance>().theme = theme;
                cx.refresh_windows();
            },
            cx,
        );
    }

    fn set_language(&mut self, language: Language, cx: &mut Context<Self>) {
        self.save(
            || logic::set_language(language),
            |_, cx| {
                cx.emit(LanguageChanged);
                cx.refresh_windows();
            },
            cx,
        );
    }

    fn set_notifications(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.save(
            || logic::set_notifications(enabled),
            |this, _| {
                if let Some(settings) = &mut this.settings {
                    settings.notifications = enabled;
                }
            },
            cx,
        );
    }

    fn count(look: &Look, settings: &Settings, cx: &mut Context<Self>) -> Div {
        let (count, most) = (settings.filaments, settings.max_filaments);
        let step =
            |id, sign: &'static str, name: String, to: Option<usize>, cx: &mut Context<Self>| {
                let button = look.stepper(id, sign, name, to.is_some());
                match to {
                    Some(to) => button
                        .on_click(cx.listener(move |this, _, _, cx| this.set_filaments(to, cx))),
                    None => button,
                }
            };
        let less = (count > 1).then(|| count - 1);
        let more = (count < most).then_some(count + 1);
        let units = count.div_ceil(4);
        look.at(MARGIN, 556.0)
            .flex()
            .items_center()
            .gap(look.px(16.0))
            .child(step(
                "less",
                "\u{2212}",
                tr!(es: "Quitar un filamento", en: "Remove a filament"),
                less,
                cx,
            ))
            .child(
                look.strong(38.0)
                    .min_w(look.px(48.0))
                    .text_center()
                    .child(count.to_string()),
            )
            .child(step(
                "more",
                "+",
                tr!(es: "Agregar un filamento", en: "Add a filament"),
                more,
                cx,
            ))
            .child(
                div()
                    .ml(look.px(6.0))
                    .text_color(look.colors.soft)
                    .child(tr!(es: "{units} AMS de 4 espacios", en: "{units} AMS with 4 slots")),
            )
    }
}

fn block(look: &Look, y: f32, name: String, content: impl IntoElement) -> Stateful<Div> {
    look.at(600.0, y)
        .w(look.px(432.0))
        .id(name.clone())
        .role(Role::RadioGroup)
        .aria_label(name.clone())
        .child(look.strong(21.0).mb(look.px(6.0)).child(name))
        .child(content)
}

impl Render for Options {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = &Look::new(window, cx);
        let device = window.scale_factor();
        let Some(settings) = &self.settings else {
            let checking = tr!(es: "Comprobando…", en: "Checking…");
            return div().size_full().child(look.heading(checking, ""));
        };
        let [low, high] = extent(self.units.bounds());
        let [corner, room] = ROOM;
        let fits = (room[0] / (high[0] - low[0])).min(room[1] / (high[1] - low[1]));
        let camera = Camera {
            scale: fits.min(2.2) * look.scale,
            center: [0, 1].map(|side| (low[side] + high[side]) / 2.0),
        };
        self.units.paint_with(look.colors.of_solids());
        self.units.keep(
            camera.scale * device,
            |this: &mut Self| Some(&mut this.units),
            window,
            cx,
        );
        let middle = [0, 1].map(|side| (corner[side] + room[side] / 2.0) * look.scale);
        let place = move |[x, y]: [f32; 2]| [middle[0] + x, middle[1] + y];

        let count = settings.filaments;
        let title = if count == 1 {
            tr!(es: "1 filamento cargado", en: "1 filament loaded")
        } else {
            tr!(es: "{count} filamentos cargados", en: "{count} filaments loaded")
        };
        let theme = cx.global::<Appearance>().theme;
        let row = || div().flex().gap(look.px(26.0)).text_size(look.px(16.0));
        let languages = [(Language::Es, "Español"), (Language::En, "English")];
        let themes = [
            (Theme::Light, tr!(es: "Claro", en: "Light")),
            (Theme::Dark, tr!(es: "Oscuro", en: "Dark")),
            (
                Theme::System,
                tr!(es: "Como Windows", en: "Same as Windows"),
            ),
        ];
        let notifications = settings.notifications;
        div()
            .size_full()
            .children(self.units.picture(camera, device, place))
            .child(look.heading(
                title,
                tr!(
                    es: "Si una pieza pide más colores, tu IA te avisa.",
                    en: "If a part needs more colors, your AI tells you.",
                ),
            ))
            .child(Self::count(look, settings, cx))
            .child(block(
                look,
                150.0,
                tr!(es: "Idioma", en: "Language"),
                row().children(languages.map(|(language, name)| {
                    look.choice(name, name, lang::current() == language)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_language(language, cx);
                        }))
                })),
            ))
            .child(block(
                look,
                292.0,
                tr!(es: "Apariencia", en: "Appearance"),
                row().children(themes.into_iter().enumerate().map(|(at, (one, name))| {
                    look.choice(("theme", at), name, one == theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.set_theme(one, cx)))
                })),
            ))
            .child(
                block(
                    look,
                    434.0,
                    tr!(es: "Avisos", en: "Notifications"),
                    look.switch(
                        "notifications",
                        tr!(
                            es: "Avisarme en Windows cuando una pieza esté terminada",
                            en: "Notify me in Windows when a part is done",
                        ),
                        notifications,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.set_notifications(!notifications, cx);
                    })),
                )
                .role(Role::Group),
            )
    }
}
