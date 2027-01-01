//! «Estado»: lo que cad2bambu necesita, como tres capas que encajan cuando no falta nada.

use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::tr;
use gpui::prelude::*;
use gpui::{Context, Div, Role, Window, div};

use crate::art::{self, Camera};
use crate::background;
use crate::components::{self, Component, ComponentStatus};
use crate::figure::{Figure, Glide};
use crate::logic;
use crate::look::Look;
use crate::notice::{Notice, tell};
use crate::scene::PLATE_MM;
use crate::solids::{self, LAYER_HIGH, LAYER_SIDE};

const ALL: [Component; 3] = [Component::Designer, Component::BambuStudio, Component::Disk];
/// Dónde queda la capa del medio.
const MIDDLE: [f32; 2] = [272.0, 356.0];
const SCALE: f32 = 1.62;
/// Cuánto se separan las capas mientras falta alguna, en milímetros.
const APART: f32 = 74.0;
const ROWS: [f32; 3] = [196.0, 336.0, 476.0];

fn name(component: Component) -> String {
    match component {
        Component::Designer => tr!(es: "Motor de diseño 3D", en: "3D design engine"),
        Component::BambuStudio => "Bambu Studio".into(),
        Component::Disk => tr!(es: "Espacio en disco", en: "Disk space"),
    }
}

fn when_ready(component: Component) -> String {
    match component {
        Component::Designer => tr!(
            es: "Listo, crea la pieza que describes",
            en: "Ready, creates the part you describe",
        ),
        Component::BambuStudio => tr!(
            es: "Listo, prepara la pieza para tu P2S",
            en: "Ready, prepares the part for your P2S",
        ),
        Component::Disk => tr!(es: "Hay suficiente", en: "There is enough"),
    }
}

async fn check(component: Component) -> Result<ComponentStatus, cad2bambu_core::CoreError> {
    let status = background::run(move || Ok(logic::component(component))).await?;
    if component != Component::Designer {
        return Ok(status);
    }
    background::wait(async move { Ok(components::with_downloads(status).await) }).await
}

struct Layer {
    status: Option<ComponentStatus>,
    busy: Option<String>,
    drawn: Figure,
}

pub struct Status {
    layers: [Layer; 3],
    /// De 0, encajadas, a 1, separadas.
    apart: Glide,
}

