//! El marco de la ventana: la barra de arriba, la sección que se ve, los avisos y el pie.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::settings::Theme;
use cad2bambu_core::tr;
use cad2bambu_core::update::{Outcome, Updates};
use cad2bambu_setup::running_apps::RunningApps;
use gpui::prelude::*;
use gpui::{
    AnyElement, AnyView, App, Bounds, Context, Div, Entity, FocusHandle, FontWeight, KeyBinding,
    Pixels, Role, SharedString, Stateful, Subscription, Window, WindowControlArea, accesskit,
    actions, canvas, div, px, rgb,
};

use crate::apps::Apps;
use crate::background;
use crate::figure::Glide;
use crate::logic;
use crate::look::{Appearance, BODY, FOOT, Look, MARGIN, TOP, WIDTH};
use crate::notice::{Notice, Told, hush, tell};
use crate::options::{LanguageChanged, Options};
use crate::parts::{NewerPart, OlderPart, Parts};
use crate::status::Status;
use crate::updating::{Updating, reopen};

actions!(
    desk,
    [
        NextControl,
        PreviousControl,
        Dismiss,
        NextSection,
        PreviousSection
    ]
);

const TABS: &str = "Tabs";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("tab", NextControl, None),
        KeyBinding::new("shift-tab", PreviousControl, None),
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("right", NextSection, Some(TABS)),
        KeyBinding::new("left", PreviousSection, Some(TABS)),
        KeyBinding::new("ctrl-tab", NextSection, None),
        KeyBinding::new("ctrl-shift-tab", PreviousSection, None),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Section {
    Apps,
    Parts,
    Status,
    Options,
}

impl Section {
    const ALL: [Self; 4] = [Self::Apps, Self::Parts, Self::Status, Self::Options];

    fn name(self) -> String {
        match self {
            Self::Apps => tr!(es: "Conexiones", en: "Connections"),
            Self::Parts => tr!(es: "Piezas", en: "Parts"),
            Self::Status => tr!(es: "Estado", en: "Status"),
            Self::Options => tr!(es: "Ajustes", en: "Settings"),
        }
    }
}

/// Dónde cayó cada pestaña al colocarlas, para poner debajo su filamento.
type Places = Rc<[Cell<Bounds<Pixels>>; 4]>;

pub struct Desk {
    section: Section,
    previous: Section,
    /// De 0, bajo la pestaña anterior, a 1, bajo la de ahora.
    slide: Glide,
    tabs: Places,
    tab_focus: [FocusHandle; 4],
    apps: Entity<Apps>,
    parts: Entity<Parts>,
    status: Entity<Status>,
    options: Entity<Options>,
    updating: Entity<Updating>,
    running: Arc<RunningApps>,
    /// Hasta leer los ajustes no se carga nada: la primera sección depende de ellos.
    started: bool,
    focus: FocusHandle,
    _watching: [Subscription; 4],
}

impl Desk {
    pub fn new(
        updates: Arc<Updates>,
        running: Arc<RunningApps>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        let closing = running.clone();
        window.on_window_should_close(cx, move |_, cx| leave(&closing, cx));
        let options = cx.new(Options::new);
        let updating = cx.new(|_| Updating::new(updates.clone(), running.clone()));
        let watching = [
            cx.observe_global::<Told>(|_, cx| cx.notify()),
            cx.observe(&updating, |_, _, cx| cx.notify()),
            cx.subscribe(&options, |this, _, _: &LanguageChanged, cx| {
                this.status.update(cx, |status, _| status.forget());
            }),
            cx.observe_window_activation(window, |this, window, cx| {
                // Al volver de la app de IA puede haber una pieza nueva o una conexión distinta.
                if window.is_window_active() && this.started {
                    this.load(cx);
                }
            }),
        ];
        let desk = Self {
            section: Section::Apps,
            previous: Section::Apps,
            slide: Glide::still(1.0, Duration::from_millis(420)),
            tabs: Rc::default(),
            tab_focus: Section::ALL.map(|_| cx.focus_handle().tab_stop(true)),
            apps: cx.new(Apps::new),
            parts: cx.new(Parts::new),
            status: cx.new(Status::new),
            options,
            updating,
            running: running.clone(),
            started: false,
            focus,
            _watching: watching,
        };
        Self::start(updates, running, cx);
        desk
    }

