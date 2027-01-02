//! Buscar, descargar e instalar una versión nueva, desde el pie de la ventana.

use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::tr;
use cad2bambu_core::update::{Cancel, Outcome, Release, Updates};
use cad2bambu_setup::running_apps::{RunningApps, StillOpen};
use gpui::prelude::*;
use gpui::{Context, Div, Role, Window, div, px, relative};

use crate::background;
use crate::figure::Glide;
use crate::launch;
use crate::logic;
use crate::look::{FOOT, Look, MARGIN};
use crate::notice::{Notice, hush, tell};
use crate::texts;

#[derive(Debug, PartialEq)]
enum Phase {
    New,
    Unfinished,
    Unsigned,
    Downloading,
    Ready,
    Installing,
    Asking(StillOpen),
    Closing,
    Stuck(StillOpen),
}

impl Phase {
    /// Qué pasa y qué puede hacer la persona.
    fn text(&self, version: &str) -> [String; 2] {
        let comes_back = || {
            tr!(
                es: "Esta ventana se cierra y vuelve a abrirse sola al terminar.",
                en: "This window closes and opens again by itself when it is done.",
            )
        };
        match self {
            Self::New => [
                tr!(es: "Hay una versión nueva: {version}", en: "There is a new version: {version}"),
                tr!(
                    es: "Pulsa «Actualizar», abajo. Tus piezas, conexiones y ajustes se conservan.",
                    en: "Press \"Update\" below. Your parts, connections and settings are kept.",
                ),
            ],
            Self::Unfinished => [
                tr!(
                    es: "Falta terminar de instalar la versión {version}",
                    en: "Version {version} still has to be installed",
                ),
                tr!(
                    es: "Pulsa «Terminar de instalar», abajo. Tus piezas, conexiones y ajustes se conservan.",
                    en: "Press \"Finish installing\" below. Your parts, connections and settings are kept.",
                ),
            ],
            Self::Unsigned => [
                tr!(
                    es: "No instales la versión {version}: no lleva nuestra firma",
                    en: "Do not install version {version}: it does not have our signature",
                ),
                tr!(
                    es: "Puede que no sea nuestra. No la descargues tampoco a mano y avísanos desde «Ayuda».",
                    en: "It may not be ours. Do not download it by hand either, and tell us from \"Help\".",
                ),
            ],
            Self::Downloading => [
                tr!(es: "Descargando la versión {version}", en: "Downloading version {version}"),
                tr!(
                    es: "Mientras tanto puedes seguir usando la ventana.",
                    en: "You can keep using the window in the meantime.",
                ),
            ],
            Self::Ready | Self::Asking(_) | Self::Stuck(_) => [
                tr!(es: "La versión {version} está lista", en: "Version {version} is ready"),
                tr!(
                    es: "Pulsa «Instalar ahora», abajo. Si hay que cerrar alguna app, te pregunta antes.",
                    en: "Press \"Install now\" below. If an app has to be closed, it asks you first.",
                ),
            ],
            Self::Installing => [
                tr!(es: "Preparando la instalación…", en: "Preparing the installation…"),
                comes_back(),
            ],
            Self::Closing => [
                tr!(es: "Cerrando lo que usa cad2bambu…", en: "Closing what uses cad2bambu…"),
                comes_back(),
            ],
        }
    }

    /// Si ya se está actualizando: lo que se encuentre ahora no cambia nada.
    fn is_under_way(&self) -> bool {
        !matches!(
            self,
            Self::New | Self::Unfinished | Self::Unsigned | Self::Ready
        )
    }
}

