use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::metadata::Package;

pub const FILE: &str = "THIRD_PARTY_LICENSES.txt";

// Ni uv ni la biblioteca estándar salen en `cargo metadata`: sus textos oficiales van en el repositorio.
const UV_TEXTS: [(&str, &str); 2] = [
    (
        "LICENSE-APACHE",
        include_str!("../../../licenses/uv/LICENSE-APACHE"),
    ),
    (
        "LICENSE-MIT",
        include_str!("../../../licenses/uv/LICENSE-MIT"),
    ),
];
const RUST_TEXTS: [(&str, &str); 2] = [
    (
        "LICENSE-APACHE",
        include_str!("../../../licenses/rust/LICENSE-APACHE"),
    ),
    (
        "LICENSE-MIT",
        include_str!("../../../licenses/rust/LICENSE-MIT"),
    ),
];

/// Nombres y textos que comparten un repositorio.
type FromRepository = (
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

/// Crates publicadas sin el texto de su licencia: es el de su repositorio. Si da a elegir, MIT.
const MISSING_TEXTS: [FromRepository; 6] = [
    (
        &["accesskit", "accesskit_consumer", "accesskit_windows"],
        &[
            (
                "LICENSE-MIT",
                include_str!("../../../licenses/accesskit/LICENSE-MIT"),
            ),
            (
                "AUTHORS",
                include_str!("../../../licenses/accesskit/AUTHORS"),
            ),
            (
                "LICENSE.chromium",
                include_str!("../../../licenses/accesskit/LICENSE.chromium"),
            ),
        ],
    ),
    (
        &["lyon_geom", "lyon_path"],
        &[(
            "LICENSE-MIT",
            include_str!("../../../licenses/lyon/LICENSE-MIT"),
        )],
    ),
    (
        &["profiling"],
        &[(
            "LICENSE-MIT",
            include_str!("../../../licenses/profiling/LICENSE-MIT"),
        )],
    ),
    (
        &["seahash"],
        &[
            ("LICENSE", include_str!("../../../licenses/seahash/LICENSE")),
            (
                "LICENSE-tfs",
                include_str!("../../../licenses/seahash/LICENSE-tfs"),
            ),
        ],
    ),
    (
        &["svg_fmt"],
        &[("LICENSE", include_str!("../../../licenses/svg_fmt/LICENSE"))],
    ),
    (
        &["taffy"],
        &[("LICENSE", include_str!("../../../licenses/taffy/LICENSE"))],
    ),
];

/// Nombres de archivo que son el texto de una licencia.
const LICENSE_NAMES: [&str; 4] = ["LICENSE", "LICENCE", "COPYING", "UNLICENSE"];
/// Avisos que acompañan a una licencia sin serlo.
const NOTICE_NAMES: [&str; 2] = ["COPYRIGHT", "NOTICE"];

struct Entry {
    title: String,
    license: String,
    source: String,
    texts: Vec<(String, String)>,
}

/// Nombre y versión de cada crate que lista `cargo tree --prefix none --format {p}`.
pub fn linked(tree: &str) -> BTreeSet<(String, String)> {
    tree.lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let name = words.next()?;
            let version = words.next()?.strip_prefix('v')?;
            Some((name.to_string(), version.to_string()))
        })
        .collect()
}

pub fn document(
    packages: &[Package],
    linked: &BTreeSet<(String, String)>,
    rust_version: &str,
    uv_version: &str,
) -> Result<String, String> {
    if linked.is_empty() {
        return Err("cargo tree no listó ninguna crate enlazada".into());
    }
    let shipped = |title: String, source: String, texts: [(&str, &str); 2]| Entry {
        title,
        license: "MIT OR Apache-2.0".into(),
        source,
        texts: texts
            .map(|(name, text)| (name.to_string(), clean(text)))
            .to_vec(),
    };
    let mut entries = vec![
        shipped(
            format!("uv {uv_version}"),
            format!("https://github.com/astral-sh/uv/tree/{uv_version}"),
            UV_TEXTS,
        ),
        shipped(
            format!("Rust standard library {rust_version}"),
            format!("https://github.com/rust-lang/rust/tree/{rust_version}"),
            RUST_TEXTS,
        ),
    ];
    let mut without_text = Vec::new();
    for (name, version) in linked {
        let package = packages
            .iter()
            .find(|p| p.name == *name && p.version == *version)
            .ok_or_else(|| format!("cargo metadata no conoce {name} {version}"))?;
        if package.local {
            continue;
        }
        let license = package.license.as_deref().unwrap_or("see the texts below");
        match texts(package)? {
            Some(texts) => entries.push(Entry {
                title: format!("{name} {version}"),
                license: license.into(),
                source: format!("https://crates.io/crates/{name}/{version}"),
                texts,
            }),
            None => without_text.push(format!("  {name} {version} ({license})")),
        }
    }
    if without_text.is_empty() {
        Ok(render(&entries))
    } else {
        Err(format!(
            "crates enlazadas que no traen el texto de su licencia:\n{}",
            without_text.join("\n")
        ))
    }
}