impl Status {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            layers: [0, 1, 2].map(|at| Layer {
                status: None,
                busy: None,
                drawn: Figure::new(Arc::new(solids::layer(at)), Vec::new()),
            }),
            apart: Glide::still(1.0, Duration::from_millis(650)),
        }
    }

    pub fn load(&mut self, cx: &mut Context<Self>) {
        for at in 0..ALL.len() {
            if self.layers[at].status.is_none() {
                self.check(at, false, cx);
            }
        }
    }

    /// Sus textos están en el idioma anterior.
    pub fn forget(&mut self) {
        for layer in &mut self.layers {
            layer.status = None;
        }
    }

    fn settle(&mut self, cx: &mut Context<Self>) {
        let whole = self.layers.iter().all(Layer::is_ready);
        let to = if whole { 0.0 } else { 1.0 };
        if self.apart.to() != to {
            self.apart.go(self.apart.now(), to, cx);
        }
        cx.notify();
    }

    fn check(&mut self, at: usize, asked: bool, cx: &mut Context<Self>) {
        if self.layers[at].busy.is_some() {
            return;
        }
        self.layers[at].busy = Some(tr!(es: "Comprobando…", en: "Checking…"));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let status = check(ALL[at]).await;
            let _ = this.update(cx, |this, cx| {
                this.layers[at].busy = None;
                match status {
                    Ok(status) => {
                        if asked {
                            tell(told(ALL[at], &status), cx);
                        }
                        this.layers[at].status = Some(status);
                    }
                    Err(why) => tell(why, cx),
                }
                this.settle(cx);
            });
        })
        .detach();
    }

    fn repair(&mut self, at: usize, cx: &mut Context<Self>) {
        if self.layers[at].busy.is_some() {
            return;
        }
        self.layers[at].busy = Some(tr!(es: "Reparando…", en: "Repairing…"));
        cx.notify();
        let repair = background::run(move || logic::repair(ALL[at]));
        cx.spawn(async move |this, cx| {
            let why = repair.await.err();
            if why.is_none() {
                // `setup` repara más de una cosa a la vez.
                for (at, component) in ALL.into_iter().enumerate() {
                    let status = check(component).await;
                    let _ = this.update(cx, |this, cx| {
                        match status {
                            Ok(status) => this.layers[at].status = Some(status),
                            Err(why) => tell(why, cx),
                        }
                        cx.notify();
                    });
                }
            }
            let _ = this.update(cx, |this, cx| {
                this.layers[at].busy = None;
                if let Some(why) = why {
                    tell(why, cx);
                }
                this.settle(cx);
            });
        })
        .detach();
    }

    fn heading(&self, look: &Look) -> Div {
        let missing = self
            .layers
            .iter()
            .filter(|layer| layer.is_missing())
            .count();
        let waiting = self.layers.iter().any(|layer| layer.status.is_none());
        let (title, note) = match missing {
            0 if waiting => (
                tr!(es: "Revisando esta PC", en: "Checking this PC"),
                tr!(es: "Tarda unos segundos.", en: "It takes a few seconds."),
            ),
            0 => (
                tr!(es: "Todo en su sitio", en: "Everything in place"),
                tr!(
                    es: "cad2bambu tiene todo lo que necesita en esta PC.",
                    en: "cad2bambu has everything it needs on this PC.",
                ),
            ),
            _ => (
                if missing == 1 {
                    tr!(es: "Falta una capa", en: "One layer is missing")
                } else {
                    tr!(es: "Faltan {missing} capas", en: "{missing} layers are missing")
                },
                tr!(
                    es: "Pulsa «Reparar» en lo que falta.",
                    en: "Press \"Repair\" on what is missing.",
                ),
            ),
        };
        look.heading(title, note)
    }

    fn row(&self, look: &Look, at: usize, cx: &mut Context<Self>) -> Div {
        let (component, layer) = (ALL[at], &self.layers[at]);
        let name = name(component);
        let (state, color) = match &layer.status {
            None => (tr!(es: "Comprobando…", en: "Checking…"), look.colors.soft),
            Some(status) if status.ready => (when_ready(component), look.colors.good),
            Some(_) => (
                tr!(es: "Necesita atención", en: "Needs attention"),
                look.colors.warning,
            ),
        };
        let why = layer
            .status
            .as_ref()
            .filter(|status| !status.ready)
            .map(|status| {
                let notice = told(component, status);
                look.link(("why", at), tr!(es: "Ver por qué", en: "See why"))
                    .on_click(move |_, _, cx| tell(notice.clone(), cx))
            });
        let id = ("act", at);
        let button = match &layer.busy {
            Some(busy) => look.busy(id, busy.clone()),
            None if layer.is_missing() => look
                .main_button(id, tr!(es: "Reparar", en: "Repair"))
                .on_click(cx.listener(move |this, _, _, cx| this.repair(at, cx))),
            None => look
                .button(id, tr!(es: "Comprobar", en: "Check"))
                .on_click(cx.listener(move |this, _, _, cx| this.check(at, true, cx))),
        };
        let about = format!("{name}: {state}");
        look.at(580.0, ROWS[at] - 25.0)
            .w(look.px(452.0))
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .child(
                        look.strong(21.0)
                            .id(("component", at))
                            .role(Role::Label)
                            .aria_value(about)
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
            .child(button)
    }
}

impl Layer {
    fn is_ready(&self) -> bool {
        self.status.as_ref().is_some_and(|status| status.ready)
    }

    fn is_missing(&self) -> bool {
        self.status.as_ref().is_some_and(|status| !status.ready)
    }
}

fn told(component: Component, status: &ComponentStatus) -> Notice {
    match &status.problem {
        Some(problem) => Notice::bad(problem.clone(), status.steps.join(" ")),
        None => {
            let name = name(component);
            Notice::new(tr!(es: "{name}: está bien.", en: "{name}: all good."), "")
        }
    }
}

/// A qué altura va cada capa, contando desde la del medio.
fn lifted(at: usize, apart: f32) -> f32 {
    (1.0 - at as f32) * (LAYER_HIGH + APART * apart)
}

