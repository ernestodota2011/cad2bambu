mod installer;
mod json;
mod leaks;
mod licenses;
mod metadata;
mod policy;
mod rustflags;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::{env, fs};

type Outcome = Result<(), String>;

const REQUIRED_FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    "Cargo.lock",
    "rust-toolchain.toml",
    "README.md",
    "README.es.md",
    "LICENSE",
    "THIRD_PARTY_NOTICES.md",
];

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let result = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["check"] => check(),
        ["dist"] => dist(),
        ["installer"] => build_installer(&[]),
        ["installer", "--fast"] => build_installer(&["/DCompresion=zip/1"]),
        ["sign"] => sign(),
        _ => Err("uso: cargo xtask check | dist | installer [--fast] | sign".into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            eprintln!("RECHAZADO\n{why}");
            ExitCode::FAILURE
        }
    }
}

fn check() -> Outcome {
    let files = output(
        "git",
        &["ls-files", "--cached", "--others", "--exclude-standard"],
    )?;
    let mut found = Vec::new();
    for required in REQUIRED_FILES {
        if !files.lines().any(|f| f == *required) {
            found.push(format!("falta {required}"));
        }
    }
    for path in files.lines() {
        if let Ok(text) = fs::read_to_string(path) {
            found.extend(policy::violations(path, &text));
        }
    }
    for page in ["README.md", "README.es.md"] {
        let text = fs::read_to_string(page).map_err(|e| format!("{page}: {e}"))?;
        if !downloads(&text, env!("CARGO_PKG_VERSION")) {
            found.push(format!("{page}: el botón no descarga la versión actual"));
        }
    }
    fail_if(found)?;
    run("cargo", &["fmt", "--all", "--check"])?;
    run(
        "cargo",
        &[
            "clippy",
            "--locked",
            "--quiet",
            "--workspace",
            "--all-targets",
        ],
    )?;
    run("cargo", &["test", "--locked", "--quiet", "--workspace"])
}

/// Todos los enlaces de descarga de la página llevan al instalador de `version`.
fn downloads(page: &str, version: &str) -> bool {
    const RELEASES: &str = "https://github.com/ernestodota2011/cad2bambu/releases/download/";
    let current = format!("v{version}/cad2bambu-setup-{version}-x64.exe)");
    let mut links = page.split(RELEASES).skip(1).peekable();
    links.peek().is_some() && links.all(|link| link.starts_with(&current))
}

fn dist() -> Outcome {
    check()?;
    let var = |name: &str| env::var(name).map_err(|e| format!("{name}: {e}"));
    let (home, user) = (var("USERPROFILE")?, var("USERNAME")?);
    let workspace = metadata::load()?;
    let sysroot = output("rustc", &["--print", "sysroot"])?;
    let mut local = vec![
        (PathBuf::from(&home), "home"),
        (PathBuf::from(sysroot.trim()), "rust"),
        (workspace.root.clone(), "cad2bambu"),
        (workspace.target_dir.clone(), "target"),
    ];
    local.extend(workspace.cargo_homes.iter().map(|d| (d.clone(), "cargo")));
    let flags = rustflags::release(&local);
    // Por separado: juntos, la ventana le activa a `serde_json` otro orden de claves y cambiaría lo que
    // contesta cad2bambu.exe.
    for package in ["cad2bambu", "cad2bambu-panel"] {
        run(
            "cargo",
            &[
                "build",
                "--locked",
                "--release",
                "--package",
                package,
                "--config",
                &flags,
            ],
        )?;
    }
    fs::create_dir_all("dist").map_err(|e| e.to_string())?;
    let secrets = leaks::secrets(&home, &user, &workspace.root);
    for name in ["cad2bambu.exe", "cad2bambu-panel.exe"] {
        let exe = workspace.target_dir.join("release").join(name);
        let shown = exe.display();
        let bytes = fs::read(&exe).map_err(|e| format!("{shown}: {e}"))?;
        if installer::needs_vc_runtime(&bytes) {
            return Err(format!(
                "{shown} depende de VCRUNTIME140.dll y no arrancaría en un Windows limpio; revisa que RUSTFLAGS no esté definida"
            ));
        }
        leaks::check(name, &bytes, &secrets)?;
        fs::copy(&exe, Path::new("dist").join(name)).map_err(|e| format!("{shown}: {e}"))?;
    }
    write_licenses(&workspace)
}

fn write_licenses(workspace: &metadata::Metadata) -> Outcome {
    let tree = output(
        "cargo",
        &[
            "tree",
            "--locked",
            "--package",
            "cad2bambu",
            "--package",
            "cad2bambu-panel",
            "--target",
            metadata::TARGET,
            "--edges",
            "normal,no-proc-macro",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ],
    )?;
    let toolchain = fs::read_to_string("rust-toolchain.toml").map_err(|e| e.to_string())?;
    let document = licenses::document(
        &workspace.packages,
        &licenses::linked(&tree),
        policy::toolchain(&toolchain).ok_or("rust-toolchain.toml no fija una versión")?,
        installer::UV_VERSION,
    )?;
    fs::write(Path::new("dist").join(licenses::FILE), document)
        .map_err(|e| format!("{}: {e}", licenses::FILE))
}

