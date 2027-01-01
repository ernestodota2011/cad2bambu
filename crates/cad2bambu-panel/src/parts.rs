use std::cell::Cell;
use std::collections::VecDeque;
use std::ops::Range;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cad2bambu_core::history::{RecentPiece, recent_pieces};
use cad2bambu_core::{CoreError, tr};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, Context, CursorStyle, Div, Hsla, KeyBinding, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, RenderImage, Role,
    ScrollStrategy, SharedString, Stateful, UniformListScrollHandle, Window, accesskit, actions,
    canvas, div, img, px, relative, text, uniform_list,
};

use crate::art::{self, Camera, Pen};
use crate::background;
use crate::figure::{Figure, Glide, forget};
use crate::logic;
use crate::look::{Look, MARGIN};
use crate::model::{self, Model};
use crate::notice::{hush, tell};
use crate::pieces::{self, PieceCard, SHOWN};
use crate::scene;
use crate::texts;

actions!(parts, [NewerPart, OlderPart, LayerBelow, LayerAbove]);

/// Más que las que caben a la vez en la lista: al volver a una reciente no se lee otra vez del disco.
const KEPT_PICTURES: usize = 24;
const APPROACH: Duration = Duration::from_millis(280);

const SCENE: [f32; 2] = [752.0, 524.0];
const MIDDLE: [f32; 2] = [376.0, 322.0];
const ROW: f32 = 78.0;
const SMALL: [f32; 2] = [84.0, 62.0];
const RULER: f32 = 240.0;
const RULER_KEYS: &str = "Layers";

/// La placa entera a lo ancho de la escena.
const WHOLE_PLATE: Camera = Camera {
    scale: 1.95,
    center: [0.0; 2],
};

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", NewerPart, None),
        KeyBinding::new("down", OlderPart, None),
        KeyBinding::new("left", LayerBelow, Some(RULER_KEYS)),
        KeyBinding::new("right", LayerAbove, Some(RULER_KEYS)),
    ]);
}

struct Part {
    card: PieceCard,
    found: RecentPiece,
}

impl Part {
    fn strand(&self) -> Vec<(f32, Hsla)> {
        let used = &self.found.manifest.summary.filaments;
        let known = |color: &str| art::filament(color).map(art::paint);
        if used.iter().any(|filament| filament.used_grams > 0.0) {
            used.iter()
                .filter_map(|f| Some((f.used_grams as f32, known(&f.hex_color)?)))
                .collect()
        } else {
            let colors = self.card.colors.iter();
            colors.filter_map(|c| Some((1.0, known(c)?))).collect()
        }
    }

    fn colors(&self) -> Vec<[u8; 3]> {
        let colors = self.card.colors.iter();
        colors
            .map(|color| art::filament(color).unwrap_or([128; 3]))
            .collect()
    }

    fn layers(&self) -> Option<Layers> {
        let height = texts::layer_height(&self.found.manifest.printer.process_profile_name)?;
        let count = (self.card.size_mm?[2] / height).round() as u32;
        (count > 0).then_some((count, height))
    }
}

/// `None` mientras se lee o si no se pudo: su sitio queda vacío y la pieza se puede abrir igual.
type Picture = Option<Arc<RenderImage>>;

/// La pieza elegida sobre la placa y de cerca.
struct Shown {
    figure: Figure,
    near: Camera,
}

impl Shown {
    fn new(model: Model, colors: Vec<[u8; 3]>) -> Self {
        let [low, high] = scene::extent(model.bounds());
        let fits = (510.0 / (high[0] - low[0])).min(330.0 / (high[1] - low[1]));
        Self {
            near: Camera {
                scale: fits.clamp(WHOLE_PLATE.scale, 14.0),
                center: [0, 1].map(|at| (low[at] + high[at]) / 2.0),
            },
            figure: Figure::new(Arc::new(model), colors),
        }
    }
}

enum Stage {
    Reading,
    Ready(Box<Shown>),
    /// El proyecto no se pudo leer: se enseña su vista guardada, sin escala.
    Flat(Picture),
}