/// El borde de una capa visto desde la cámara.
fn outline(lift: f32) -> [[f32; 3]; 6] {
    let half = LAYER_SIDE / 2.0;
    let [low, high] = [PLATE_MM / 2.0 - half, PLATE_MM / 2.0 + half];
    let (floor, top) = (lift, lift + LAYER_HIGH);
    [
        [low, low, floor],
        [high, low, floor],
        [high, high, floor],
        [high, high, top],
        [low, high, top],
        [low, low, top],
    ]
}

impl Render for Status {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let look = &Look::new(window, cx);
        let device = window.scale_factor();
        self.apart.is_moving(window);
        let apart = self.apart.now();
        let camera = Camera {
            scale: SCALE * look.scale,
            center: [0.0; 2],
        };
        for at in 0..self.layers.len() {
            let drawn = &mut self.layers[at].drawn;
            drawn.paint_with(look.colors.of_solids());
            drawn.keep(
                camera.scale * device,
                move |this: &mut Self| Some(&mut this.layers[at].drawn),
                window,
                cx,
            );
        }

        let middle = MIDDLE.map(|side| side * look.scale);
        // De abajo arriba: cada capa tapa a la que tiene debajo.
        let pictures = self
            .layers
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(at, layer)| {
                let up = camera.on_plate([PLATE_MM / 2.0, PLATE_MM / 2.0, lifted(at, apart)])[1];
                let place = move |[x, y]: [f32; 2]| [middle[0] + x, middle[1] + y + up];
                layer
                    .is_ready()
                    .then(|| layer.drawn.picture(camera, device, place))?
            });
        let pictures: Vec<_> = pictures.collect();

        let (colors, scale) = (look.colors, look.scale);
        let states: Vec<_> = self
            .layers
            .iter()
            .map(|layer| (layer.is_ready(), layer.is_missing()))
            .collect();
        let lines = art::drawing(middle, camera, move |pen| {
            for (at, (ready, missing)) in states.iter().enumerate() {
                let lift = lifted(at, apart);
                if !ready {
                    let color = if *missing {
                        colors.warning
                    } else {
                        colors.outline
                    };
                    let edge = outline(lift).map(|corner| camera.on_plate(corner));
                    pen.dashed(&edge, 1.6 * scale, 7.0 * scale, color);
                }
                // De la esquina derecha de la capa a su fila.
                let corner = [
                    PLATE_MM / 2.0 + LAYER_SIDE / 2.0,
                    PLATE_MM / 2.0 + LAYER_SIDE / 2.0,
                    lift + LAYER_HIGH / 2.0,
                ];
                let from = pen.camera.on_plate(corner);
                let to = [(562.0 - MIDDLE[0]) * scale, (ROWS[at] - MIDDLE[1]) * scale];
                let elbow = [to[0] - 22.0 * scale, to[1]];
                pen.line(
                    [from[0] + 6.0 * scale, from[1]],
                    elbow,
                    scale,
                    colors.outline,
                );
                pen.line(elbow, to, scale, colors.outline);
                pen.dot(
                    [from[0] + 6.0 * scale, from[1]],
                    2.6 * scale,
                    colors.outline,
                );
            }
        });
        div()
            .size_full()
            .children(pictures)
            .child(lines)
            .child(self.heading(look))
            .children([0, 1, 2].map(|at| self.row(look, at, cx)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_layers_touch_and_open_ones_do_not() {
        assert_eq!(lifted(0, 0.0) - lifted(1, 0.0), LAYER_HIGH);
        assert_eq!(lifted(1, 0.0) - lifted(2, 0.0), LAYER_HIGH);
        assert!(lifted(0, 1.0) - lifted(1, 1.0) > LAYER_HIGH * 3.0);
    }

    #[test]
    fn a_missing_part_tells_how_to_fix_it() {
        let missing = ComponentStatus {
            ready: false,
            problem: Some("Falta.".into()),
            steps: vec!["Uno.".into(), "Dos.".into()],
        };
        assert_eq!(
            told(Component::Disk, &missing),
            Notice::bad("Falta.", "Uno. Dos.")
        );
    }
}