    fn start(updates: Arc<Updates>, running: Arc<RunningApps>, cx: &mut Context<Self>) {
        let settings = background::run(move || logic::settings(&updates));
        cx.spawn(async move |this, cx| {
            let settings = match settings.await {
                Ok(settings) => settings,
                Err(why) => return cx.update(|cx| tell(why, cx)),
            };
            let (outcome, warnings) = (settings.updated, settings.warnings.clone());
            let _ = this.update(cx, |this, cx| {
                this.started = true;
                this.options
                    .update(cx, |options, cx| options.take(settings, cx));
                // Una versión nueva puede necesitar otros componentes: Estado los comprueba y ofrece
                // repararlos.
                this.open(
                    if outcome == Some(Outcome::Installed) {
                        Section::Status
                    } else {
                        Section::Apps
                    },
                    cx,
                );
                if let Some(notice) = after_update(outcome, &[], &warnings) {
                    tell(notice, cx);
                }
                this.updating.update(cx, |updating, cx| {
                    updating.outcome = outcome;
                    updating.search(false, cx);
                });
            });
            let more = reopen(running).await;
            if !more.is_empty()
                && let Some(notice) = after_update(outcome, &more, &warnings)
            {
                cx.update(|cx| tell(notice, cx));
            }
        })
        .detach();
    }

    fn open(&mut self, section: Section, cx: &mut Context<Self>) {
        hush(cx);
        if section != self.section {
            self.previous = self.section;
            self.section = section;
            self.slide.go(0.0, 1.0, cx);
        }
        self.load(cx);
        cx.notify();
    }

    fn load(&self, cx: &mut Context<Self>) {
        match self.section {
            Section::Apps => self.apps.update(cx, |apps, cx| apps.load(cx)),
            Section::Parts => self.parts.update(cx, |parts, cx| parts.load(cx)),
            Section::Status => self.status.update(cx, |status, cx| status.load(cx)),
            Section::Options => {}
        }
    }

    fn step(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.section as usize;
        let next = (now + if forward { 1 } else { 3 }) % 4;
        if self.tab_focus[now].is_focused(window) {
            window.focus(&self.tab_focus[next], cx);
        }
        self.open(Section::ALL[next], cx);
    }

    fn step_part(&self, older: bool, cx: &mut Context<Self>) {
        if self.section == Section::Parts {
            self.parts.update(cx, |parts, cx| parts.step(older, cx));
        }
    }

    fn dismiss(&self, cx: &mut Context<Self>) {
        if cx.global::<Told>().0.is_some() {
            hush(cx);
        } else if self.updating.read(cx).question().is_some() {
            self.updating
                .update(cx, |updating, cx| updating.not_now(cx));
        }
    }

    fn tabs(&self, look: &Look, cx: &mut Context<Self>) -> Stateful<Div> {
        let tabs = Section::ALL.into_iter().enumerate().map(|(at, section)| {
            let (name, places) = (SharedString::from(section.name()), self.tabs.clone());
            let chosen = section == self.section;
            look.control(("tab", at), name.clone())
                .track_focus(&self.tab_focus[at])
                .role(Role::Tab)
                .aria_selected(chosen)
                .aria_position_in_set(at + 1)
                .aria_size_of_set(4)
                .occlude()
                .relative()
                .px(look.px(4.0))
                .py(look.px(5.0))
                .text_color(if chosen {
                    look.colors.text
                } else {
                    look.colors.soft
                })
                .hover(|it| it.text_color(look.colors.text))
                .child(name)
                .child(
                    canvas(move |bounds, _, _| places[at].set(bounds), |_, (), _, _| {})
                        .absolute()
                        .inset_0(),
                )
                .on_click(cx.listener(move |this, _, _, cx| this.open(section, cx)))
        });
        div()
            .id("tabs")
            .role(Role::TabList)
            .aria_label(tr!(es: "Secciones", en: "Sections"))
            .key_context(TABS)
            .flex()
            .gap(look.px(22.0))
            .text_size(look.px(16.0))
            .font_family("Bahnschrift")
            .font_weight(FontWeight::SEMIBOLD)
            .children(tabs)
    }