fn question(phase: &Phase) -> Option<Notice> {
    let (Phase::Asking(open) | Phase::Stuck(open)) = phase else {
        return None;
    };
    let what = if open.apps.is_empty() {
        tr!(es: "cad2bambu en tu terminal o editor", en: "cad2bambu in your terminal or editor")
    } else {
        texts::families(&open.apps)
    };
    if matches!(phase, Phase::Stuck(_)) {
        return Some(Notice::bad(
            tr!(es: "No se pudo cerrar {what}.", en: "{what} could not be closed."),
            tr!(
                es: "Puede que te esté preguntando algo, como si quieres guardar. Ciérralo tú por completo, también junto al reloj de Windows, y pulsa «Reintentar», abajo.",
                en: "It may be asking you something, such as whether to save. Close it completely yourself, also next to the Windows clock, and press \"Try again\" below.",
            ),
        ));
    }
    let before = (!open.apps.is_empty()).then(|| {
        tr!(
            es: "Termina la respuesta en curso y guarda lo que estés escribiendo. Al terminar se abre otra vez lo que se cerró.",
            en: "Let the current answer finish and save what you are writing. Whatever is closed opens again when it is done.",
        )
    });
    let sessions = open.sessions.then(|| {
        tr!(
            es: "Tus sesiones de terminal o editor siguen abiertas, pero cad2bambu deja de funcionar en ellas hasta que las abras de nuevo.",
            en: "Your terminal or editor sessions stay open, but cad2bambu stops working in them until you open them again.",
        )
    });
    let detail: Vec<_> = before.into_iter().chain(sessions).collect();
    Some(Notice::new(
        tr!(es: "Para actualizar hay que cerrar {what}.", en: "To update, {what} must be closed."),
        detail.join(" "),
    ))
}

/// Lo que la persona tiene que saber de las apps que se cerraron, si hay algo.
pub async fn reopen(apps: Arc<RunningApps>) -> Vec<String> {
    let reopened = match background::run(move || Ok(apps.reopen())).await {
        Ok(reopened) => reopened,
        Err(why) => return vec![why.message],
    };
    let missing = (!reopened.missing.is_empty()).then(|| {
        let what = texts::families(&reopened.missing);
        tr!(
            es: "No se pudo volver a abrir {what}: ábrelo tú desde el menú Inicio.",
            en: "{what} could not be opened again: open it yourself from the Start menu.",
        )
    });
    let sessions = reopened.sessions.then(|| {
        tr!(
            es: "Para usar cad2bambu en tu terminal o editor, cierra esa sesión y ábrela otra vez.",
            en: "To use cad2bambu in your terminal or editor, close that session and open it again.",
        )
    });
    missing.into_iter().chain(sessions).collect()
}

pub struct Updating {
    updates: Arc<Updates>,
    /// Corta la descarga en curso.
    cancel: Cancel,
    apps: Arc<RunningApps>,
    /// La versión que hay y en qué va.
    found: Option<(String, Phase)>,
    /// Según cuándo se cortó la instalación, los programas que quedan son los nuevos o los de antes.
    pub outcome: Option<Outcome>,
    searching: bool,
    downloaded: Glide,
}

impl Updating {
    pub fn new(updates: Arc<Updates>, apps: Arc<RunningApps>) -> Self {
        Self {
            updates,
            cancel: Cancel::default(),
            apps,
            found: None,
            outcome: None,
            searching: false,
            downloaded: Glide::still(0.0, Duration::from_millis(500)),
        }
    }

    fn first_phase(&self) -> Phase {
        if self.outcome == Some(Outcome::Unfinished) {
            Phase::Unfinished
        } else {
            Phase::New
        }
    }

    fn is_under_way(&self) -> bool {
        matches!(&self.found, Some((_, phase)) if phase.is_under_way())
    }

    /// Lo que se le pregunta. Sigue ahí en cualquier sección hasta que elige un botón del pie.
    pub fn question(&self) -> Option<Notice> {
        question(&self.found.as_ref()?.1)
    }

    fn enter(&mut self, phase: Phase, cx: &mut Context<Self>) {
        if let Some((_, now)) = &mut self.found {
            *now = phase;
        }
        cx.notify();
    }

    fn explain(&self, cx: &mut Context<Self>) {
        match &self.found {
            Some(_) if self.question().is_some() => hush(cx),
            Some((version, phase)) => {
                let [what, next] = phase.text(version);
                tell(Notice::new(what, next), cx);
            }
            None => tell(
                Notice::new(
                    tr!(
                        es: "Ya tienes la última versión.",
                        en: "You already have the latest version.",
                    ),
                    "",
                ),
                cx,
            ),
        }
    }

