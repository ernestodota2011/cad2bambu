use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::json::Json;

pub const TARGET: &str = "x86_64-pc-windows-msvc";

pub struct Metadata {
    pub root: PathBuf,
    pub target_dir: PathBuf,
    /// Carpetas de cargo de las que sale el código de las dependencias.
    pub cargo_homes: BTreeSet<PathBuf>,
    pub packages: Vec<Package>,
}

pub struct Package {
    pub name: String,
    pub version: String,
    pub license: Option<String>,
    pub license_file: Option<String>,
    pub dir: PathBuf,
    /// Del propio espacio de trabajo: su licencia es la del proyecto.
    pub local: bool,
}

pub fn load() -> Result<Metadata, String> {
    parse(&crate::output(
        "cargo",
        &[
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--filter-platform",
            TARGET,
        ],
    )?)
}

fn parse(text: &str) -> Result<Metadata, String> {
    let json = Json::parse(text)?;
    let packages = json.get("packages").map_or(&[][..], Json::items);
    Ok(Metadata {
        cargo_homes: packages.iter().filter_map(cargo_home).collect(),
        packages: packages.iter().map(package).collect::<Result<_, _>>()?,
        root: field(&json, "workspace_root")?.into(),
        target_dir: field(&json, "target_directory")?.into(),
    })
}

fn package(json: &Json) -> Result<Package, String> {
    let optional = |key: &str| json.get(key).and_then(Json::text).map(String::from);
    let manifest = Path::new(field(json, "manifest_path")?);
    Ok(Package {
        name: field(json, "name")?.into(),
        version: field(json, "version")?.into(),
        license: optional("license"),
        license_file: optional("license_file"),
        dir: manifest.parent().unwrap_or(manifest).into(),
        local: optional("source").is_none(),
    })
}

/// La ruta se toma tal como cargo se la entrega a rustc: es la que hay que sustituir.
fn cargo_home(package: &Json) -> Option<PathBuf> {
    let source = package.get("source")?.text()?;
    let folder = if source.starts_with("git+") {
        "git"
    } else {
        "registry"
    };
    let manifest = Path::new(package.get("manifest_path")?.text()?);
    let inside = manifest
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == folder))?;
    inside.parent().map(Path::to_path_buf)
}

fn field<'a>(json: &'a Json, key: &str) -> Result<&'a str, String> {
    json.get(key)
        .and_then(Json::text)
        .ok_or_else(|| format!("cargo metadata: falta {key}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_where_cargo_leaves_the_build() {
        let metadata =
            parse(r#"{"workspace_root":"E:\\repo","target_directory":"E:\\salida con espacios"}"#)
                .unwrap();
        assert_eq!(metadata.root, PathBuf::from(r"E:\repo"));
        assert_eq!(
            metadata.target_dir,
            PathBuf::from(r"E:\salida con espacios")
        );
        assert!(parse("{}").is_err());
    }

    #[test]
    fn finds_every_cargo_folder_in_use() {
        let metadata = parse(
            r#"{"workspace_root":"E:\\repo","target_directory":"E:\\t","packages":[
                {"name":"a","version":"1","source":null,"manifest_path":"E:\\repo\\a\\Cargo.toml"},
                {"name":"b","version":"2","license":"MIT","source":"registry+x","manifest_path":"C:\\u v\\.cargo\\registry\\src\\i\\a-1\\Cargo.toml"},
                {"name":"c","version":"3","source":"git+x","manifest_path":"F:\\c\\git\\checkouts\\b\\1\\Cargo.toml"}
            ]}"#,
        )
        .unwrap();
        let read: Vec<_> = metadata
            .packages
            .iter()
            .map(|p| (p.name.as_str(), p.license.as_deref(), p.local))
            .collect();
        assert_eq!(
            read,
            [
                ("a", None, true),
                ("b", Some("MIT"), false),
                ("c", None, false)
            ]
        );
        assert_eq!(metadata.packages[0].dir, PathBuf::from(r"E:\repo\a"));
        let homes: Vec<_> = metadata.cargo_homes.into_iter().collect();
        assert_eq!(homes, [r"C:\u v\.cargo", r"F:\c"].map(PathBuf::from));
    }
}
