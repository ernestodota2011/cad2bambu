//! Lo que comparten todas las secciones: medidas, letras, colores y botones.

use cad2bambu_core::settings::Theme;
use gpui::prelude::*;
use gpui::{
    App, BoxShadow, Div, FontWeight, Global, Hsla, Role, SharedString, Stateful, Toggled, Window,
    WindowAppearance, div, point, px,
};

use crate::art::Colors;

/// Medidas de la ventana a tamaño normal. Todo crece con ella.
pub const WIDTH: f32 = 1080.0;
pub const TOP: f32 = 46.0;
pub const BODY: f32 = 650.0;
pub const FOOT: f32 = 44.0;
pub const HEIGHT: f32 = TOP + BODY + FOOT;
pub const MARGIN: f32 = 48.0;

const READING: &str = "Segoe UI Variable Text";

/// Lo que cambia el aspecto de toda la ventana.
pub struct Appearance {
    pub theme: Theme,
    font: SharedString,
    /// Lo que mide el aviso que se está viendo, a tamaño normal.
    pub notice: f32,
}

impl Global for Appearance {}

impl Appearance {
    pub fn new(theme: Theme, cx: &App) -> Self {
        // Windows 10 no la trae.
        let has_it = cx
            .text_system()
            .all_font_names()
            .iter()
            .any(|font| font == READING);
        Self {
            theme,
            font: if has_it { READING } else { "Segoe UI" }.into(),
            notice: 0.0,
        }
    }
}

#[derive(Clone)]
pub struct Look {
    pub scale: f32,
    pub colors: Colors,
    pub dark: bool,
    /// Lo que sobra a la izquierda, a la derecha y arriba cuando la ventana tiene otra forma.
    pub left: f32,
    pub right: f32,
    pub above: f32,
    pub font: SharedString,
}

impl Look {
    /// Para la barra de arriba y el pie, que no se mueven al salir un aviso.
    pub fn frame(window: &Window, cx: &App) -> Self {
        let appearance = cx.global::<Appearance>();
        let dark = match appearance.theme {
            Theme::Dark => true,
            Theme::Light => false,
            Theme::System => matches!(
                window.appearance(),
                WindowAppearance::Dark | WindowAppearance::VibrantDark
            ),
        };
        let room = window.viewport_size();
        let [wide, high] = [room.width, room.height].map(f32::from);
        let scale = (wide / WIDTH).min(high / HEIGHT);
        let side = (wide - WIDTH * scale) / 2.0;
        Self {
            scale,
            colors: Colors::new(dark),
            dark,
            left: side,
            right: side,
            above: 0.0,
            font: appearance.font.clone(),
        }
    }

    /// Para la sección, que le cede su sitio al aviso y sigue alineada con la marca.
    pub fn new(window: &Window, cx: &App) -> Self {
        let frame = Self::frame(window, cx);
        let room = window.viewport_size();
        let notice = cx.global::<Appearance>().notice;
        let high = f32::from(room.height) - (TOP + FOOT + notice) * frame.scale;
        let scale = frame.scale.min(high / BODY);
        let left = frame.left + MARGIN * (frame.scale - scale);
        Self {
            scale,
            left,
            right: f32::from(room.width) - left - WIDTH * scale,
            above: (high - BODY * scale) / 2.0,
            ..frame
        }
    }

    pub fn px(&self, size: f32) -> gpui::Pixels {
        px(size * self.scale)
    }

    pub fn at(&self, x: f32, y: f32) -> Div {
        div().absolute().left(self.px(x)).top(self.px(y))
    }

    pub fn strong(&self, size: f32) -> Div {
        div()
            .font_family("Bahnschrift")
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(self.px(size))
            .line_height(self.px(size * 1.15))
    }

    pub fn soft(&self, size: f32) -> Div {
        div()
            .text_size(self.px(size))
            .line_height(self.px(size * 1.4))
            .text_color(self.colors.soft)
    }

    /// El título de una sección y lo que lo explica.
    pub fn heading(&self, title: impl Into<SharedString>, note: impl Into<SharedString>) -> Div {
        let (title, note) = (title.into(), note.into());
        self.at(MARGIN, 14.0)
            .w(self.px(680.0))
            .child(
                self.strong(42.0)
                    .id("title")
                    .role(Role::Heading)
                    .aria_level(1)
                    .aria_label(title.clone())
                    // `truncate` corta también por debajo: con menos alto, la «g» pierde su cola.
                    .line_height(self.px(54.0))
                    .truncate()
                    .child(title),
            )
            .child(
                self.soft(15.0)
                    .id("note")
                    .role(Role::Label)
                    // Windows lee una etiqueta por su valor: con `aria_label` sale vacía.
                    .aria_value(note.clone())
                    .child(note),
            )
    }

    /// Una bobina de frente. `wound` es hasta dónde llega el plástico, de 0 a 1.
    pub fn spool(&self, size: f32, wound: f32, color: Hsla) -> Div {
        let ring = |part: f32| {
            let from = size * (1.0 - part) / 2.0;
            self.at(from, from)
                .size(self.px(size * part))
                .rounded_full()
        };
        div()
            .relative()
            .flex_none()
            .size(self.px(size))
            .child(
                ring(1.0)
                    .bg(self.colors.plate)
                    .border(self.px(1.5))
                    .border_color(self.colors.outline),
            )
            .child(
                ring(wound)
                    .bg(color)
                    .border(self.px(1.0))
                    .border_color(self.colors.outline),
            )
            .child(
                ring(0.3)
                    .bg(self.colors.surface)
                    .border(self.px(1.0))
                    .border_color(self.colors.outline),
            )
    }