    /// El filamento que va de una pestaña a otra: su punta sale antes que su cola.
    fn marker(&self, look: &Look) -> impl IntoElement + use<> {
        let (places, lead) = (self.tabs.clone(), self.slide.now());
        let [from, to] = [self.previous, self.section].map(|section| section as usize);
        let (ember, shine) = (look.colors.ember, gpui::white().opacity(0.45));
        let wide = look.scale * 4.0;
        canvas(
            |_, _, _| (),
            move |bounds, (), window, _| {
                let [from, to] = [from, to].map(|at| places[at].get());
                let between = |a: Pixels, b: Pixels, part: f32| a + (b - a) * part;
                let trail = lead.powi(4);
                let (left, right) = if to.left() >= from.left() {
                    (trail, lead)
                } else {
                    (lead, trail)
                };
                let left = between(from.left(), to.left(), left) + px(wide);
                let right = between(from.right(), to.right(), right) - px(wide);
                let y = bounds.bottom() - px(wide / 2.0);
                let strand = Bounds::from_corners(
                    gpui::point(left, y - px(wide / 2.0)),
                    gpui::point(right, y + px(wide / 2.0)),
                );
                window.paint_quad(gpui::fill(strand, ember).corner_radii(px(wide / 2.0)));
                let above = Bounds::from_corners(
                    gpui::point(left + px(wide), y - px(wide * 0.3)),
                    gpui::point(right - px(wide), y - px(wide * 0.1)),
                );
                window.paint_quad(gpui::fill(above, shine));
            },
        )
        .absolute()
        .inset_0()
    }

    fn top(&self, look: &Look, window: &Window, cx: &mut Context<Self>) -> Div {
        let brand = look
            .strong(19.0)
            .flex()
            .child("cad")
            .child(div().text_color(look.colors.ember_text).child("2"))
            .child("bambu");
        div()
            .relative()
            .flex_none()
            .w_full()
            .h(look.px(TOP))
            .flex()
            .items_center()
            .bg(look.colors.side)
            .child(
                // Se arrastra por donde no hay botones: cada uno tapa con `occlude` lo suyo.
                div()
                    .id("drag")
                    .absolute()
                    .size_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(
                div()
                    .ml(px(look.left) + look.px(MARGIN))
                    .w(look.px(150.0))
                    .child(brand),
            )
            .child(self.tabs(look, cx))
            .child(self.marker(look))
            .child(div().flex_1())
            .child(theme_button(look, cx))
            .children(window_buttons(look, &self.running, window))
    }

    fn notice(&self, look: &Look, notice: Notice, can_close: bool) -> Stateful<Div> {
        let color = if notice.bad {
            look.colors.warning
        } else {
            look.colors.ember
        };
        let side = px(look.left) + look.px(MARGIN);
        let said = format!("{} {}", notice.message, notice.detail);
        div()
            .id("notice")
            .role(if notice.bad {
                Role::Alert
            } else {
                Role::Status
            })
            .aria_label(said)
            .relative()
            .flex_none()
            .w_full()
            .h(look.px(notice.height()))
            .pl(side)
            .pr(side)
            .flex()
            .items_center()
            .gap(look.px(24.0))
            .bg(look.colors.hover)
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(look.px(5.0))
                    .bg(color),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .line_height(look.px(21.0))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(notice.message),
                    )
                    .when(!notice.detail.is_empty(), |it| it.child(notice.detail)),
            )
            .when(can_close, |row| {
                let close = tr!(es: "Cerrar aviso", en: "Close message");
                row.child(
                    look.control("close-notice", close)
                        .size(look.px(30.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|it| it.bg(look.colors.plate_edge))
                        .child(glyph(CLOSE, look.px(11.0)))
                        .on_click(|_, _, cx| hush(cx)),
                )
            })
    }
}

