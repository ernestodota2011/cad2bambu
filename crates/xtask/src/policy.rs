pub fn violations(path: &str, text: &str) -> Vec<String> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let found: Vec<(usize, &'static str)> = match name {
        "Cargo.toml" => manifest(path, text),
        "CLAUDE.md" | "GEMINI.md" if text.trim() != "@AGENTS.md" => {
            vec![(1, "debe contener solo @AGENTS.md")]
        }
        "rust-toolchain.toml" if toolchain(text).is_none() => {
            vec![(1, "fija la versión exacta de Rust")]
        }
        _ if name.ends_with(".rs") => text
            .lines()
            .enumerate()
            .filter_map(|(i, l)| Some((i + 1, source(l)?)))
            .collect(),
        _ => vec![],
    };
    found
        .into_iter()
        .map(|(line, why)| format!("{path}:{line}: {why}"))
        .collect()
}

pub fn toolchain(text: &str) -> Option<&str> {
    let version = text
        .lines()
        .find_map(|l| l.strip_prefix("channel = \""))?
        .strip_suffix('"')?;
    (version
        .split('.')
        .filter(|n| n.parse::<u32>().is_ok())
        .count()
        == 3)
        .then_some(version)
}

fn source(line: &str) -> Option<&'static str> {
    let line = line.trim();
    let allows = line.starts_with("#[") || line.starts_with("#![");
    if allows && line.contains("allow(") && !line.contains("reason = ") {
        return Some("allow sin reason");
    }
    let comment = line
        .strip_prefix("//")?
        .trim_start_matches(['/', '!'])
        .trim();
    if !comment.contains(char::is_alphanumeric) {
        return Some("comentario vacío o decorativo");
    }
    let code = comment.ends_with([';', '{', '}']) || comment.starts_with("#[");
    code.then_some("código comentado")
}

fn manifest(path: &str, text: &str) -> Vec<(usize, &'static str)> {
    let mut found = Vec::new();
    for (i, l) in text.lines().enumerate() {
        let trimmed = l.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let floating = trimmed.contains("= \"*\"")
            || (trimmed.contains("git = ") && !trimmed.contains("rev = "));
        if floating {
            found.push((i + 1, "dependencia sin versión o rev fija"));
        }
        if has_prerelease_version(trimmed) {
            found.push((i + 1, "dependencia pre-release o beta prohibida"));
        }
    }
    if path != "Cargo.toml"
        && !text
            .replace("\r\n", "\n")
            .contains("[lints]\nworkspace = true")
    {
        found.push((1, "no hereda los lints del proyecto"));
    }
    found
}

fn has_prerelease_version(line: &str) -> bool {
    if !line.contains('=') {
        return false;
    }
    let lower = line.to_ascii_lowercase();
    ["-alpha", "-beta", "-rc", "-dev", "-nightly"]
        .iter()
        .any(|tag| lower.contains(tag))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(path: &str, text: &str) -> usize {
        violations(path, text).len()
    }

    #[test]
    fn comments_and_allows() {
        assert_eq!(
            count(
                "a.rs",
                "// El laminador exige comillas en rutas.\nlet x = 1;"
            ),
            0
        );
        for bad in ["// let x = 1;", "// -----", "//", "#[allow(dead_code)]"] {
            assert_eq!(count("a.rs", bad), 1, "{bad}");
        }
        assert_eq!(
            count("a.rs", "#[allow(dead_code, reason = \"macro MCP\")]"),
            0
        );
    }

    #[test]
    fn manifests_reject_wildcards_and_betas() {
        let lints = "[lints]\nworkspace = true\n";
        assert_eq!(
            count(
                "crates/a/Cargo.toml",
                &format!("{lints}serde = \"1.0.230\"")
            ),
            0
        );
        assert_eq!(
            count("crates/a/Cargo.toml", &format!("{lints}serde = \"*\"")),
            1
        );
        assert_eq!(
            count(
                "crates/a/Cargo.toml",
                &format!("{lints}foo = \"1.2.0-beta.1\"")
            ),
            1
        );
        assert_eq!(count("crates/a/Cargo.toml", "[package]"), 1);
    }
}
