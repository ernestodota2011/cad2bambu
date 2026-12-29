use std::path::Path;

/// Estos nombres ya salen en los textos de cualquier programa y no identifican a nadie; la carpeta
/// de ese usuario se sigue buscando como ruta.
const GENERIC_USERS: &[&str] = &[
    "admin",
    "administrador",
    "administrator",
    "build",
    "owner",
    "public",
    "runner",
    "test",
    "user",
    "usuario",
];

pub struct Secret {
    label: &'static str,
    needle: String,
}

pub fn secrets(home: &str, user: &str, repo: &Path) -> Vec<Secret> {
    let repo = repo.to_string_lossy();
    let mut found = vec![
        Secret::new("carpeta de usuario", home),
        Secret::new("raíz del repositorio", &repo),
    ];
    let folder = home.rsplit(['\\', '/']).find(|part| !part.is_empty());
    let mut names: Vec<String> = [Some(user), folder]
        .into_iter()
        .flatten()
        .map(normalize)
        .filter(|name| name.chars().count() > 3 && !GENERIC_USERS.contains(&name.as_str()))
        .collect();
    names.dedup();
    found.extend(names.iter().map(|n| Secret::new("nombre de usuario", n)));
    found
}

impl Secret {
    fn new(label: &'static str, value: &str) -> Self {
        Secret {
            label,
            needle: normalize(value.trim_end_matches(['\\', '/'])),
        }
    }
}

/// El mensaje dice qué clase de dato aparece, nunca el dato: acaba en registros que se comparten.
pub fn check(what: &str, bytes: &[u8], secrets: &[Secret]) -> Result<(), String> {
    let odd = bytes.get(1..).unwrap_or_default();
    let views = [
        ("UTF-8", vec![normalize(&String::from_utf8_lossy(bytes))]),
        (
            "UTF-16",
            vec![normalize(&utf16(bytes)), normalize(&utf16(odd))],
        ),
    ];
    let mut found = Vec::new();
    for secret in secrets.iter().filter(|secret| !secret.needle.is_empty()) {
        for (encoding, texts) in &views {
            let times: usize = texts
                .iter()
                .map(|text| text.matches(&secret.needle).count())
                .sum();
            if times > 0 {
                found.push(format!("  {}: {times} en {encoding}", secret.label));
            }
        }
    }
    if found.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{what} contiene datos de la máquina que lo compiló; revisa que RUSTFLAGS no esté definida\n{}",
            found.join("\n")
        ))
    }
}

/// Windows no distingue mayúsculas en las rutas, y un texto puede llevar `\`, `/` o `\\`.
fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c == '\\' || c == '/' {
            if !out.ends_with('/') {
                out.push('/');
            }
        } else {
            out.extend(c.to_lowercase());
        }
    }
    out
}

fn utf16(bytes: &[u8]) -> String {
    let units = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_le_bytes(*pair));
    char::decode_utf16(units)
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOME: &str = r"C:\Users\Íñiga Quintanilla";
    const REPO: &str = r"E:\trabajo\mi proyecto";

    fn found(bytes: &[u8]) -> String {
        check("x", bytes, &secrets(HOME, "zquintanilla", Path::new(REPO)))
            .err()
            .unwrap_or_default()
    }

    fn wide(text: &str) -> Vec<u8> {
        text.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }

    #[test]
    fn finds_every_datum_with_any_separator_and_case() {
        for (text, label) in [
            (
                r"..C:\Users\Íñiga Quintanilla\.cargo..",
                "carpeta de usuario",
            ),
            ("c:/users/ÍÑIGA QUINTANILLA/x", "carpeta de usuario"),
            (r"C:\\Users\\Íñiga Quintanilla\\x", "carpeta de usuario"),
            ("hecho por ZQuintanilla.", "nombre de usuario"),
            ("/home/íñiga quintanilla/", "nombre de usuario"),
            (r"e:/TRABAJO\mi proyecto\crates", "raíz del repositorio"),
        ] {
            assert!(found(text.as_bytes()).contains(label), "{text}");
        }
    }

    #[test]
    fn finds_utf16_at_both_alignments() {
        for lead in [&b""[..], b"\x07"] {
            let bytes = [lead, &wide(r"E:\trabajo\mi proyecto\x")].concat();
            let message = found(&bytes);
            assert!(message.contains("raíz del repositorio: 1 en UTF-16"));
        }
    }

    #[test]
    fn a_clean_binary_passes() {
        assert_eq!(found(br"cargo\registry\src\x.rs home\Documents"), "");
    }

    #[test]
    fn the_message_never_repeats_the_datum() {
        let message = found(format!("{HOME} zquintanilla {REPO}").as_bytes()).to_lowercase();
        assert!(!message.is_empty());
        for datum in ["quintanilla", "trabajo", "proyecto"] {
            assert!(!message.contains(datum), "{message}");
        }
    }

    #[test]
    fn a_generic_user_is_only_searched_as_a_path() {
        let secrets = secrets(r"C:\Users\User", "user", Path::new(REPO));
        assert!(check("x", b"the user PATH", &secrets).is_ok());
        assert!(check("x", br"C:\Users\User\.cargo", &secrets).is_err());
    }
}