/// Lo que se cuenta al abrir: cómo terminó la actualización y los ajustes que no se pudieron leer.
fn after_update(outcome: Option<Outcome>, more: &[String], warnings: &[String]) -> Option<Notice> {
    let joined = |parts: &[&[String]]| parts.concat().join(" ");
    let version = env!("CARGO_PKG_VERSION");
    let (what, next) = match outcome {
        None => {
            let all = joined(&[more, warnings]);
            return (!all.is_empty()).then(|| Notice::bad(all, ""));
        }
        Some(Outcome::Installed) => (
            tr!(
                es: "cad2bambu se actualizó a la versión {version}.",
                en: "cad2bambu was updated to version {version}.",
            ),
            tr!(
                es: "Ya puedes usar tus apps de IA. Si aquí falta algo, pulsa «Reparar».",
                en: "You can use your AI apps now. If something is missing here, press \"Repair\".",
            ),
        ),
        Some(Outcome::NotInstalled) => (
            tr!(
                es: "La actualización no se instaló. Sigues con la versión {version}, que funciona como antes.",
                en: "The update was not installed. You still have version {version}, which works as before.",
            ),
            tr!(
                es: "Para intentarlo otra vez, pulsa «Actualizar», abajo.",
                en: "To try again, press \"Update\" below.",
            ),
        ),
        Some(Outcome::Unfinished) => (
            tr!(
                es: "La instalación de cad2bambu se cortó y hay que terminarla.",
                en: "The cad2bambu installation was cut short and has to be finished.",
            ),
            tr!(
                es: "Pulsa «Terminar de instalar», abajo. Si no ves ese botón, abre otra vez el instalador. Tus piezas, conexiones y ajustes se conservan.",
                en: "Press \"Finish installing\" below. If you do not see that button, open the installer again. Your parts, connections and settings are kept.",
            ),
        ),
    };
    Some(Notice {
        message: what,
        detail: joined(&[more, &[next], warnings]),
        bad: outcome != Some(Outcome::Installed),
    })
}

/// Si la persona cierra la ventana a medias de actualizar, antes de irse vuelve a abrir las apps que
/// cerró.
fn leave(running: &Arc<RunningApps>, cx: &mut App) -> bool {
    if !running.has_closed() {
        return true;
    }
    cx.hide();
    let running = running.clone();
    let done = background::run(move || {
        running.abandon();
        Ok(())
    });
    cx.spawn(async move |cx| {
        let _ = done.await;
        cx.update(|cx| cx.quit());
    })
    .detach();
    false
}

const MINIMIZE: &str = "\u{e921}";
const MAXIMIZE: &str = "\u{e922}";
const RESTORE: &str = "\u{e923}";
const CLOSE: &str = "\u{e8bb}";

fn glyph(glyph: &'static str, size: Pixels) -> Div {
    div()
        .font_family("Segoe MDL2 Assets")
        .text_size(size)
        .line_height(size)
        .child(glyph)
}

/// Un disco medio claro y medio oscuro.
fn theme_button(look: &Look, cx: &mut Context<Desk>) -> Stateful<Div> {
    let dark = look.dark;
    let half = look.px(8.0);
    let color = look.colors.soft;
    look.control("theme-now", tr!(es: "Tema oscuro", en: "Dark theme"))
        .role(Role::Switch)
        .aria_toggled(if dark {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        })
        .occlude()
        .mr(look.px(10.0))
        .p(look.px(7.0))
        .hover(|it| it.bg(look.colors.hover))
        .child(
            div()
                .size(half * 2.0)
                .rounded_full()
                .border(look.px(1.5))
                .border_color(color)
                .overflow_hidden()
                .flex()
                .when(!dark, |disc| disc.justify_end())
                .child(div().h_full().w(half - look.px(1.5)).bg(color).map(|it| {
                    if dark {
                        it.rounded_l_full()
                    } else {
                        it.rounded_r_full()
                    }
                })),
        )
        .on_click(cx.listener(move |this, _, _, cx| {
            let theme = if dark { Theme::Light } else { Theme::Dark };
            this.options
                .update(cx, |options, cx| options.set_theme(theme, cx));
        }))
}

/// Windows los reconoce por su sitio: así salen también sus ventanas divididas al pasar por «Maximizar».
fn window_buttons(look: &Look, running: &Arc<RunningApps>, window: &Window) -> [AnyElement; 3] {
    let (size, name) = if window.is_maximized() {
        (RESTORE, tr!(es: "Restaurar", en: "Restore"))
    } else {
        (MAXIMIZE, tr!(es: "Maximizar", en: "Maximize"))
    };
    let all = [
        (
            WindowControlArea::Min,
            MINIMIZE,
            tr!(es: "Minimizar", en: "Minimize"),
        ),
        (WindowControlArea::Max, size, name),
        (
            WindowControlArea::Close,
            CLOSE,
            tr!(es: "Cerrar", en: "Close"),
        ),
    ];
    all.map(|(area, drawing, name)| {
        let (over, on_over) = if area == WindowControlArea::Close {
            (rgb(0xc42b1c).into(), gpui::white())
        } else {
            (look.colors.hover, look.colors.text)
        };
        let running = running.clone();
        div()
            .id(drawing)
            .role(Role::Button)
            .aria_label(name)
            .window_control_area(area)
            .occlude()
            .w(px(46.0))
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .hover(move |it| it.bg(over).text_color(on_over))
            .child(glyph(drawing, px(10.0)))
            .on_a11y_action(accesskit::Action::Click, move |_, window, cx| match area {
                WindowControlArea::Min => window.minimize_window(),
                WindowControlArea::Max => window.zoom_window(),
                _ => {
                    if leave(&running, cx) {
                        window.remove_window();
                    }
                }
            })
            .into_any_element()
    })
}

