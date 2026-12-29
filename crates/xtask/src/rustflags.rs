use std::path::PathBuf;

use crate::metadata::TARGET;

/// Valor para `cargo --config`: runtime de C estático y, en lugar de cada ruta local, un nombre fijo.
pub fn release(prefixes: &[(PathBuf, &str)]) -> String {
    let mut prefixes: Vec<_> = prefixes
        .iter()
        .filter(|(from, _)| !from.as_os_str().is_empty())
        .collect();
    // Si coinciden varios prefijos rustc aplica el último, así que el más específico va al final.
    prefixes.sort_by_key(|(from, _)| from.as_os_str().len());
    let remaps = prefixes
        .iter()
        .map(|(from, to)| format!("--remap-path-prefix={}={to}", from.display()));
    let flags: Vec<String> = ["-C", "target-feature=+crt-static"]
        .map(String::from)
        .into_iter()
        .chain(remaps)
        .map(|flag| toml_string(&flag))
        .collect();
    format!("target.{TARGET}.rustflags=[{}]", flags.join(", "))
}

fn toml_string(value: &str) -> String {
    let mut out = String::from('"');
    for c in value.chars() {
        match c {
            '\\' | '"' => out.extend(['\\', c]),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_spaces_and_quotes_and_puts_the_longest_prefix_last() {
        let config = release(&[
            (r"C:\Users\Ana O'Neil\.cargo".into(), "cargo"),
            (PathBuf::new(), "nada"),
            (r"C:\Users\Ana O'Neil".into(), "home"),
        ]);
        assert_eq!(
            config,
            concat!(
                r#"target.x86_64-pc-windows-msvc.rustflags=["-C", "target-feature=+crt-static", "#,
                r#""--remap-path-prefix=C:\\Users\\Ana O'Neil=home", "#,
                r#""--remap-path-prefix=C:\\Users\\Ana O'Neil\\.cargo=cargo"]"#,
            )
        );
    }

    #[test]
    fn escapes_what_toml_would_misread() {
        assert_eq!(toml_string("a\"b\\c\nd"), r#""a\"b\\c\u000Ad""#);
    }
}