/// Cuántas capas tiene una pieza y cuánto mide cada una.
type Layers = (u32, f64);

pub struct Parts {
    all: Option<Arc<[Part]>>,
    /// La pieza que se está viendo y lo que ya se pudo dibujar de ella.
    shown: Option<(String, Stage)>,
    /// Si al terminar de leerla se imprime ante la persona. Recorriendo la lista con el teclado, no.
    prints: bool,
    /// De 0, la placa entera, a 1, la pieza de cerca.
    approach: Glide,
    /// La capa hasta la que se está viendo. `None`, entera.
    layer: Option<u32>,
    dragging: bool,
    over_ruler: bool,
    small: VecDeque<(String, Picture)>,
    list: UniformListScrollHandle,
}

impl Parts {
    pub fn new(_: &mut Context<Self>) -> Self {
        Self {
            all: None,
            shown: None,
            prints: true,
            approach: Glide::still(0.0, APPROACH),
            layer: None,
            dragging: false,
            over_ruler: false,
            small: VecDeque::new(),
            list: UniformListScrollHandle::new(),
        }
    }

    pub fn load(&self, cx: &mut Context<Self>) {
        let read = background::run(|| {
            let found = recent_pieces(SHOWN)?;
            Ok(found
                .into_iter()
                .map(|found| Part {
                    card: PieceCard::from(&found),
                    found,
                })
                .collect::<Arc<[Part]>>())
        });
        cx.spawn(async move |this, cx| {
            let read = read.await;
            // La ventana se pudo cerrar mientras tanto.
            let _ = this.update(cx, |this, cx| {
                match read {
                    Ok(all) => this.renew(all, cx),
                    Err(why) => {
                        this.all.get_or_insert_default();
                        tell(why, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Una pieza puede haberse vuelto a laminar en la misma carpeta: lo dibujado ya no vale.
    fn renew(&mut self, all: Arc<[Part]>, cx: &mut Context<Self>) {
        let old = self.all.replace(all.clone()).unwrap_or_default();
        for part in &*all {
            let id = &part.card.id;
            let same = |old: &Part| old.found.finished_at_unix == part.found.finished_at_unix;
            if old.iter().find(|old| old.card.id == *id).is_none_or(same) {
                continue;
            }
            if let Some(at) = self.small.iter().position(|(known, _)| known == id)
                && let Some((_, picture)) = self.small.remove(at)
            {
                forget(picture, cx);
            }
            if self.shown.as_ref().is_some_and(|(known, _)| known == id) {
                self.show(None, cx);
            }
        }
    }

    fn open(&self, id: String, cx: &mut Context<Self>, open: fn(&str) -> Result<(), CoreError>) {
        let done = background::run(move || open(&id));
        cx.spawn(async move |this, cx| {
            if let Err(why) = done.await {
                let _ = this.update(cx, |this, cx| {
                    tell(why, cx);
                    this.load(cx);
                });
            }
        })
        .detach();
    }

    fn preview(part: &Part) -> Option<PathBuf> {
        let name = part.found.manifest.files.preview_png.as_ref()?;
        pieces::file_of(&part.found, name).ok()
    }

    fn small_picture(&mut self, part: &Part, cx: &mut Context<Self>) -> Picture {
        let id = &part.card.id;
        if let Some((_, picture)) = self.small.iter().find(|(known, _)| known == id) {
            return picture.clone();
        }
        self.small.push_back((id.clone(), None));
        if self.small.len() > KEPT_PICTURES
            && let Some((_, old)) = self.small.pop_front()
        {
            forget(old, cx);
        }
        let id = id.clone();
        let drawn = Self::drawn_small(part);
        let drawn = cx.background_executor().spawn(async move { drawn() });
        cx.spawn(async move |this, cx| {
            let Some(picture) = drawn.await else { return };
            let _ = this.update(cx, |this, cx| {
                let place = this.small.iter_mut().find(|(known, _)| *known == id);
                // Si ya salió de la lista, nadie la llegó a pintar: basta con soltarla.
                if let Some((_, place)) = place {
                    *place = Some(picture);
                    cx.notify();
                }
            });
        })
        .detach();
        None
    }

    /// La pieza en pequeño, con los colores que se van a imprimir. Si no se puede leer, su vista guardada.
    fn drawn_small(part: &Part) -> impl FnOnce() -> Picture + Send + 'static {
        let project = pieces::file_of(&part.found, &part.found.manifest.files.project_3mf);
        let preview = Self::preview(part);
        let colors = part.colors();
        move || {
            let model = project.ok().and_then(|file| model::read(&file).ok());
            match model {
                Some(model) => Some(scene::small(model, &colors, SMALL.map(|side| side * 2.0))),
                None => art::picture(&preview?).ok(),
            }
        }
    }

    fn show(&mut self, next: Option<(String, Stage)>, cx: &mut App) {
        match std::mem::replace(&mut self.shown, next) {
            Some((_, Stage::Ready(old))) => old.figure.forget(cx),
            Some((_, Stage::Flat(old))) => forget(old, cx),
            _ => {}
        }
    }

    fn select(&mut self, id: String, cx: &mut Context<Self>) {
        if self.shown.as_ref().is_some_and(|(known, _)| *known == id) {
            return;
        }
        self.show(Some((id.clone(), Stage::Reading)), cx);
        self.layer = None;
        self.read(id, cx);
        cx.notify();
    }

    fn choose(&mut self, id: String, prints: bool, cx: &mut Context<Self>) {
        // El aviso era de la pieza anterior.
        hush(cx);
        self.prints = prints;
        self.select(id, cx);
    }

    pub fn step(&mut self, older: bool, cx: &mut Context<Self>) {
        let Some(all) = self.all.clone() else { return };
        let Some((id, _)) = &self.shown else { return };
        let Some(at) = all.iter().position(|part| part.card.id == *id) else {
            return;
        };
        let next = if older {
            (at + 1).min(all.len() - 1)
        } else {
            at.saturating_sub(1)
        };
        self.list.scroll_to_item(next, ScrollStrategy::Nearest);
        self.choose(all[next].card.id.clone(), false, cx);
    }

    fn read(&self, id: String, cx: &mut Context<Self>) {
        let all = self.all.as_deref().unwrap_or_default();
        let Some(part) = all.iter().find(|part| part.card.id == id) else {
            return;
        };
        let project = pieces::file_of(&part.found, &part.found.manifest.files.project_3mf);
        let preview = Self::preview(part);
        let colors = part.colors();
        let read = cx.background_executor().spawn(async move {
            match project.ok().and_then(|file| model::read(&file).ok()) {
                Some(model) => Stage::Ready(Box::new(Shown::new(model, colors))),
                None => Stage::Flat(preview.and_then(|file| art::picture(&file).ok())),
            }
        });
        cx.spawn(async move |this, cx| {
            let mut stage = read.await;
            let _ = this.update(cx, |this, cx| {
                let Some((known, place)) = &mut this.shown else {
                    return;
                };
                if *known != id {
                    return;
                }
                if let Stage::Ready(shown) = &mut stage
                    && this.prints
                {
                    shown.figure.print(cx);
                }
                *place = stage;
                let close = this.approach.to();
                this.approach = Glide::still(close, APPROACH);
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_at(&mut self, layer: u32, cx: &mut Context<Self>) {
        let Some((count, height)) = self.chosen().and_then(Part::layers) else {
            return;
        };
        let layer = layer.clamp(1, count);
        self.layer = (layer < count).then_some(layer);
        let stopped = self.layer.map(|layer| layer as f32 * height as f32);
        if let Some((_, Stage::Ready(shown))) = &mut self.shown {
            shown.figure.stop_at(stopped);
        }
        cx.notify();
    }

    fn step_layer(&mut self, above: bool, cx: &mut Context<Self>) {
        let Some((count, _)) = self.chosen().and_then(Part::layers) else {
            return;
        };
        let now = self.layer.unwrap_or(count);
        self.stop_at(
            if above {
                now + 1
            } else {
                now.saturating_sub(1)
            },
            cx,
        );
    }

    fn chosen(&self) -> Option<&Part> {
        let (id, _) = self.shown.as_ref()?;
        let all = self.all.as_deref()?;
        all.iter().find(|part| part.card.id == *id)
    }

    fn stage(&self, look: &Look, part: Option<&Part>, device: f32) -> Stateful<Div> {
        let stage = self.shown.as_ref().map(|(_, stage)| stage);
        let shown = match stage {
            Some(Stage::Ready(shown)) => Some(shown),
            _ => None,
        };
        let close = self.approach.now();
        let camera = self.camera(look);
        let middle = MIDDLE.map(|side| side * look.scale);
        let place = move |[x, y]: [f32; 2]| [middle[0] + x, middle[1] + y];

        let label = part.map(|part| {
            let size = part.card.size_mm.map(texts::size).unwrap_or_default();
            tr!(
                es: "{}, {size}, en su sitio sobre una placa de 256 × 256 mm",
                en: "{}, {size}, in its place on a 256 × 256 mm plate",
                part.card.name,
            )
        });
        let empty = tr!(es: "Placa vacía de 256 × 256 mm", en: "Empty 256 × 256 mm plate");

        let flat = match stage {
            Some(Stage::Flat(Some(picture))) => Some(
                look.at(MIDDLE[0] - 150.0, MIDDLE[1] - 120.0)
                    .w(look.px(300.0))
                    .h(look.px(220.0))
                    .child(
                        img(picture.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            ),
            _ => None,
        };
        let measures = shown.map(|shown| Measures::new(shown.figure.bounds(), camera, look.scale));
        let words = measures
            .iter()
            .flat_map(|measures| measures.words(look, place));
        let lines = measures.clone();
        let colors = look.colors;

        look.at(0.0, 0.0)
            .id("stage")
            .role(Role::Image)
            .aria_label(label.unwrap_or(empty))
            .w(look.px(SCENE[0]))
            .h(look.px(SCENE[1]))
            .overflow_hidden()
            .child(art::drawing(middle, camera, move |pen| pen.plate(colors)))
            .children(shown.and_then(|shown| shown.figure.picture(camera, device, place)))
            .children(flat)
            .child(art::drawing(middle, camera, move |pen| {
                for [from, to] in lines.iter().flat_map(|lines| lines.lines) {
                    pen.measure(from, to, colors.soft);
                }
            }))
            .children(words)
            .when(close == 0.0, |stage| {
                stage.child(
                    look.at(MARGIN, 484.0)
                        .text_size(look.px(13.0))
                        .text_color(colors.soft)
                        .child(tr!(es: "Placa de 256 × 256 mm", en: "256 × 256 mm plate")),
                )
            })
    }

    fn camera(&self, look: &Look) -> Camera {
        let near = match &self.shown {
            Some((_, Stage::Ready(shown))) => shown.near,
            _ => WHOLE_PLATE,
        };
        let camera = WHOLE_PLATE.between(near, self.approach.now());
        Camera {
            scale: camera.scale * look.scale,
            ..camera
        }
    }

    fn filaments(look: &Look, part: &Part) -> Div {
        let used = &part.found.manifest.summary.filaments;
        let most = used.iter().map(|f| f.used_grams).fold(0.0, f64::max);
        // Con muchos colores no caben los textos: quedan las bobinas, y el lector de pantalla los dice.
        let brief = used.len() > 5;
        let size = if brief { 30.0 } else { 46.0 };
        // Las que no caben una al lado de otra se montan.
        let apart = if brief {
            let count = used.len() as f32;
            ((417.0 - size * count) / (count - 1.0)).min(16.0)
        } else {
            16.0
        };
        look.at(MARGIN, 526.0)
            .h(look.px(52.0))
            .flex()
            .items_center()
            .children(used.iter().enumerate().map(|(at, filament)| {
                let color =
                    art::filament(&filament.hex_color).map_or(look.colors.outline, art::paint);
                let grams = format!("{} g", texts::number(filament.used_grams));
                let kind = &filament.filament_type;
                // El plástico enrollado crece en superficie, no en radio.
                let wound = if most > 0.0 {
                    (filament.used_grams / most).sqrt() as f32
                } else {
                    1.0
                };
                div()
                    .id(("filament", at))
                    .role(Role::Image)
                    .aria_label(SharedString::from(format!(
                        "{} {}: {kind} {}, {grams}",
                        tr!(es: "Filamento", en: "Filament"),
                        at + 1,
                        filament.hex_color,
                    )))
                    .when(at > 0, |item| item.ml(look.px(apart)))
                    .flex()
                    .items_center()
                    .gap(look.px(8.0))
                    .child(look.spool(size, 0.42 + 0.46 * wound, color))
                    .when(!brief, |item| {
                        item.child(
                            div()
                                .line_height(look.px(18.0))
                                .child(look.strong(16.0).child(grams))
                                .child(
                                    div()
                                        .text_size(look.px(13.0))
                                        .text_color(look.colors.soft)
                                        .child(kind.clone()),
                                ),
                        )
                    })
            }))
    }

    fn work(&self, look: &Look, part: &Part, cx: &mut Context<Self>) -> Div {
        let summary = &part.found.manifest.summary;
        let layers = part.layers();
        let about = match (layers, self.layer) {
            (Some((count, height)), Some(layer)) => tr!(
                es: "Capa {layer} de {count}, a {} mm de la placa",
                en: "Layer {layer} of {count}, {} mm above the plate",
                texts::number(f64::from(layer) * height),
            ),
            (Some(_), None) if self.over_ruler => tr!(
                es: "Arrastra para ver cada capa",
                en: "Drag to see each layer",
            ),
            _ => {
                let all = [
                    layers.map(|(count, height)| texts::layers(count, height)),
                    (summary.total_weight_grams > 0.0 && summary.filaments.len() != 1)
                        .then(|| format!("{} g", texts::number(summary.total_weight_grams))),
                ];
                let all: Vec<_> = all.into_iter().flatten().collect();
                all.join(" · ")
            }
        };
        let can_stop = matches!(self.shown, Some((_, Stage::Ready(_))));
        look.at(500.0, 515.0)
            .w(look.px(RULER))
            .children(
                texts::time(summary.estimated_seconds)
                    .map(|time| look.strong(25.0).child(text!(time))),
            )
            .children(layers.map(|layers| self.ruler(look, layers, can_stop, cx)))
            .child(
                div()
                    .mt(look.px(2.0))
                    .text_size(look.px(13.5))
                    .text_color(look.colors.soft)
                    .whitespace_nowrap()
                    .child(text!(about)),
            )
    }

    /// Una raya por capa. Arrastrando se ve la pieza a medio imprimir, hasta esa capa.
    fn ruler(
        &self,
        look: &Look,
        (count, _): Layers,
        can_stop: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        // Con muchas capas, cada raya junta varias.
        const APART: f32 = 3.0;
        let each = count.div_ceil((RULER / APART) as u32).max(1);
        let lines = count.div_ceil(each);
        let long = lines as f32 * APART * look.scale;
        let now = self.layer.unwrap_or(count);
        let (colors, scale, dragging) = (look.colors, look.scale, self.dragging);
        let place: Rc<Cell<Bounds<Pixels>>> = Rc::default();
        let (placed, this) = (place.clone(), cx.entity());
        let layer_at = move |x: Pixels| {
            let part = f32::from(x - place.get().origin.x) / long;
            (part * count as f32).ceil().max(1.0) as u32
        };
        let under_hand = layer_at.clone();
        let marks = canvas(
            move |bounds, _, _| placed.set(bounds),
            move |bounds, (), window, _| {
                let high = f32::from(bounds.size.height);
                let mut pen = Pen {
                    window,
                    middle: bounds.origin,
                    camera: WHOLE_PLATE,
                };
                for line in 0..lines {
                    let x = (line as f32 * APART + 0.5) * scale;
                    let tall = if line % 10 == 0 { 0.0 } else { high * 0.45 };
                    let printed = line * each < now;
                    let color = match (can_stop && now < count, printed) {
                        (true, true) => colors.ember,
                        (true, false) => colors.plate_edge,
                        (false, _) => colors.soft,
                    };
                    pen.line([x, high], [x, tall], scale, color);
                }
                if dragging {
                    let dragged = this.clone();
                    window.on_mouse_event(move |event: &MouseMoveEvent, _, _, cx| {
                        dragged.update(cx, |this, cx| {
                            this.stop_at(under_hand(event.position.x), cx);
                        });
                    });
                    let dropped = this.clone();
                    window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
                        dropped.update(cx, |this, cx| {
                            this.dragging = false;
                            cx.notify();
                        });
                    });
                }
            },
        );
        let ruler = look
            .control(
                "layers",
                tr!(es: "Ver hasta la capa", en: "See up to layer"),
            )
            .rounded(look.px(2.0))
            .mt(look.px(4.0))
            .w(px(long))
            .h(look.px(14.0))
            .child(marks.size_full());
        if !can_stop {
            return ruler.role(Role::Image).tab_stop(false);
        }
        ruler
            .role(Role::Slider)
            .aria_min_numeric_value(1.0)
            .aria_max_numeric_value(count.into())
            .aria_numeric_value(now.into())
            .aria_numeric_value_step(1.0)
            .cursor(CursorStyle::ResizeLeftRight)
            .key_context(RULER_KEYS)
            .on_hover(cx.listener(|this, over, _, cx| {
                this.over_ruler = *over;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &LayerBelow, _, cx| this.step_layer(false, cx)))
            .on_action(cx.listener(|this, _: &LayerAbove, _, cx| this.step_layer(true, cx)))
            .on_a11y_action(accesskit::Action::Decrement, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| this.step_layer(false, cx))
            })
            .on_a11y_action(accesskit::Action::Increment, {
                let this = cx.entity();
                move |_, _, cx| this.update(cx, |this, cx| this.step_layer(true, cx))
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.dragging = true;
                    this.stop_at(layer_at(event.position.x), cx);
                }),
            )
    }

    fn actions(&self, look: &Look, part: &Part, cx: &mut Context<Self>) -> Div {
        let close = self.approach.to() > 0.0;
        let can_approach = matches!(
            &self.shown,
            Some((_, Stage::Ready(shown))) if shown.near.scale > WHOLE_PLATE.scale * 1.2
        );
        let [bambu, folder] = [part.card.id.clone(), part.card.id.clone()];
        look.at(MARGIN, 602.0)
            .flex()
            .gap(look.px(12.0))
            .child(
                look.main_button(
                    "bambu",
                    tr!(es: "Abrir en Bambu Studio", en: "Open in Bambu Studio"),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.open(bambu.clone(), cx, logic::open_in_bambu);
                })),
            )
            .child(
                look.button("folder", tr!(es: "Abrir carpeta", en: "Open folder"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open(folder.clone(), cx, logic::open_folder);
                    })),
            )
            .when(can_approach, |row| {
                let name = if close {
                    tr!(es: "Ver la placa entera", en: "See the whole plate")
                } else {
                    tr!(es: "Ver de cerca", en: "Look closer")
                };
                row.child(look.button("approach", name).on_click(cx.listener(
                    move |this, _, _, cx| {
                        let now = this.approach.now();
                        this.approach.go(now, if close { 0.0 } else { 1.0 }, cx);
                        cx.notify();
                    },
                )))
            })
    }

    fn side(&self, look: &Look, all: Arc<[Part]>, cx: &mut Context<Self>) -> Div {
        let count = all.len();
        let rows = look.clone();
        let (right, above) = (look.right, look.above);
        div()
            .absolute()
            .left(look.px(SCENE[0]))
            .top(px(-above))
            .right(px(-right))
            .bottom(px(-above))
            .bg(look.colors.side)
            .child(
                div()
                    .absolute()
                    .left(look.px(24.0))
                    .top(px(above) + look.px(20.0))
                    .w(look.px(280.0))
                    .flex()
                    .items_baseline()
                    .gap(look.px(8.0))
                    .child(
                        look.strong(20.0)
                            .child(text!(tr!(es: "Tus piezas", en: "Your parts"))),
                    )
                    .when(count > 0, |title| {
                        title.child(
                            div()
                                .text_color(look.colors.soft)
                                .child(text!(count.to_string())),
                        )
                    }),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(above) + look.px(58.0))
                    .bottom_0()
                    .id("parts")
                    .role(Role::ListBox)
                    .aria_label(tr!(es: "Tus piezas", en: "Your parts"))
                    .child(
                        uniform_list(
                            "rows",
                            count,
                            cx.processor(move |this, range: Range<usize>, _, cx| {
                                range
                                    .map(|at| this.row(&rows, &all[at], at, count, cx))
                                    .collect()
                            }),
                        )
                        .track_scroll(&self.list)
                        .size_full(),
                    ),
            )
    }

    fn row(
        &mut self,
        look: &Look,
        part: &Part,
        at: usize,
        count: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let PieceCard {
            id,
            name,
            size_mm,
            colors,
        } = &part.card;
        let about = size_mm.map_or_else(|| texts::colors(colors.len()), texts::size);
        let chosen = self.shown.as_ref().is_some_and(|(known, _)| known == id);
        let picture = self.small_picture(part, cx);
        let strand = part.strand();
        let total: f32 = strand.iter().map(|(grams, _)| grams).sum();
        let id = id.clone();
        look.control(("part", at), format!("{name}, {about}"))
            .role(Role::ListBoxOption)
            .aria_selected(chosen)
            .aria_position_in_set(at + 1)
            .aria_size_of_set(count)
            .rounded_none()
            .relative()
            .w_full()
            .h(look.px(ROW))
            .pl(look.px(24.0))
            .pr(look.px(20.0))
            .flex()
            .items_center()
            .gap(look.px(16.0))
            .when(chosen, |row| {
                row.bg(look.colors.surface).child(
                    div()
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .w(look.px(4.0))
                        .bg(look.colors.ember),
                )
            })
            .when(!chosen, |row| row.hover(|row| row.bg(look.colors.hover)))
            .child(
                div()
                    .flex_none()
                    .w(look.px(SMALL[0]))
                    .h(look.px(SMALL[1]))
                    .children(
                        picture
                            .map(|picture| img(picture).size_full().object_fit(ObjectFit::Contain)),
                    ),
            )
            .child(
                div()
                    .w(look.px(184.0))
                    .child(look.strong(17.0).truncate().child(name.clone()))
                    .child(
                        div()
                            .text_size(look.px(13.5))
                            .text_color(look.colors.soft)
                            .child(about),
                    )
                    .child(
                        div()
                            .mt(look.px(3.0))
                            .h(look.px(5.0))
                            .w_full()
                            .rounded_full()
                            .overflow_hidden()
                            .flex()
                            .children(strand.into_iter().map(|(grams, color)| {
                                div().h_full().w(relative(grams / total)).bg(color)
                            })),
                    ),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.choose(id.clone(), true, cx)))
            .into_any_element()
    }
}

/// Lo que mide la pieza, escrito junto a ella.
#[derive(Clone)]
struct Measures {
    lines: [[[f32; 2]; 2]; 3],
    sizes: [f32; 3],
}

impl Measures {
    fn new([low, high]: [[f32; 3]; 2], camera: Camera, scale: f32) -> Self {
        let apart = 16.0 * scale / camera.scale;
        let (front, right) = (low[1] - apart, high[0] + apart);
        let at = |x, y, z| camera.on_plate([x, y, z]);
        let beside = |[x, y]: [f32; 2]| [x - 12.0 * scale, y];
        Self {
            lines: [
                [at(low[0], front, 0.0), at(high[0], front, 0.0)],
                [at(right, low[1], 0.0), at(right, high[1], 0.0)],
                [
                    beside(at(low[0], low[1], 0.0)),
                    beside(at(low[0], low[1], high[2])),
                ],
            ],
            sizes: [0, 1, 2].map(|axis| high[axis] - low[axis]),
        }
    }

    fn words(&self, look: &Look, place: impl Fn([f32; 2]) -> [f32; 2]) -> [Div; 3] {
        // Respecto al medio de cada línea: a su izquierda y debajo, a su derecha y debajo, y a su lado.
        let beside = [[-96.0, 5.0], [8.0, 3.0], [-98.0, -9.0]];
        [0, 1, 2].map(|at| {
            let [from, to] = self.lines[at];
            let [x, y] = place([(from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0]);
            div()
                .absolute()
                .left(px(x + beside[at][0] * look.scale))
                .top(px(y + beside[at][1] * look.scale))
                .w(look.px(90.0))
                .when(at != 1, |word| word.text_right())
                .child(
                    look.strong(16.0)
                        .child(format!("{} mm", texts::number(self.sizes[at].into()))),
                )
        })
    }
}

impl Render for Parts {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let device = window.scale_factor();
        let look = &Look::new(window, cx);

        let all = self.all.clone();
        let known = all.as_deref().unwrap_or_default();
        let id = self.shown.as_ref().map(|(id, _)| id);
        let at = known.iter().position(|part| Some(&part.card.id) == id);
        let at = at.unwrap_or(0);
        let part = known.get(at);
        if let Some(part) = part {
            self.select(part.card.id.clone(), cx);
        } else {
            self.show(None, cx);
        }
        self.approach.is_moving(window);
        let scale = WHOLE_PLATE.scale * look.scale * device;
        let close = self.approach.to() > 0.0;
        if let Some((_, Stage::Ready(shown))) = &mut self.shown {
            // Se dibuja ya como va a quedar: mientras se acerca, se estira.
            let scale = if close {
                shown.near.scale * look.scale * device
            } else {
                scale
            };
            shown.figure.keep(
                scale,
                |this: &mut Self| match &mut this.shown {
                    Some((_, Stage::Ready(shown))) => Some(&mut shown.figure),
                    _ => None,
                },
                window,
                cx,
            );
        }

        let (title, note) = match (&all, part) {
            (None, _) => (String::new(), String::new()),
            (_, None) => (
                tr!(es: "Aquí verás tus piezas", en: "Your parts will show here"),
                tr!(
                    es: "Pídele una a tu app de IA. Al terminar aparecerá en esta placa.",
                    en: "Ask your AI app for one. It will appear on this plate when it is done.",
                ),
            ),
            (_, Some(part)) => (
                part.card.name.clone(),
                if matches!(self.shown, Some((_, Stage::Flat(Some(_))))) {
                    tr!(
                        es: "Vista guardada, no está a escala",
                        en: "Saved picture, not to scale",
                    )
                } else if at == 0 {
                    tr!(es: "Tu última pieza", en: "Your latest part")
                } else {
                    tr!(es: "Pieza anterior", en: "Earlier part")
                },
            ),
        };
        let details = part.map(|part| {
            div()
                .child(Self::filaments(look, part))
                .child(self.work(look, part, cx))
                .child(self.actions(look, part, cx))
        });
        let no_older = (all.is_some() && part.is_none()).then(|| {
            look.at(MARGIN, 560.0)
                .w(look.px(640.0))
                .text_color(look.colors.soft)
                .child(text!(tr!(
                    es: "Las piezas creadas antes de la versión 0.2.0 no salen aquí, pero siguen en su carpeta.",
                    en: "Parts created before version 0.2.0 are not listed, but they are still in their folder.",
                )))
        });
        div()
            .size_full()
            .child(self.stage(look, part, device))
            .child(look.heading(title, note))
            .children(details)
            .children(no_older)
            .child(self.side(look, all.clone().unwrap_or_default(), cx))
    }
}
