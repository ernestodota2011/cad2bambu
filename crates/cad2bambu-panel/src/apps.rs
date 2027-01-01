//! «Conexiones»: cada app es una bobina, y las conectadas alimentan el cabezal.

use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::{CoreError, tr};
use cad2bambu_setup::connections::{AppConnection, AppFamily, ConnectionState};
use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Div, Hsla, Role, Window, div};

use crate::art::{self, Camera, Pen, curve};
use crate::background;
use crate::figure::{Figure, Glide};
use crate::logic;
use crate::look::{Look, MARGIN};
use crate::notice::{Notice, tell};
use crate::scene::extent;
use crate::solids;
use crate::texts;

const PRINTER: [f32; 2] = [800.0, 486.0];
const PRINTER_SCALE: f32 = 1.5;
const SPOOL_X: f32 = 486.0;
const SPOOL_SCALE: f32 = 1.12;
const ROW: f32 = 132.0;
/// Hasta dónde llega el filamento de una conexión rota.
const CUT: f32 = 0.38;

fn row_y(at: usize) -> f32 {
    186.0 + at as f32 * ROW
}

struct Row {
    spool: Figure,
    /// Cuánto de su filamento llega hacia el cabezal.
    strand: Glide,
    /// Qué se está haciendo con esta app.
    busy: Option<String>,
}

/// El filamento de una app, de su bobina al cabezal.
struct Strand {
    along: Vec<[f32; 2]>,
    color: Hsla,
    /// Por dónde iría entero, si su conexión está rota.
    lost: Vec<[f32; 2]>,
}

pub struct Apps {
    all: Option<Vec<AppConnection>>,
    rows: [Row; 3],
    printer: Figure,
    /// Cuántos tramos lleva impresos el cabezal.
    printed: usize,
}

