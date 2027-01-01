use cad2bambu_core::CoreError;
use gpui::{App, Global};

/// Lo último que la ventana tiene que decirle a la persona. Sigue ahí hasta que lo cierra.
#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub message: String,
    pub detail: String,
    pub bad: bool,
}

impl Notice {
    pub fn new(message: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            detail: detail.into(),
            bad: false,
        }
    }

    pub fn bad(message: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            bad: true,
            ..Self::new(message, detail)
        }
    }

    /// Cuánto ocupa a tamaño normal. Quedarse corto taparía texto: se cuenta de más.
    pub fn height(&self) -> f32 {
        const LETTERS: usize = 122;
        let lines = |text: &str| text.chars().count().div_ceil(LETTERS) as f32;
        30.0 + 21.0 * (lines(&self.message) + lines(&self.detail))
    }
}

impl From<CoreError> for Notice {
    fn from(why: CoreError) -> Self {
        Self::bad(why.message, why.remedy)
    }
}

#[derive(Default)]
pub struct Told(pub Option<Notice>);

impl Global for Told {}

pub fn tell(notice: impl Into<Notice>, cx: &mut App) {
    cx.set_global(Told(Some(notice.into())));
}

pub fn hush(cx: &mut App) {
    if cx.global::<Told>().0.is_some() {
        cx.set_global(Told(None));
    }
}