    fn take(&mut self, release: Option<Release>) {
        if self.is_under_way() {
            return;
        }
        let Some(release) = release else {
            self.found = None;
            return;
        };
        let version = release.version.to_string();
        let can_install = release.installer.is_some();
        let same = self.found.as_ref().is_some_and(|(known, phase)| {
            *known == version && (*phase != Phase::Unsigned) == can_install
        });
        if !same {
            let phase = if can_install {
                self.first_phase()
            } else {
                Phase::Unsigned
            };
            self.found = Some((version, phase));
        }
    }

    pub fn search(&mut self, asked: bool, cx: &mut Context<Self>) {
        if asked && self.is_under_way() {
            return self.explain(cx);
        }
        if self.searching {
            return;
        }
        self.searching = asked;
        cx.notify();
        let updates = self.updates.clone();
        let search = background::wait(async move { updates.search(asked).await });
        cx.spawn(async move |this, cx| {
            let found = search.await;
            let _ = this.update(cx, |this, cx| {
                if asked {
                    this.searching = false;
                }
                match found {
                    Ok(release) => {
                        this.take(release);
                        if asked {
                            this.explain(cx);
                        }
                    }
                    Err(why) if asked => tell(why, cx),
                    // Nadie pidió esta búsqueda: si falla, no molesta.
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn download(&mut self, then_install: bool, cx: &mut Context<Self>) {
        hush(cx);
        self.downloaded = Glide::still(0.0, Duration::from_millis(500));
        self.enter(Phase::Downloading, cx);
        self.cancel = Cancel::default();
        let (updates, cancel) = (self.updates.clone(), self.cancel.clone());
        let download =
            background::wait(async move { logic::download_update(&updates, &cancel).await });
        cx.spawn(async move |this, cx| {
            let done = download.await;
            let _ = this.update(cx, |this, cx| match done {
                Ok(true) if then_install => this.install(false, cx),
                Ok(true) => this.enter(Phase::Ready, cx),
                Ok(false) => this.enter(this.first_phase(), cx),
                Err(why) => {
                    this.enter(this.first_phase(), cx);
                    tell(why, cx);
                }
            });
        })
        .detach();
        self.watch(cx);
    }

    fn watch(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                let clock = cx.background_executor().clone();
                clock.timer(Duration::from_millis(400)).await;
                let goes_on = this.update(cx, |this, cx| {
                    let part = this.updates.progress() as f32 / 100.0;
                    if part != this.downloaded.to() {
                        this.downloaded.go(this.downloaded.now(), part, cx);
                        cx.notify();
                    }
                    matches!(this.found, Some((_, Phase::Downloading)))
                });
                if !goes_on.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    fn install(&mut self, accepted: bool, cx: &mut Context<Self>) {
        hush(cx);
        let phase = if accepted {
            Phase::Closing
        } else {
            Phase::Installing
        };
        self.enter(phase, cx);
        let (updates, apps) = (self.updates.clone(), self.apps.clone());
        let install = background::run(move || logic::install_update(&updates, &apps, accepted));
        let apps = self.apps.clone();
        cx.spawn(async move |this, cx| {
            let why = match install.await {
                // El instalador espera a que esta ventana se cierre.
                Ok(None) => return cx.update(|cx| cx.quit()),
                Ok(Some(open)) => {
                    let phase = if open.stuck {
                        Phase::Stuck(open)
                    } else {
                        Phase::Asking(open)
                    };
                    let _ = this.update(cx, |this, cx| this.enter(phase, cx));
                    return;
                }
                Err(why) => Notice::from(why),
            };
            let _ = this.update(cx, |this, cx| {
                this.enter(this.first_phase(), cx);
                tell(why.clone(), cx);
            });
            let more = reopen(apps).await;
            if !more.is_empty() {
                let detail = format!("{} {}", why.detail, more.join(" "));
                cx.update(|cx| tell(Notice { detail, ..why }, cx));
            }
        })
        .detach();
    }

    pub fn not_now(&mut self, cx: &mut Context<Self>) {
        self.enter(Phase::Ready, cx);
        let apps = self.apps.clone();
        cx.spawn(async move |this, cx| {
            let more = reopen(apps).await;
            if more.is_empty() {
                return;
            }
            let _ = this.update(cx, |this, cx| {
                if let Some((version, phase)) = &this.found {
                    let [what, _] = phase.text(version);
                    tell(Notice::new(what, more.join(" ")), cx);
                }
            });
        })
        .detach();
    }

    fn buttons(&self, look: &Look, phase: &Phase, cx: &mut Context<Self>) -> Div {
        let row = div().flex().items_center().gap(look.px(12.0));
        // El pie es más bajo que un botón normal.
        let button = |id, name| look.button(id, name).py(look.px(5.0));
        let main_button = |id, name| look.main_button(id, name).py(look.px(5.0));
        let changes = |cx: &mut Context<Self>| {
            look.link("changes", tr!(es: "Ver qué cambió", en: "See what changed"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let page = this.updates.page();
                    open_page(move || launch::open_with_windows(&page), cx);
                }))
        };
        let not_now = |cx: &mut Context<Self>| {
            button("not-now", tr!(es: "Ahora no", en: "Not now"))
                .on_click(cx.listener(|this, _, _, cx| this.not_now(cx)))
        };
        match phase {
            Phase::New => row.child(changes(cx)).child(
                main_button("update", tr!(es: "Actualizar", en: "Update"))
                    .on_click(cx.listener(|this, _, _, cx| this.download(false, cx))),
            ),
            Phase::Unfinished => row.child(changes(cx)).child(
                main_button(
                    "finish",
                    tr!(es: "Terminar de instalar", en: "Finish installing"),
                )
                .on_click(cx.listener(|this, _, _, cx| this.download(true, cx))),
            ),
            // Lejos de donde estaba «Actualizar» y estará «Instalar ahora»: un clic de más no cancela
            // ni instala.
            Phase::Downloading => row
                .child(
                    button("cancel", tr!(es: "Cancelar", en: "Cancel"))
                        .on_click(cx.listener(|this, _, _, _| this.cancel.cancel())),
                )
                .child(self.percent(look)),
            Phase::Ready => row.child(changes(cx)).child(
                main_button("install", tr!(es: "Instalar ahora", en: "Install now"))
                    .on_click(cx.listener(|this, _, _, cx| this.install(false, cx))),
            ),
            Phase::Asking(_) => row
                .child(
                    main_button(
                        "close-apps",
                        tr!(es: "Cerrar y actualizar", en: "Close and update"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.install(true, cx))),
                )
                .child(not_now(cx)),
            Phase::Stuck(_) => row
                .child(
                    main_button("retry", tr!(es: "Reintentar", en: "Try again"))
                        .on_click(cx.listener(|this, _, _, cx| this.install(false, cx))),
                )
                .child(not_now(cx)),
            Phase::Unsigned | Phase::Installing | Phase::Closing => row,
        }
    }

    fn percent(&self, look: &Look) -> impl IntoElement {
        let percent = (self.downloaded.to() * 100.0).round();
        let text = tr!(es: "{percent} %", en: "{percent}%");
        look.strong(20.0)
            .id("downloaded")
            .role(Role::ProgressIndicator)
            .aria_label(tr!(es: "Avance de la descarga", en: "Download progress"))
            .aria_min_numeric_value(0.0)
            .aria_max_numeric_value(100.0)
            .aria_numeric_value(f64::from(percent))
            .w(look.px(96.0))
            .text_right()
            .child(text)
    }
}

fn open_page<V: 'static>(
    open: impl FnOnce() -> Result<(), cad2bambu_core::CoreError> + Send + 'static,
    cx: &mut Context<V>,
) {
    let done = background::run(open);
    cx.spawn(async move |_, cx| {
        if let Err(why) = done.await {
            cx.update(|cx| tell(why, cx));
        }
    })
    .detach();
}

impl Render for Updating {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = &Look::frame(window, cx);
        self.downloaded.is_moving(window);
        let side = px(look.left) + look.px(MARGIN);
        let search = if self.searching {
            tr!(es: "Buscando…", en: "Checking…")
        } else {
            tr!(es: "Buscar actualizaciones", en: "Check for updates")
        };
        let phase = self.found.as_ref().map(|(version, phase)| {
            let [what, _] = phase.text(version);
            div()
                .flex()
                .items_center()
                .gap(look.px(16.0))
                .child(
                    div()
                        .id("update-status")
                        .role(Role::Status)
                        .aria_label(what.clone())
                        .whitespace_nowrap()
                        .when(*phase == Phase::Unsigned, |it| {
                            it.text_color(look.colors.warning)
                        })
                        .child(what),
                )
                .child(self.buttons(look, phase, cx))
        });
        // La descarga es un filamento que avanza por el borde de arriba del pie.
        let strand = matches!(self.found, Some((_, Phase::Downloading))).then(|| {
            div()
                .absolute()
                .left_0()
                .top(look.px(-2.0))
                .h(look.px(4.0))
                .w(relative(self.downloaded.now()))
                .rounded_r_full()
                .bg(look.colors.ember)
        });
        div()
            .relative()
            .w_full()
            .h(look.px(FOOT))
            .px(side)
            .flex()
            .items_center()
            .justify_between()
            .bg(look.colors.side)
            .text_size(look.px(13.5))
            .children(strand)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(look.px(18.0))
                    .child(
                        div()
                            .text_color(look.colors.soft)
                            .whitespace_nowrap()
                            .child(tr!(
                                es: "Versión {}",
                                en: "Version {}",
                                env!("CARGO_PKG_VERSION"),
                            )),
                    )
                    .child(
                        look.link("search", search)
                            .on_click(cx.listener(|this, _, _, cx| this.search(true, cx))),
                    )
                    .child(
                        look.link("help", tr!(es: "Ayuda", en: "Help"))
                            .on_click(cx.listener(|_, _, _, cx| open_page(logic::open_help, cx))),
                    ),
            )
            .children(phase)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::Language;
    use cad2bambu_core::lang::use_in_this_thread;
    use cad2bambu_setup::connections::AppFamily;

    fn open(apps: &[AppFamily], sessions: bool) -> StillOpen {
        StillOpen {
            apps: apps.to_vec(),
            sessions,
            stuck: false,
        }
    }

    #[test]
    fn only_asks_when_something_has_to_be_closed() {
        for phase in [
            Phase::New,
            Phase::Unfinished,
            Phase::Unsigned,
            Phase::Downloading,
            Phase::Ready,
            Phase::Installing,
            Phase::Closing,
        ] {
            assert_eq!(question(&phase), None, "{phase:?}");
        }
    }

    #[test]
    fn the_question_names_what_will_be_closed() {
        let _language = use_in_this_thread(Language::Es);
        let ask = |open| question(&Phase::Asking(open)).unwrap();
        let apps = ask(open(&[AppFamily::Claude], false));
        assert_eq!(apps.message, "Para actualizar hay que cerrar Claude.");
        assert!(!apps.bad && !apps.detail.contains("sesiones"));
        let terminal = ask(open(&[], true));
        assert!(terminal.message.contains("tu terminal o editor"));
        assert!(terminal.detail.starts_with("Tus sesiones"));
        let stuck = question(&Phase::Stuck(open(&[AppFamily::Claude], true))).unwrap();
        assert!(stuck.bad && stuck.detail.contains("«Reintentar»"));
    }

    #[test]
    fn a_search_never_interrupts_an_update_under_way() {
        for phase in [Phase::Downloading, Phase::Installing, Phase::Closing] {
            assert!(phase.is_under_way(), "{phase:?}");
        }
        assert!(Phase::Asking(open(&[], true)).is_under_way());
        for phase in [Phase::New, Phase::Unfinished, Phase::Unsigned, Phase::Ready] {
            assert!(!phase.is_under_way(), "{phase:?}");
        }
    }
}