impl Apps {
    pub fn new(_: &mut Context<Self>) -> Self {
        let empty = Arc::new(solids::standing_spool(false));
        Self {
            all: None,
            rows: [0, 1, 2].map(|_| Row {
                spool: Figure::new(empty.clone(), Vec::new()),
                strand: Glide::still(0.0, Duration::from_millis(900)),
                busy: None,
            }),
            printer: Figure::new(Arc::new(solids::printing(0)), Vec::new()),
            printed: 0,
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        if self.rows.iter().any(|row| row.busy.is_some()) {
            return;
        }
        let read = background::run(logic::connections);
        cx.spawn(async move |this, cx| {
            let read = read.await;
            let _ = this.update(cx, |this, cx| match read {
                Ok(all) => this.take(all, cx),
                Err(why) => tell(why, cx),
            });
        })
        .detach();
    }

    fn take(&mut self, all: Vec<AppConnection>, cx: &mut Context<Self>) {
        for (row, app) in self.rows.iter_mut().zip(&all) {
            let part = match app.state {
                ConnectionState::Connected => 1.0,
                ConnectionState::Broken => CUT,
                ConnectionState::NotConnected => 0.0,
            };
            if row.strand.to() != part {
                row.strand.go(row.strand.now(), part, cx);
            }
            let full = app.installed || app.state != ConnectionState::NotConnected;
            row.spool.show(Arc::new(solids::standing_spool(full)));
        }
        self.all = Some(all);
        cx.notify();
    }

    fn change(
        &mut self,
        at: usize,
        label: String,
        connects: bool,
        work: fn(AppFamily) -> Result<Vec<CoreError>, CoreError>,
        cx: &mut Context<Self>,
    ) {
        if self.rows[at].busy.is_some() {
            return;
        }
        self.rows[at].busy = Some(label);
        cx.notify();
        let family = AppFamily::ALL[at];
        let done = background::run(move || {
            let problems = work(family)?;
            Ok((problems, logic::connections()))
        });
        cx.spawn(async move |this, cx| {
            let done = done.await;
            let _ = this.update(cx, |this, cx| {
                this.rows[at].busy = None;
                cx.notify();
                match done {
                    Ok((problems, all)) => {
                        tell(changed(family, connects, &problems), cx);
                        match all {
                            Ok(all) => this.take(all, cx),
                            Err(why) => tell(why, cx),
                        }
                    }
                    Err(why) => tell(why, cx),
                }
            });
        })
        .detach();
    }

    fn copy(cx: &mut Context<Self>) {
        let data = background::run(logic::connection_data);
        cx.spawn(async move |_, cx| {
            let data = data.await;
            cx.update(|cx| match data {
                Ok(data) => {
                    cx.write_to_clipboard(ClipboardItem::new_string(data));
                    tell(
                        Notice::new(
                            tr!(es: "Datos copiados.", en: "Details copied."),
                            tr!(
                                es: "Pégalos en los ajustes de MCP de tu app.",
                                en: "Paste them into the MCP settings of your app.",
                            ),
                        ),
                        cx,
                    );
                }
                Err(why) => tell(why, cx),
            });
        })
        .detach();
    }

    fn row(&self, look: &Look, at: usize, app: &AppConnection, cx: &mut Context<Self>) -> Div {
        let broken = app.state == ConnectionState::Broken;
        let absent = !app.installed && app.state == ConnectionState::NotConnected;
        let (state, color) = match app.state {
            ConnectionState::Connected => (tr!(es: "Conectada", en: "Connected"), look.colors.good),
            ConnectionState::Broken => (
                tr!(es: "Hay que repararla", en: "Needs a repair"),
                look.colors.warning,
            ),
            ConnectionState::NotConnected if absent => (
                tr!(es: "No está en esta PC", en: "Not on this PC"),
                look.colors.soft,
            ),
            ConnectionState::NotConnected => (
                tr!(es: "Sin conectar", en: "Not connected"),
                look.colors.soft,
            ),
        };
        let why = app.detail.clone().filter(|_| broken).map(|detail| {
            look.link(("why", at), tr!(es: "Ver por qué", en: "See why"))
                .text_size(look.px(14.0))
                .on_click(move |_, _, cx| tell(Notice::bad(detail.clone(), ""), cx))
        });
        let name = texts::family(app.family);
        let about = format!("{name}: {state}");
        div()
            .child(
                look.at(MARGIN, row_y(at) - 27.0)
                    .w(look.px(215.0))
                    .child(
                        look.strong(23.0)
                            .id(("app", at))
                            .role(Role::Label)
                            .aria_value(about)
                            .whitespace_nowrap()
                            .child(name),
                    )
                    .child(
                        div()
                            .mt(look.px(3.0))
                            .flex()
                            .gap(look.px(8.0))
                            .whitespace_nowrap()
                            .text_color(color)
                            .child(state)
                            .children(why),
                    ),
            )
            .when(!absent, |row| {
                row.child(
                    look.at(266.0, row_y(at) - 20.0)
                        .child(self.button(look, at, app, cx)),
                )
            })
    }

    fn button(
        &self,
        look: &Look,
        at: usize,
        app: &AppConnection,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<Div> {
        // Siempre con el mismo nombre interno: así el teclado sigue en él cuando cambia de acción.
        let id = ("act", at);
        if let Some(busy) = &self.rows[at].busy {
            return look.busy(id, busy.clone());
        }
        match app.state {
            ConnectionState::Connected => look
                .button(id, tr!(es: "Desconectar", en: "Disconnect"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let label = tr!(es: "Desconectando…", en: "Disconnecting…");
                    this.change(at, label, false, logic::disconnect, cx);
                })),
            ConnectionState::Broken => look
                .main_button(id, tr!(es: "Reparar", en: "Repair"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let label = tr!(es: "Reparando…", en: "Repairing…");
                    this.change(at, label, true, logic::connect, cx);
                })),
            ConnectionState::NotConnected => look
                .main_button(id, tr!(es: "Conectar", en: "Connect"))
                .on_click(cx.listener(move |this, _, _, cx| {
                    let label = tr!(es: "Conectando…", en: "Connecting…");
                    this.change(at, label, true, logic::connect, cx);
                })),
        }
    }

    fn connected(&self) -> Vec<AppFamily> {
        let all = self.all.iter().flatten();
        all.filter(|app| app.state == ConnectionState::Connected)
            .map(|app| app.family)
            .collect()
    }

