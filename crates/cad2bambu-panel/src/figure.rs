//! Un cuerpo dibujado en la ventana, que se imprime de abajo arriba cuando aparece.

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{App, Context, Img, ObjectFit, RenderImage, Window, img, px};

use crate::art::Camera;
use crate::model::Model;
use crate::scene::{self, Drawing, Shot};

const PRINTING: Duration = Duration::from_millis(620);
/// En cuántas alturas se para al imprimirse.
const STEPS: f32 = 30.0;
/// Con más triángulos cada altura tardaría demasiado: aparece entera.
const MOST_TRIANGLES: usize = 400_000;

/// Un valor que va de un punto a otro frenando al llegar.
#[derive(Clone, Copy)]
pub struct Glide {
    from: f32,
    to: f32,
    started: Option<Instant>,
    lasts: Duration,
}

impl Glide {
    pub fn still(at: f32, lasts: Duration) -> Self {
        Self {
            from: at,
            to: at,
            started: None,
            lasts,
        }
    }

    pub fn now(&self) -> f32 {
        let Some(started) = self.started else {
            return self.to;
        };
        let part = started.elapsed().as_secs_f32() / self.lasts.as_secs_f32();
        let left = 1.0 - part.min(1.0);
        self.to + (self.from - self.to) * left.powi(4)
    }

    pub fn to(&self) -> f32 {
        self.to
    }

    pub fn go(&mut self, from: f32, to: f32, cx: &App) {
        self.from = from;
        self.to = to;
        self.started = (!cx.reduce_motion() && from != to).then(Instant::now);
    }

    /// Si todavía se mueve. Entonces pide que la ventana se pinte otra vez.
    pub fn is_moving(&mut self, window: &Window) -> bool {
        if self.started.is_some_and(|at| at.elapsed() >= self.lasts) {
            self.started = None;
        }
        if self.started.is_some() {
            window.request_animation_frame();
        }
        self.started.is_some()
    }
}

pub struct Figure {
    model: Arc<Model>,
    colors: Vec<[u8; 3]>,
    drawn: Option<(Drawing, Shot)>,
    busy: bool,
    /// Cambia cuando lo que se está dibujando ya no sirve.
    version: u64,
    printed: Glide,
    /// Hasta qué altura pidió verla la persona.
    stopped: Option<f32>,
}

impl Figure {
    pub fn new(model: Arc<Model>, colors: Vec<[u8; 3]>) -> Self {
        Self {
            model,
            colors,
            drawn: None,
            busy: false,
            version: 0,
            printed: Glide::still(1.0, PRINTING),
            stopped: None,
        }
    }

    pub fn print(&mut self, cx: &App) {
        let triangles: usize = self.model.bodies.iter().map(|b| b.triangles.len()).sum();
        if triangles <= MOST_TRIANGLES {
            self.printed.go(0.0, 1.0, cx);
        }
    }

    fn changed(&mut self) {
        self.version += 1;
        if let Some((_, shot)) = &mut self.drawn {
            shot.scale = f32::NAN;
        }
    }

    pub fn show(&mut self, model: Arc<Model>) {
        self.model = model;
        self.changed();
    }

    pub fn paint_with(&mut self, colors: Vec<[u8; 3]>) {
        if self.colors != colors {
            self.colors = colors;
            self.changed();
        }
    }

    pub fn bounds(&self) -> [[f32; 3]; 2] {
        self.model.bounds()
    }

    pub fn stop_at(&mut self, height: Option<f32>) {
        self.stopped = height;
    }

    /// La dibuja si falta o si cambió algo. Mientras tanto se ve la anterior, estirada.
    /// `of` encuentra esta misma figura en la sección que la tiene.
    pub fn keep<V: 'static>(
        &mut self,
        scale: f32,
        of: impl Fn(&mut V) -> Option<&mut Figure> + 'static,
        window: &Window,
        cx: &mut Context<V>,
    ) {
        let moving = self.printed.is_moving(window);
        let cut = match self.stopped {
            _ if moving => {
                let top = self.model.bounds()[1][2];
                (self.printed.now() * STEPS).floor() / STEPS * top
            }
            Some(height) => height,
            None => f32::INFINITY,
        };
        let shot = Shot {
            scale,
            cut,
            finer: if moving { 1 } else { 2 },
        };
        let is_drawn = self.drawn.as_ref().is_some_and(|(_, drawn)| *drawn == shot);
        if self.busy || is_drawn {
            return;
        }
        self.busy = true;
        let (model, colors, version) = (self.model.clone(), self.colors.clone(), self.version);
        let drawing = cx
            .background_executor()
            .spawn(async move { scene::draw(&model, &colors, shot) });
        cx.spawn(async move |this, cx| {
            let drawing = drawing.await;
            // La ventana se pudo cerrar mientras tanto.
            let _ = this.update(cx, |this, cx| {
                if let Some(figure) = of(this) {
                    figure.busy = false;
                    // Lo de antes de un cambio se pinta igual, y enseguida se dibuja lo nuevo.
                    let shot = Shot {
                        scale: if figure.version == version {
                            shot.scale
                        } else {
                            f32::NAN
                        },
                        ..shot
                    };
                    if let Some((old, _)) = figure.drawn.replace((drawing, shot)) {
                        forget(Some(old.image), cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// `place` lleva de la escena a la ventana.
    pub fn picture(
        &self,
        camera: Camera,
        device: f32,
        place: impl Fn([f32; 2]) -> [f32; 2],
    ) -> Option<Img> {
        let (drawing, shot) = self.drawn.as_ref()?;
        let [x, y] = place(camera.at(drawing.corner));
        // A su tamaño cae justo en los píxeles de la pantalla; estirada no hace falta.
        let exact = (shot.scale - camera.scale * device).abs() < 0.001;
        let [x, y] = if exact {
            [x, y].map(|side| (side * device).round() / device)
        } else {
            [x, y]
        };
        Some(
            img(drawing.image.clone())
                .absolute()
                .left(px(x))
                .top(px(y))
                .w(px(drawing.size[0] * camera.scale))
                .h(px(drawing.size[1] * camera.scale))
                .object_fit(ObjectFit::Fill),
        )
    }

    pub fn forget(self, cx: &mut App) {
        if let Some((drawing, _)) = self.drawn {
            forget(Some(drawing.image), cx);
        }
    }
}

/// La tarjeta gráfica guarda cada imagen hasta que se le dice. Ahora se está pintando: se suelta después.
pub fn forget(old: Option<Arc<RenderImage>>, cx: &mut App) {
    if let Some(old) = old {
        cx.defer(move |cx| cx.drop_image(old, None));
    }
}