/// `None` si la crate no trae ningún texto de licencia: un NOTICE suelto no lo es.
fn texts(package: &Package) -> Result<Option<Vec<(String, String)>>, String> {
    let fail = |e: std::io::Error| format!("{} {}: {e}", package.name, package.version);
    let mut files = BTreeSet::new();
    find(&package.dir, false, &mut files).map_err(fail)?;
    let declared = package.license_file.as_ref().map(|f| package.dir.join(f));
    files.extend(declared.clone());
    let inside = |file: &PathBuf| {
        let relative = file.strip_prefix(&package.dir).unwrap_or(file);
        relative.to_string_lossy().replace('\\', "/")
    };
    let is_license = |file: &PathBuf| {
        declared.as_ref() == Some(file)
            || inside(file)
                .split('/')
                .any(|part| starts_with_any(part, &LICENSE_NAMES))
    };
    if !files.iter().any(is_license) {
        let known = MISSING_TEXTS
            .iter()
            .find(|(names, _)| names.contains(&package.name.as_str()));
        return Ok(known.map(|(_, texts)| {
            let owned = |(name, text): &(&str, &str)| (name.to_string(), clean(text));
            texts.iter().map(owned).collect()
        }));
    }
    files
        .iter()
        .map(|file| {
            let bytes = fs::read(file).map_err(fail)?;
            Ok((inside(file), clean(&String::from_utf8_lossy(&bytes))))
        })
        .collect::<Result<_, String>>()
        .map(Some)
}

/// También dentro de la crate: el código de terceros que copia trae su propia licencia.
fn find(dir: &Path, all: bool, files: &mut BTreeSet<PathBuf>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let wanted =
            all || starts_with_any(&name, &LICENSE_NAMES) || starts_with_any(&name, &NOTICE_NAMES);
        if entry.file_type()?.is_dir() {
            find(&path, wanted, files)?;
        } else if wanted && path.extension().is_none_or(|ext| ext != "rs") {
            files.insert(path);
        }
    }
    Ok(())
}

fn starts_with_any(name: &str, prefixes: &[&str]) -> bool {
    let upper = name.to_ascii_uppercase();
    prefixes.iter().any(|prefix| upper.starts_with(prefix))
}

fn clean(text: &str) -> String {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    format!("{}\n", text.trim_end())
}

fn render(entries: &[Entry]) -> String {
    let mut out = String::from(
        "THIRD-PARTY LICENSES\n\n\
         License and notice texts of uv (bin\\uv.exe), of the Rust standard library and of the\n\
         Rust crates statically linked into cad2bambu.exe and cad2bambu-panel.exe (Windows x64).\n\
         This file is generated by `cargo xtask dist`.\n\nContents\n\n",
    );
    for entry in entries {
        out.push_str(&format!("- {}: {}\n", entry.title, entry.license));
    }
    let rule = "=".repeat(80);
    for entry in entries {
        out.push_str(&format!(
            "\n{rule}\n{}\nLicense: {}\nSource: {}\n",
            entry.title, entry.license, entry.source
        ));
        for (name, text) in &entry.texts {
            out.push_str(&format!("\n---- {name} ----\n\n{text}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Folder(PathBuf);

    impl Folder {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("xtask-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Folder(dir)
        }

        fn package(&self, name: &str, files: &[&str], local: bool) -> Package {
            let dir = self.0.join(name);
            fs::create_dir_all(&dir).unwrap();
            for file in files {
                let path = dir.join(file);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, format!("\u{feff}texto de {file}\r\n\r\n")).unwrap();
            }
            Package {
                name: name.into(),
                version: "1.0.0".into(),
                license: Some("MIT".into()),
                license_file: None,
                dir,
                local,
            }
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn tree(names: &[&str]) -> BTreeSet<(String, String)> {
        let lines: Vec<_> = names.iter().map(|name| format!("{name} v1.0.0")).collect();
        linked(&lines.join("\n"))
    }

    #[test]
    fn reads_the_crates_cargo_tree_lists() {
        let found = linked(
            "cad2bambu v0.1.0 (C:\\una carpeta\\cad2bambu)\nserde v1.0.230\n\n\
             serde v1.0.230 (*)\ntoml_edit v0.25.22+spec-1.1.0\n",
        );
        let shown: Vec<_> = found.iter().map(|(n, v)| format!("{n} {v}")).collect();
        assert_eq!(
            shown,
            [
                "cad2bambu 0.1.0",
                "serde 1.0.230",
                "toml_edit 0.25.22+spec-1.1.0"
            ]
        );
    }

    #[test]
    fn gathers_every_text_of_the_linked_crates_without_local_paths() {
        let folder = Folder::new("licencias");
        let files = [
            "LICENSE-MIT",
            "NOTICE",
            "vendor/c/LICENSE",
            "licenses/Apache.txt",
            "src/license.rs",
            "README.md",
        ];
        let packages = [
            folder.package("usada", &files, false),
            folder.package("de-pruebas", &["LICENSE"], false),
            folder.package("propia", &[], true),
        ];
        let text = document(&packages, &tree(&["usada", "propia"]), "1.2.3", "4.5.6").unwrap();
        for kept in &files[..4] {
            assert!(text.contains(&format!("---- {kept} ----")), "{kept}");
        }
        for absent in [
            "src/license.rs",
            "README.md",
            "de-pruebas",
            "propia",
            "\r",
            "\u{feff}",
        ] {
            assert!(!text.contains(absent), "{absent:?}");
        }
        assert!(!text.contains(&*folder.0.to_string_lossy()));
        for title in ["uv 4.5.6", "Rust standard library 1.2.3", "Astral Software"] {
            assert!(text.contains(title), "{title}");
        }
    }

    #[test]
    fn a_linked_crate_without_license_text_stops_the_build() {
        let folder = Folder::new("sin-texto");
        let packages = [folder.package("muda", &["NOTICE", "src/lib.rs"], false)];
        let error = document(&packages, &tree(&["muda"]), "1", "1").unwrap_err();
        assert!(error.contains("muda 1.0.0 (MIT)"), "{error}");
        assert!(document(&packages, &tree(&["otra"]), "1", "1").is_err());
        assert!(document(&packages, &BTreeSet::new(), "1", "1").is_err());
    }
}