    fn title(&self) -> String {
        if self.all.is_none() {
            return tr!(es: "Comprobando…", en: "Checking…");
        }
        match self.connected().as_slice() {
            [] => tr!(es: "Conecta tu primera app", en: "Connect your first app"),
            [one] => {
                let name = texts::family(*one);
                let verb = if *one == AppFamily::OpenAi {
                    "diseñan"
                } else {
                    "diseña"
                };
                tr!(es: "{name} ya {verb} piezas", en: "{name} can design parts")
            }
            [_, _] => tr!(
                es: "Dos de tus apps ya diseñan piezas",
                en: "Two of your apps can design parts",
            ),
            _ => tr!(
                es: "Tus tres apps ya diseñan piezas",
                en: "Your three apps can design parts",
            ),
        }
    }

    fn strands(&self, look: &Look) -> impl IntoElement + use<> {
        let colors = look.colors;
        let [ember, darker] = look.colors.strands();
        let scale = look.scale;
        let states: Vec<_> = self
            .all
            .iter()
            .flatten()
            .map(|app| app.state.clone())
            .collect();
        let parts = [0, 1, 2].map(|at| self.rows[at].strand.now());
        let printed = self.printed;
        let camera = printer_camera();
        let mut band = 0;
        let strands: Vec<Strand> = states
            .iter()
            .enumerate()
            .map(|(at, state)| {
                // Sale de lo alto de su bobina. Las de más arriba entran por la derecha: no se cruzan.
                let from = [SPOOL_X + 2.0, row_y(at) - 40.0];
                let [x, y] = camera.on_plate(solids::head_inlet(printed, 2 - at));
                let to = [PRINTER[0] + x, PRINTER[1] + y - 5.0];
                let ends = [
                    from,
                    [from[0] + 110.0, from[1] - 22.0],
                    [to[0] - 4.0, to[1] - 190.0],
                    to,
                ];
                let color = match state {
                    ConnectionState::Connected => {
                        band += 1;
                        if band % 2 == 1 { ember } else { darker }
                    }
                    _ => ember,
                };
                let lost = if *state == ConnectionState::Broken {
                    curve(ends, 1.0)
                } else {
                    Vec::new()
                };
                Strand {
                    along: curve(ends, parts[at]),
                    color,
                    lost,
                }
            })
            .collect();
        art::drawing([0.0; 2], printer_camera(), move |pen: &mut Pen| {
            let grown = |along: &[[f32; 2]]| -> Vec<_> {
                along.iter().map(|at| at.map(|side| side * scale)).collect()
            };
            for Strand { along, color, lost } in &strands {
                // Lo que falta de una conexión rota, a puntos.
                let skipped = (CUT * 60.0) as usize + 3;
                for at in grown(lost).iter().skip(skipped).step_by(2) {
                    pen.dot(*at, 1.5 * scale, colors.outline);
                }
                pen.strand(
                    &grown(along),
                    5.0 * scale,
                    *color,
                    gpui::white().opacity(0.4),
                );
                if !lost.is_empty()
                    && let Some(end) = grown(along).last()
                {
                    pen.dot(*end, 4.5 * scale, colors.warning);
                }
            }
        })
    }
}

fn printer_camera() -> Camera {
    Camera {
        scale: PRINTER_SCALE,
        center: [0.0; 2],
    }
}

fn changed(family: AppFamily, connects: bool, problems: &[CoreError]) -> Notice {
    if !problems.is_empty() {
        let joined = |part: fn(&CoreError) -> &String| {
            let all: Vec<_> = problems.iter().map(|why| part(why).as_str()).collect();
            all.join(" ")
        };
        return Notice::bad(joined(|why| &why.message), joined(|why| &why.remedy));
    }
    let name = texts::family(family);
    Notice::new(
        if connects {
            tr!(es: "{name}: conexión guardada.", en: "{name}: connection saved.")
        } else {
            tr!(es: "{name}: conexión quitada.", en: "{name}: connection removed.")
        },
        tr!(
            es: "Cierra la app por completo, también junto al reloj de Windows, y vuelve a abrirla para que vea el cambio.",
            en: "Close the app completely, also next to the Windows clock, and open it again so it sees the change.",
        ),
    )
}

impl Render for Apps {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = &Look::new(window, cx);
        let device = window.scale_factor();
        let states: Vec<_> = self
            .all
            .iter()
            .flatten()
            .map(|app| app.state.clone())
            .collect();