impl Render for Desk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let told = cx.global::<Told>().0.clone();
        let can_close = told.is_some();
        let notice = told.or_else(|| self.updating.read(cx).question());
        let needed = notice.as_ref().map_or(0.0, Notice::height);
        if cx.global::<Appearance>().notice != needed {
            cx.global_mut::<Appearance>().notice = needed;
        }
        let look = &Look::frame(window, cx);
        let room = Look::new(window, cx);
        self.slide.is_moving(window);
        let section: AnyView = match self.section {
            Section::Apps => self.apps.clone().into(),
            Section::Parts => self.parts.clone().into(),
            Section::Status => self.status.clone().into(),
            Section::Options => self.options.clone().into(),
        };
        div()
            .id("desk")
            .track_focus(&self.focus)
            .on_action(cx.listener(|_, _: &NextControl, window, cx| window.focus_next(cx)))
            .on_action(cx.listener(|_, _: &PreviousControl, window, cx| window.focus_prev(cx)))
            .on_action(cx.listener(|this, _: &Dismiss, _, cx| this.dismiss(cx)))
            .on_action(cx.listener(|this, _: &NextSection, window, cx| this.step(true, window, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousSection, window, cx| this.step(false, window, cx)),
            )
            .on_action(cx.listener(|this, _: &NewerPart, _, cx| this.step_part(false, cx)))
            .on_action(cx.listener(|this, _: &OlderPart, _, cx| this.step_part(true, cx)))
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(look.colors.surface)
            .text_color(look.colors.text)
            .font_family(look.font.clone())
            .text_size(look.px(15.0))
            // Se pinta antes que la barra y el pie, pero con el tabulador va entre los dos.
            .child(
                div()
                    .absolute()
                    .left(px(room.left))
                    .top(look.px(TOP) + px(room.above))
                    .w(room.px(WIDTH))
                    .h(room.px(BODY))
                    .text_size(room.px(15.0))
                    .id("section")
                    .tab_group()
                    .tab_index(1)
                    .role(Role::TabPanel)
                    .aria_label(self.section.name())
                    .child(section),
            )
            .child(
                div()
                    .id("top")
                    .tab_group()
                    .tab_index(0)
                    .absolute()
                    .top_0()
                    .left_0()
                    .w_full()
                    .child(self.top(look, window, cx)),
            )
            .child(
                div()
                    .id("foot")
                    .tab_group()
                    .tab_index(2)
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .w_full()
                    .children(notice.map(|notice| self.notice(look, notice, can_close)))
                    .child(div().h(look.px(FOOT)).child(self.updating.clone())),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::Language;
    use cad2bambu_core::lang::use_in_this_thread;

    #[test]
    fn opening_says_nothing_when_there_is_nothing_to_say() {
        assert_eq!(after_update(None, &[], &[]), None);
    }

    #[test]
    fn what_could_not_be_read_or_reopened_is_told_after_the_outcome() {
        let _language = use_in_this_thread(Language::Es);
        let [more, warning] = ["Abre Claude.", "Tema ilegible."].map(String::from);
        let (more, warnings) = ([more], [warning]);
        let plain = after_update(None, &more, &warnings).unwrap();
        assert_eq!(plain, Notice::bad("Abre Claude. Tema ilegible.", ""));
        let done = after_update(Some(Outcome::Installed), &more, &warnings).unwrap();
        assert!(!done.bad && done.message.contains(env!("CARGO_PKG_VERSION")));
        assert!(done.detail.starts_with("Abre Claude. Ya puedes"));
        assert!(done.detail.ends_with("Tema ilegible."));
        for outcome in [Outcome::NotInstalled, Outcome::Unfinished] {
            assert!(after_update(Some(outcome), &[], &[]).unwrap().bad);
        }
    }
}