    /// Algo que se pulsa con el ratón, el teclado o un lector de pantalla.
    pub fn control(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
    ) -> Stateful<Div> {
        // Aquí una sombra también pinta debajo del control: la segunda le devuelve su fondo.
        let ring =
            [(self.colors.ember_text, 4.5), (self.colors.surface, 2.5)].map(|(color, spread)| {
                BoxShadow {
                    color,
                    offset: point(px(0.0), px(0.0)),
                    blur_radius: px(0.0),
                    spread_radius: self.px(spread),
                    inset: false,
                }
            });
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(name)
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .rounded(self.px(5.0))
            .focus_visible(move |style| style.shadow(ring.to_vec()))
    }

    pub fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let Colors {
            surface,
            outline,
            hover,
            text,
            ..
        } = self.colors;
        self.filled(id, name.into(), [surface, outline, text], [hover, outline])
    }

    /// Lo que la persona viene a hacer en cada sección.
    pub fn main_button(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let Colors {
            ember, on_ember, ..
        } = self.colors;
        let brighter = ember.blend(gpui::white().opacity(0.18));
        self.filled(id, name.into(), [ember, ember, on_ember], [brighter; 2])
    }

    fn filled(
        &self,
        id: impl Into<gpui::ElementId>,
        name: SharedString,
        [back, edge, text]: [Hsla; 3],
        [over_back, over_edge]: [Hsla; 2],
    ) -> Stateful<Div> {
        self.control(id, name.clone())
            .flex_none()
            .px(self.px(17.0))
            .py(self.px(8.0))
            .border(self.px(1.5))
            .border_color(edge)
            .bg(back)
            .text_color(text)
            .hover(move |style| style.bg(over_back).border_color(over_edge))
            .active(|style| style.opacity(0.8))
            .text_size(self.px(14.5))
            .line_height(self.px(20.0))
            .whitespace_nowrap()
            .font_weight(FontWeight::SEMIBOLD)
            .child(name)
    }

    /// Mientras algo trabaja, su botón dice qué pasa y no hace nada al pulsarlo.
    pub fn busy(
        &self,
        id: impl Into<gpui::ElementId>,
        what: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let (edge, soft) = (self.colors.plate_edge, self.colors.soft);
        let back = self.colors.surface;
        self.filled(id, what.into(), [back, edge, soft], [back, edge])
            .cursor_default()
    }

    /// Un signo solo. Sin nada más que sumar o quitar, se queda apagado en su sitio.
    pub fn stepper(
        &self,
        id: impl Into<gpui::ElementId>,
        sign: &'static str,
        name: impl Into<SharedString>,
        works: bool,
    ) -> Stateful<Div> {
        let Colors { hover, .. } = self.colors;
        self.control(id, name)
            .size(self.px(44.0))
            .rounded_full()
            .border(self.px(1.5))
            .border_color(self.colors.outline)
            .flex()
            .items_center()
            .justify_center()
            .text_size(self.px(24.0))
            .line_height(self.px(24.0))
            .when(works, |it| {
                it.hover(move |it| it.bg(hover))
                    .active(|it| it.opacity(0.7))
            })
            .when(!works, |it| it.opacity(0.4).cursor_default())
            .child(sign)
    }

    pub fn link(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
    ) -> Stateful<Div> {
        let name = name.into();
        self.control(id, name.clone())
            .flex_none()
            .whitespace_nowrap()
            .text_color(self.colors.ember_text)
            .underline()
            .child(name)
    }

    /// Una de varias opciones, solo una a la vez.
    pub fn choice(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
        chosen: bool,
    ) -> Stateful<Div> {
        let name = name.into();
        // El mismo filamento que marca la sección, arriba.
        let strand = div()
            .absolute()
            .left_0()
            .right_0()
            .bottom_0()
            .h(self.px(4.0))
            .rounded_full()
            .bg(self.colors.ember);
        let text = self.colors.text;
        self.control(id, name.clone())
            .role(Role::RadioButton)
            .aria_toggled(if chosen {
                Toggled::True
            } else {
                Toggled::False
            })
            .relative()
            .pt(self.px(5.0))
            .pb(self.px(11.0))
            .when(chosen, |it| it.child(strand))
            .when(!chosen, |it| {
                it.text_color(self.colors.soft)
                    .hover(move |it| it.text_color(text))
            })
            .child(name)
    }

    /// Un interruptor con su nombre al lado.
    pub fn switch(
        &self,
        id: impl Into<gpui::ElementId>,
        name: impl Into<SharedString>,
        on: bool,
    ) -> Stateful<Div> {
        let name = name.into();
        let knob = if on {
            self.colors.ember
        } else {
            self.colors.outline
        };
        self.control(id, name.clone())
            .role(Role::Switch)
            .aria_toggled(if on { Toggled::True } else { Toggled::False })
            .flex()
            .items_center()
            .gap(self.px(12.0))
            .py(self.px(4.0))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w(self.px(42.0))
                    .h(self.px(22.0))
                    .rounded_full()
                    .border(self.px(1.5))
                    .border_color(self.colors.outline)
                    .child(
                        self.at(if on { 22.0 } else { 2.0 }, 1.5)
                            .size(self.px(16.0))
                            .rounded_full()
                            .bg(knob),
                    ),
            )
            .child(name)
    }
}