fn build_installer(options: &[&str]) -> Outcome {
    installer::discard_previous(Path::new("dist/installer"), env!("CARGO_PKG_VERSION"))?;
    let env = |name: &str| env::var(name).ok();
    let sources = installer::sources(&env)?;
    let iscc = installer::find_iscc(&env, &|path: &Path| path.is_file())?;
    for (var, version, exe) in [
        (
            installer::UV_EXE_VAR,
            installer::UV_VERSION,
            &sources.uv_exe,
        ),
        (
            installer::CAD_EXE_VAR,
            installer::CAD_VERSION,
            &sources.cad_exe,
        ),
    ] {
        let reported = output(&exe.to_string_lossy(), &["--version"])?;
        installer::check_version(var, version, &reported)?;
    }
    dist()?;
    test_with_real_tools(&sources)?;
    test_installation(&iscc)?;
    let status = Command::new(&iscc)
        .arg("/Qp")
        .args(options)
        .arg(installer::SCRIPT)
        .env(installer::UV_EXE_VAR, &sources.uv_exe)
        .status()
        .map_err(|e| format!("{}: {e}", iscc.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("ISCC no pudo compilar {}", installer::SCRIPT))
    }
}

/// Firma el instalador ya compilado. El comentario firmado es su nombre, que lleva la versión: la ventana
/// lo exige para que un instalador viejo no pase por uno nuevo.
fn sign() -> Outcome {
    let var = |name: &str| env::var(name).map_err(|e| format!("{name}: {e}"));
    let minisign = var("CAD2BAMBU_MINISIGN_EXE")?;
    let private = var("CAD2BAMBU_SIGNING_KEY")?;
    let name = installer::setup_name(env!("CARGO_PKG_VERSION"));
    let setup = format!("dist/installer/{name}");
    output(
        &minisign,
        &["-S", "-W", "-s", &private, "-t", &name, "-m", &setup],
    )?;
    let public = "installer/cad2bambu.pub";
    let signed = output(&minisign, &["-V", "-H", "-Q", "-p", public, "-m", &setup])?;
    if signed.trim() == name {
        Ok(())
    } else {
        Err(format!("la firma nombra otro archivo: {}", signed.trim()))
    }
}

/// Lo que solo se ve con los programas de verdad.
fn test_with_real_tools(sources: &installer::Sources) -> Outcome {
    println!("Pruebas con cad y Bambu Studio de verdad: tardan unos minutos.");
    let mut tests = Command::new("cargo");
    tests
        .args(installer::REAL_TOOL_TESTS)
        .env(installer::CAD_EXE_VAR, &sources.cad_exe);
    installer::check_real_tools_ran(&test_report(tests)?)
}

fn test_installation(iscc: &Path) -> Outcome {
    println!("Pruebas de instalación, actualización y desinstalación en carpetas temporales.");
    run("cargo", &["build", "--locked", "--package", "cad2bambu"])?;
    let mut tests = Command::new("cargo");
    tests
        .args(installer::INSTALLER_TESTS)
        .env(installer::ISCC_VAR, iscc);
    installer::check_installer_ran(&test_report(tests)?)
}

fn test_report(mut tests: Command) -> Result<String, String> {
    let tested = tests
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("cargo: {e}"))?;
    let report = String::from_utf8_lossy(&tested.stdout).into_owned();
    if tested.status.success() {
        Ok(report)
    } else {
        Err(format!("fallaron las pruebas reales:\n{report}"))
    }
}

fn fail_if(found: Vec<String>) -> Outcome {
    if found.is_empty() {
        Ok(())
    } else {
        Err(found.join("\n"))
    }
}

fn run(program: &str, args: &[&str]) -> Outcome {
    let status = Command::new(program)
        .args(args)
        .status()
        .map_err(|e| format!("{program}: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} {}", args.join(" ")))
    }
}

fn output(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        // `cad` no debe enviar datos ni buscar actualizaciones, tampoco al preguntarle su versión.
        .envs([
            ("DO_NOT_TRACK", "1"),
            ("CAD_TELEMETRY", "0"),
            ("CAD_UPDATE_CHECK", "0"),
        ])
        .output()
        .map_err(|e| format!("{program}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!(
            "{program} {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::downloads;

    #[test]
    fn the_download_button_follows_the_version() {
        let link = |v: &str| {
            format!(
                "(https://github.com/ernestodota2011/cad2bambu/releases/download/v{v}/cad2bambu-setup-{v}-x64.exe)"
            )
        };
        assert!(downloads(&link("0.2.0"), "0.2.0"));
        assert!(!downloads(&link("0.1.1"), "0.2.0"));
        assert!(!downloads(&(link("0.2.0") + &link("0.1.1")), "0.2.0"));
        assert!(!downloads("sin botón", "0.2.0"));
    }
}