        let mut moving = false;
        for row in &mut self.rows {
            moving |= row.strand.is_moving(window);
        }
        // El cabezal imprime su tramo cuando el filamento ya llegó.
        let connected = self.connected().len();
        if !moving && self.all.is_some() && self.printed != connected {
            self.printed = connected;
            self.printer.show(Arc::new(solids::printing(connected)));
        }

        let printer = Camera {
            scale: PRINTER_SCALE * look.scale,
            center: [0.0; 2],
        };
        self.printer.paint_with(look.colors.of_solids());
        self.printer.keep(
            printer.scale * device,
            |this: &mut Self| Some(&mut this.printer),
            window,
            cx,
        );

        let [low, high] = extent(self.rows[0].spool.bounds());
        let spools = Camera {
            scale: SPOOL_SCALE * look.scale,
            center: [0, 1].map(|side| (low[side] + high[side]) / 2.0),
        };
        for at in 0..self.rows.len() {
            let connected = states.get(at) != Some(&ConnectionState::NotConnected);
            let row = &mut self.rows[at];
            row.spool.paint_with(look.colors.of_spool(connected));
            row.spool.keep(
                spools.scale * device,
                move |this: &mut Self| Some(&mut this.rows[at].spool),
                window,
                cx,
            );
        }

        let middle = PRINTER.map(|side| side * look.scale);
        let on_printer = move |[x, y]: [f32; 2]| [middle[0] + x, middle[1] + y];
        let colors = look.colors;
        let pictures = self.rows.iter().enumerate().filter_map(|(at, row)| {
            let middle = [SPOOL_X, row_y(at)].map(|side| side * look.scale);
            let place = move |[x, y]: [f32; 2]| [middle[0] + x, middle[1] + y];
            row.spool.picture(spools, device, place)
        });
        let pictures: Vec<_> = pictures.collect();
        let rows: Vec<_> = self.all.iter().flatten().enumerate().collect();
        let rows: Vec<_> = rows
            .into_iter()
            .map(|(at, app)| self.row(look, at, app, cx))
            .collect();
        div()
            .size_full()
            .child(art::drawing(middle, printer, move |pen| pen.plate(colors)))
            .children(self.printer.picture(printer, device, on_printer))
            .when(self.all.is_some(), |it| it.children(pictures))
            .child(self.strands(look))
            .child(look.heading(
                self.title(),
                tr!(
                    es: "Pídele una pieza con tus palabras. Sin claves ni contraseñas.",
                    en: "Ask for a part in your own words. No keys or passwords.",
                ),
            ))
            .children(rows)
            .child(
                look.at(MARGIN, 602.0)
                    .flex()
                    .gap(look.px(8.0))
                    .text_size(look.px(14.5))
                    .whitespace_nowrap()
                    .child(div().text_color(look.colors.soft).child(tr!(
                        es: "¿Usas otra app compatible con MCP?",
                        en: "Do you use another MCP app?",
                    )))
                    .child(
                        look.link(
                            "copy",
                            tr!(es: "Copiar datos de conexión", en: "Copy connection details"),
                        )
                        .on_click(cx.listener(|_, _, _, cx| Self::copy(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::use_in_this_thread;
    use cad2bambu_core::{ErrorCode, Language};

    #[test]
    fn what_could_not_change_is_told_whole() {
        let _language = use_in_this_thread(Language::Es);
        let fine = changed(AppFamily::Claude, true, &[]);
        assert_eq!(fine.message, "Claude: conexión guardada.");
        assert!(!fine.bad && !fine.detail.is_empty());
        let why = |what: &str| CoreError::new(ErrorCode::ConfigError, what, what);
        let bad = changed(AppFamily::Claude, true, &[why("Uno."), why("Dos.")]);
        assert_eq!(bad, Notice::bad("Uno. Dos.", "Uno. Dos."));
    }

    #[test]
    fn the_printer_and_the_spools_do_not_touch() {
        let [x, _] = printer_camera().on_plate([0.0; 3]);
        let [low, high] = extent(solids::standing_spool(true).bounds());
        let spool = (high[0] - low[0]) / 2.0 * SPOOL_SCALE;
        assert!(SPOOL_X + spool < PRINTER[0] + x + 12.0);
    }
}
