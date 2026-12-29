mod installer;
mod json;
mod leaks;
mod licenses;
mod metadata;
mod policy;
mod rustflags;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::{env, fs};

type Outcome = Result<(), String>;

const REQUIRED_FILES: &[&str] = &[
    "AGENTS.md",
    "CLAUDE.md",
    "GEMINI.md",
    "Cargo.lock",
    "rust-toolchain.toml",
    "README.md",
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
        _ => Err("uso: cargo xtask check | dist | installer [--fast]".into()),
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
    run(
        "cargo",
        &[
            "build",
            "--locked",
            "--release",
            "--package",
            "cad2bambu",
            "--config",
            &rustflags::release(&local),
        ],
    )?;
    fs::create_dir_all("dist").map_err(|e| e.to_string())?;
    let exe = workspace.target_dir.join("release").join("cad2bambu.exe");
    let shown = exe.display();
    let bytes = fs::read(&exe).map_err(|e| format!("{shown}: {e}"))?;
    if installer::needs_vc_runtime(&bytes) {
        return Err(format!(
            "{shown} depende de VCRUNTIME140.dll y no arrancaría en un Windows limpio; revisa que RUSTFLAGS no esté definida"
        ));
    }
    let secrets = leaks::secrets(&home, &user, &workspace.root);
    leaks::check("el ejecutable", &bytes, &secrets)?;
    fs::copy(&exe, "dist/cad2bambu.exe").map_err(|e| format!("{shown}: {e}"))?;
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
    let env = |name: &str| env::var(name).ok();
    let sources = installer::sources(&env)?;
    let iscc = installer::find_iscc(&env, &|path: &Path| path.is_file())?;
    installer::check_uv_version(&output(&sources.uv_exe.to_string_lossy(), &["--version"])?)?;
    dist()?;
    let status = Command::new(&iscc)
        .arg("/Qp")
        .args(options)
        .arg(installer::SCRIPT)
        .env(installer::ORCA_DIR_VAR, &sources.orca_dir)
        .env(installer::UV_EXE_VAR, &sources.uv_exe)
        .status()
        .map_err(|e| format!("{}: {e}", iscc.display()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("ISCC no pudo compilar {}", installer::SCRIPT))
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
