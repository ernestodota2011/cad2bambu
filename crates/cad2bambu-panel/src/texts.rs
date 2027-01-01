use cad2bambu_core::{Language, lang, tr};
use cad2bambu_setup::connections::AppFamily;

pub fn family(family: AppFamily) -> String {
    match family {
        AppFamily::Claude => "Claude".into(),
        AppFamily::OpenAi => tr!(es: "ChatGPT y Codex", en: "ChatGPT and Codex"),
        AppFamily::Antigravity => "Antigravity".into(),
    }
}

/// «Claude, ChatGPT y Codex y Antigravity».
pub fn families(all: &[AppFamily]) -> String {
    let names: Vec<_> = all.iter().copied().map(family).collect();
    let and = tr!(es: " y ", en: " and ");
    match names.as_slice() {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{}{and}{last}", first.join(", ")),
    }
}

pub fn number(value: f64) -> String {
    let text = format!("{value:.1}");
    let text = text.strip_suffix(".0").unwrap_or(&text);
    match lang::current() {
        Language::Es => text.replace('.', ","),
        Language::En => text.to_owned(),
    }
}

pub fn size(size_mm: [f64; 3]) -> String {
    format!("{} mm", size_mm.map(number).join(" × "))
}

pub fn colors(count: usize) -> String {
    if count == 1 {
        "1 color".into()
    } else {
        tr!(es: "{count} colores", en: "{count} colors")
    }
}

/// Minutos enteros, hacia arriba. Nada si el laminado no dijo cuánto tarda.
pub fn time(seconds: u64) -> Option<String> {
    let minutes = seconds.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, 0) => None,
        (0, minutes) => Some(format!("{minutes} min")),
        (hours, 0) => Some(format!("{hours} h")),
        (hours, minutes) => Some(format!("{hours} h {minutes} min")),
    }
}

/// Los perfiles de Bambu empiezan por la altura de capa: «0.20mm Standard @BBL P2S».
pub fn layer_height(profile: &str) -> Option<f64> {
    let height: f64 = profile.split_once("mm")?.0.trim().parse().ok()?;
    (0.04..=1.0).contains(&height).then_some(height)
}

pub fn layers(count: u32, height: f64) -> String {
    let height = {
        let text = format!("{height:.2}");
        let text = text.strip_suffix('0').unwrap_or(&text).to_owned();
        match lang::current() {
            Language::Es => text.replace('.', ","),
            Language::En => text,
        }
    };
    if count == 1 {
        tr!(es: "1 capa de {height} mm", en: "1 layer of {height} mm")
    } else {
        tr!(es: "{count} capas de {height} mm", en: "{count} layers of {height} mm")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::use_in_this_thread;

    #[test]
    fn apps_are_listed_as_people_say_them() {
        let [claude, _, last] = AppFamily::ALL;
        let _language = use_in_this_thread(Language::Es);
        assert_eq!(families(&[]), "");
        assert_eq!(families(&[claude]), "Claude");
        assert_eq!(families(&[claude, last]), "Claude y Antigravity");
        let all = families(&AppFamily::ALL);
        assert_eq!(all, "Claude, ChatGPT y Codex y Antigravity");
    }

    #[test]
    fn measures_are_written_as_in_each_language() {
        let _language = use_in_this_thread(Language::Es);
        assert_eq!(size([114.0, 35.25, 15.04]), "114 × 35,2 × 15 mm");
        assert_eq!(layers(63, 0.08), "63 capas de 0,08 mm");
        let _language = use_in_this_thread(Language::En);
        assert_eq!(size([114.5, 35.0, 15.0]), "114.5 × 35 × 15 mm");
        assert_eq!(layers(1, 0.2), "1 layer of 0.2 mm");
    }

    #[test]
    fn time_is_never_shorter_than_the_slicer_said() {
        let shown = [0, 1, 60, 3600, 5184].map(time);
        let expected = [
            None,
            Some("1 min"),
            Some("1 min"),
            Some("1 h"),
            Some("1 h 27 min"),
        ];
        assert_eq!(shown, expected.map(|text| text.map(String::from)));
    }

    #[test]
    fn the_layer_height_comes_from_the_profile() {
        assert_eq!(layer_height("0.20mm Standard @BBL P2S"), Some(0.2));
        assert_eq!(layer_height("0.08mm Extra Fine @BBL P2S"), Some(0.08));
        for unknown in ["", "Standard", "9mm", "mm"] {
            assert_eq!(layer_height(unknown), None, "{unknown}");
        }
    }
}
