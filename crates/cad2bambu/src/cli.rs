use cad2bambu_core::Strength;
use cad2bambu_core::cad_guard::{GUARD_COMMAND, GUARD_WAIT};
use cad2bambu_core::filaments::{MAX_FILAMENTS, slots_from_text};
use cad2bambu_core::{ExpectedFit, Language, tr, validate_expected_geometry};
use cad2bambu_setup::AgentClientKind;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum CliCommand {
    Doctor {
        json: bool,
    },
    Install {
        yes: bool,
        /// Apps de IA que la persona eligió y que `setup` tiene que instalar si faltan.
        clients: Vec<AgentClientKind>,
        no_notify: bool,
    },
    RegisterMcp {
        exe: Option<PathBuf>,
    },
    Build {
        script: PathBuf,
        out: PathBuf,
        name: Option<String>,
        expected_size_mm: Option<[f64; 3]>,
        expected_bodies: Option<usize>,
        expected_fits: Vec<ExpectedFit>,
        json: bool,
    },
    Convert {
        input: PathBuf,
        out: PathBuf,
        colors: Vec<String>,
        name: Option<String>,
        layer_height: Option<f64>,
        material: Option<String>,
        strength: Strength,
        json: bool,
        no_notify: bool,
    },
    Mcp {
        no_notify: bool,
    },
    Language {
        change_to: Option<Language>,
    },
    Filaments {
        change_to: Option<usize>,
    },
    /// Lo usa el instalador en modo silencioso con las apps marcadas; no sale en la ayuda.
    InstallClients {
        clients: Vec<AgentClientKind>,
    },
    /// Lo usa el instalador antes de reemplazar o borrar archivos; no sale en la ayuda.
    StopCadServer,
    /// Uso interno: vigila un trabajo por si cad2bambu termina a la fuerza.
    GuardCadJob {
        record: PathBuf,
        wait: bool,
    },
    /// Lo usa el desinstalador antes de borrar archivos; no sale en la ayuda.
    UnregisterMcp,
    Help,
    Version,
}

pub fn help_text() -> String {
    tr!(
        es: "\
        cad2bambu {}\n\
        Modela piezas paramétricas y genera archivos .3mf y .gcode.3mf listos para Bambu Lab P2S.\n\
        \n\
        USO:\n\
        \x20 cad2bambu <SUBCOMANDO> [OPCIONES]\n\
        \n\
        SUBCOMANDOS:\n\
        \x20 doctor [--json]                                  Revisa si tu PC está lista para crear piezas; no cambia nada\n\
        \x20 setup [--yes] [--clients <apps>] [--no-notify]   Instala lo que falta y conecta cad2bambu a tus apps de IA\n\
        \x20                                                  <apps>: las que quieres instalar, separadas por comas: {}\n\
        \x20                                                  Termina con 0 si todo está listo, 1 si algo falló y 2 si queda algo pendiente\n\
        \x20 install                                          Lo mismo que 'setup'\n\
        \x20 register-mcp [--exe <ruta>]                      Solo conecta cad2bambu a tus apps de IA\n\
        \x20 build --script <ruta.py> --out <dir> [--name <nombre>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--json]\n\
        \x20                                                  Compila script build123d/cad, genera PNG y valida cama, medidas (mm), cuerpos separados\n\
        \x20                                                  y agujeros donde entra otra pieza (diámetro,profundidad en mm)\n\
        \x20 convert --input <ruta.3mf> --out <dir> --colors <#RRGGBB,...> [--name <nombre>] [--layer-height <mm>] [--material <nombre>] [--strength <normal|strong>] [--json] [--no-notify]\n\
        \x20                                                  Empaqueta proyecto .3mf P2S y lamina .gcode.3mf\n\
        \x20 mcp [--no-notify]                                Inicia el servidor MCP stdio para clientes IA\n\
        \x20 language [es|en]                                 Muestra el idioma o lo cambia a español o inglés\n\
        \x20 filaments [N]                                    Muestra cuántos filamentos puedes cargar o guarda ese número (1 a 20)\n\
        \x20 help, --help, -h                                 Muestra esta ayuda\n\
        \x20 version, --version, -V                           Muestra la versión\n\
        \n\
        IDIOMA:\n\
        \x20 La variable CAD2BAMBU_LANG=es|en tiene prioridad sobre el idioma guardado con 'language'.\n\
        \n\
        AVISOS:\n\
        \x20 --no-notify o la variable CAD2BAMBU_NO_NOTIFY=1 desactivan las notificaciones de Windows.\n\
        ",
        en: "\
        cad2bambu {}\n\
        Models parametric parts and creates .3mf and .gcode.3mf files ready for the Bambu Lab P2S.\n\
        \n\
        USAGE:\n\
        \x20 cad2bambu <SUBCOMMAND> [OPTIONS]\n\
        \n\
        SUBCOMMANDS:\n\
        \x20 doctor [--json]                                  Checks if your PC is ready to create parts; changes nothing\n\
        \x20 setup [--yes] [--clients <apps>] [--no-notify]   Installs what is missing and connects cad2bambu to your AI apps\n\
        \x20                                                  <apps>: the ones you want to install, separated by commas: {}\n\
        \x20                                                  Ends with 0 if everything is ready, 1 if something failed and 2 if something is pending\n\
        \x20 install                                          Same as 'setup'\n\
        \x20 register-mcp [--exe <path>]                      Only connects cad2bambu to your AI apps\n\
        \x20 build --script <path.py> --out <dir> [--name <name>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--json]\n\
        \x20                                                  Runs a build123d/cad script, creates PNGs and checks the bed, size (mm), separate bodies\n\
        \x20                                                  and holes another part goes into (diameter,depth in mm)\n\
        \x20 convert --input <path.3mf> --out <dir> --colors <#RRGGBB,...> [--name <name>] [--layer-height <mm>] [--material <name>] [--strength <normal|strong>] [--json] [--no-notify]\n\
        \x20                                                  Packages a P2S .3mf project and slices the .gcode.3mf\n\
        \x20 mcp [--no-notify]                                Starts the MCP stdio server for AI clients\n\
        \x20 language [es|en]                                 Shows the language, or changes it to Spanish or English\n\
        \x20 filaments [N]                                    Shows how many filaments you can load, or saves it (1 to 20)\n\
        \x20 help, --help, -h                                 Shows this help\n\
        \x20 version, --version, -V                           Shows the version\n\
        \n\
        LANGUAGE:\n\
        \x20 The variable CAD2BAMBU_LANG=es|en takes priority over the language saved with 'language'.\n\
        \n\
        NOTIFICATIONS:\n\
        \x20 --no-notify or the variable CAD2BAMBU_NO_NOTIFY=1 turns off Windows notifications.\n\
        ",
        env!("CARGO_PKG_VERSION"),
        client_names(),
    )
}

fn client_names() -> String {
    AgentClientKind::ALL
        .map(|client| client.option_name())
        .join(",")
}

pub fn version_text() -> String {
    format!("cad2bambu {}", env!("CARGO_PKG_VERSION"))
}

pub fn parse_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let items: Vec<String> = args.into_iter().map(Into::into).collect();
    let Some((first, rest)) = items.split_first() else {
        return Err(tr!(
            es: "Falta un subcomando.\n\n{}",
            en: "A subcommand is missing.\n\n{}",
            help_text(),
        ));
    };

    match first.as_str() {
        "--help" | "-h" | "help" => Ok(CliCommand::Help),
        "--version" | "-V" | "version" => Ok(CliCommand::Version),
        "doctor" => parse_doctor(rest),
        "install" | "setup" => parse_install(rest),
        "register-mcp" => parse_register_mcp(rest),
        "build" => parse_build(rest),
        "convert" => parse_convert(rest),
        "mcp" => parse_mcp(rest),
        "language" => parse_language(rest),
        "filaments" => parse_filaments(rest),
        "install-clients" if rest.len() == 1 => {
            parse_clients(&rest[0]).map(|clients| CliCommand::InstallClients { clients })
        }
        "stop-cad-server" if rest.is_empty() => Ok(CliCommand::StopCadServer),
        "unregister-mcp" if rest.is_empty() => Ok(CliCommand::UnregisterMcp),
        GUARD_COMMAND if rest.len() == 1 || (rest.len() == 2 && rest[1] == GUARD_WAIT) => {
            Ok(CliCommand::GuardCadJob {
                record: PathBuf::from(&rest[0]),
                wait: rest.len() == 2,
            })
        }
        other => Err(tr!(
            es: "Subcomando desconocido: '{other}'.\n\n{}",
            en: "Unknown subcommand: '{other}'.\n\n{}",
            help_text(),
        )),
    }
}

fn parse_doctor(args: &[String]) -> Result<CliCommand, String> {
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--json" => json = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para doctor: '{other}'.",
                    en: "Unknown option for doctor: '{other}'.",
                ));
            }
        }
    }
    Ok(CliCommand::Doctor { json })
}

fn parse_install(args: &[String]) -> Result<CliCommand, String> {
    let mut yes = false;
    let mut clients = Vec::new();
    let mut no_notify = false;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--yes" | "-y" => yes = true,
            "--clients" => clients = parse_clients(&next_value(args, &mut idx, "--clients")?)?,
            "--no-notify" => no_notify = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para install/setup: '{other}'.",
                    en: "Unknown option for install/setup: '{other}'.",
                ));
            }
        }
        idx += 1;
    }
    Ok(CliCommand::Install {
        yes,
        clients,
        no_notify,
    })
}

fn parse_clients(list: &str) -> Result<Vec<AgentClientKind>, String> {
    let find = |name: &str| {
        AgentClientKind::ALL
            .into_iter()
            .find(|client| client.option_name() == name.trim())
            .ok_or_else(|| {
                tr!(
                    es: "App de IA desconocida: '{name}'. Usa una o varias de estas, separadas por comas: {}.",
                    en: "Unknown AI app: '{name}'. Use one or more of these, separated by commas: {}.",
                    client_names(),
                )
            })
    };
    list.split(',').map(find).collect()
}

fn parse_register_mcp(args: &[String]) -> Result<CliCommand, String> {
    let mut exe = None;
    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--exe" => {
                let val = next_value(args, &mut idx, "--exe")?;
                exe = Some(PathBuf::from(val));
            }
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para register-mcp: '{other}'.",
                    en: "Unknown option for register-mcp: '{other}'.",
                ));
            }
        }
        idx += 1;
    }
    Ok(CliCommand::RegisterMcp { exe })
}

fn parse_build(args: &[String]) -> Result<CliCommand, String> {
    let mut script: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut name: Option<String> = None;
    let mut expected_size_mm: Option<[f64; 3]> = None;
    let mut expected_bodies: Option<usize> = None;
    let mut expected_fits = Vec::new();
    let mut json = false;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--script" => {
                let val = next_value(args, &mut idx, "--script")?;
                script = Some(PathBuf::from(val));
            }
            "--out" => {
                let val = next_value(args, &mut idx, "--out")?;
                out = Some(PathBuf::from(val));
            }
            "--name" => {
                let val = next_value(args, &mut idx, "--name")?;
                if val.trim().is_empty() {
                    return Err(tr!(
                        es: "--name no puede estar vacío.",
                        en: "--name cannot be empty.",
                    ));
                }
                name = Some(val.trim().to_string());
            }
            "--expected-size" => {
                let val = next_value(args, &mut idx, "--expected-size")?;
                expected_size_mm = Some(parse_expected_size(&val).ok_or_else(|| {
                    tr!(
                        es: "--expected-size necesita tres medidas en milímetros mayores que cero, separadas por comas; por ejemplo 40,31,48.5 (recibido: '{val}').",
                        en: "--expected-size needs three sizes in millimeters greater than zero, separated by commas; for example 40,31,48.5 (received: '{val}').",
                    )
                })?);
            }
            "--expected-bodies" => {
                let val = next_value(args, &mut idx, "--expected-bodies")?;
                let bodies = val.trim().parse().ok().filter(|bodies| *bodies >= 1);
                expected_bodies = Some(bodies.ok_or_else(|| {
                    tr!(
                        es: "--expected-bodies debe ser un número entero de 1 en adelante (recibido: '{val}').",
                        en: "--expected-bodies must be a whole number, 1 or more (received: '{val}').",
                    )
                })?);
            }
            "--expected-fit" => {
                let val = next_value(args, &mut idx, "--expected-fit")?;
                expected_fits.push(parse_expected_fit(&val).ok_or_else(|| {
                    tr!(
                        es: "--expected-fit necesita el diámetro y la profundidad de un agujero en milímetros, separados por una coma; por ejemplo 22.2,7 (recibido: '{val}').",
                        en: "--expected-fit needs the diameter and depth of a hole in millimeters, separated by a comma; for example 22.2,7 (received: '{val}').",
                    )
                })?);
            }
            "--json" => json = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para build: '{other}'.",
                    en: "Unknown option for build: '{other}'.",
                ));
            }
        }
        idx += 1;
    }

    let script = script.ok_or_else(|| {
        tr!(
            es: "Falta el argumento obligatorio --script <ruta.py>.",
            en: "The required argument --script <path.py> is missing.",
        )
    })?;
    let out = out.ok_or_else(|| {
        tr!(
            es: "Falta el argumento obligatorio --out <dir>.",
            en: "The required argument --out <dir> is missing.",
        )
    })?;
    Ok(CliCommand::Build {
        script,
        out,
        name,
        expected_size_mm,
        expected_bodies,
        expected_fits,
        json,
    })
}

fn parse_expected_size(raw: &str) -> Option<[f64; 3]> {
    let size = parse_measures(raw)?;
    validate_expected_geometry(Some(size), None, &[]).ok()?;
    Some(size)
}

fn parse_expected_fit(raw: &str) -> Option<ExpectedFit> {
    let [diameter_mm, depth_mm] = parse_measures(raw)?;
    let fit = ExpectedFit {
        diameter_mm,
        depth_mm,
    };
    validate_expected_geometry(None, None, &[fit]).ok()?;
    Some(fit)
}

fn parse_measures<const N: usize>(raw: &str) -> Option<[f64; N]> {
    let measures: Vec<f64> = raw
        .split(',')
        .map(|measure| measure.trim().parse().ok())
        .collect::<Option<_>>()?;
    measures.try_into().ok()
}

fn parse_convert(args: &[String]) -> Result<CliCommand, String> {
    let mut input: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    let mut colors_raw: Option<String> = None;
    let mut name: Option<String> = None;
    let mut layer_height: Option<f64> = None;
    let mut material: Option<String> = None;
    let mut strength = Strength::Normal;
    let mut json = false;
    let mut no_notify = false;

    let mut idx = 0;
    while idx < args.len() {
        match args[idx].as_str() {
            "--input" => {
                let val = next_value(args, &mut idx, "--input")?;
                input = Some(PathBuf::from(val));
            }
            "--out" => {
                let val = next_value(args, &mut idx, "--out")?;
                out = Some(PathBuf::from(val));
            }
            "--colors" => {
                let val = next_value(args, &mut idx, "--colors")?;
                colors_raw = Some(val);
            }
            "--name" => {
                let val = next_value(args, &mut idx, "--name")?;
                if val.trim().is_empty() {
                    return Err(tr!(
                        es: "--name no puede estar vacío.",
                        en: "--name cannot be empty.",
                    ));
                }
                name = Some(val.trim().to_string());
            }
            "--layer-height" => {
                let val = next_value(args, &mut idx, "--layer-height")?;
                let parsed = val.trim().parse::<f64>().map_err(|_| {
                    tr!(
                        es: "--layer-height debe ser numérico en milímetros (recibido: '{val}').",
                        en: "--layer-height must be a number in millimeters (received: '{val}').",
                    )
                })?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return Err(tr!(
                        es: "--layer-height debe ser un número positivo.",
                        en: "--layer-height must be a positive number.",
                    ));
                }
                layer_height = Some(parsed);
            }
            "--material" => material = Some(next_value(args, &mut idx, "--material")?),
            "--strength" => {
                let val = next_value(args, &mut idx, "--strength")?;
                strength = Strength::from_text(&val).map_err(|e| e.to_string())?;
            }
            "--json" => json = true,
            "--no-notify" => no_notify = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para convert: '{other}'.",
                    en: "Unknown option for convert: '{other}'.",
                ));
            }
        }
        idx += 1;
    }

    let input = input.ok_or_else(|| {
        tr!(
            es: "Falta el argumento obligatorio --input <ruta.3mf>.",
            en: "The required argument --input <path.3mf> is missing.",
        )
    })?;
    let out = out.ok_or_else(|| {
        tr!(
            es: "Falta el argumento obligatorio --out <dir>.",
            en: "The required argument --out <dir> is missing.",
        )
    })?;
    let colors_str = colors_raw.ok_or_else(|| {
        tr!(
            es: "Falta el argumento obligatorio --colors <#RRGGBB,...>.",
            en: "The required argument --colors <#RRGGBB,...> is missing.",
        )
    })?;
    if colors_str.trim().is_empty() {
        return Err(tr!(
            es: "--colors debe incluir al menos un color en formato #RRGGBB.",
            en: "--colors must include at least one color in #RRGGBB format.",
        ));
    }
    let colors: Vec<String> = colors_str
        .split(',')
        .map(|color| color.trim().to_string())
        .collect();
    if colors.iter().any(String::is_empty) {
        return Err(tr!(
            es: "A --colors le falta un color o le sobra una coma (recibido: '{colors_str}').",
            en: "--colors is missing a color or has an extra comma (received: '{colors_str}').",
        ));
    }

    Ok(CliCommand::Convert {
        input,
        out,
        colors,
        name,
        layer_height,
        material,
        strength,
        json,
        no_notify,
    })
}

fn parse_mcp(args: &[String]) -> Result<CliCommand, String> {
    let mut no_notify = false;
    for arg in args {
        match arg.as_str() {
            "--no-notify" => no_notify = true,
            "--help" | "-h" => return Ok(CliCommand::Help),
            other => {
                return Err(tr!(
                    es: "Opción desconocida para mcp: '{other}'.",
                    en: "Unknown option for mcp: '{other}'.",
                ));
            }
        }
    }
    Ok(CliCommand::Mcp { no_notify })
}

fn parse_language(args: &[String]) -> Result<CliCommand, String> {
    match args {
        [] => Ok(CliCommand::Language { change_to: None }),
        [arg] if matches!(arg.as_str(), "--help" | "-h") => Ok(CliCommand::Help),
        [code] if Language::from_code(code).is_some() => Ok(CliCommand::Language {
            change_to: Language::from_code(code),
        }),
        _ => Err(tr!(
            es: "Idioma no disponible: '{}'. Usa 'cad2bambu language es' o 'cad2bambu language en'.",
            en: "Language not available: '{}'. Use 'cad2bambu language es' or 'cad2bambu language en'.",
            args.join(" "),
        )),
    }
}

fn parse_filaments(args: &[String]) -> Result<CliCommand, String> {
    let change_to = match args {
        [] => return Ok(CliCommand::Filaments { change_to: None }),
        [arg] if matches!(arg.as_str(), "--help" | "-h") => return Ok(CliCommand::Help),
        [count] => slots_from_text(count),
        _ => None,
    };
    match change_to {
        Some(_) => Ok(CliCommand::Filaments { change_to }),
        None => Err(tr!(
            es: "Cantidad de filamentos no válida: '{}'. Usa 'cad2bambu filaments N' con N de 1 a {MAX_FILAMENTS}.",
            en: "Invalid number of filaments: '{}'. Use 'cad2bambu filaments N' with N from 1 to {MAX_FILAMENTS}.",
            args.join(" "),
        )),
    }
}

fn next_value(args: &[String], idx: &mut usize, flag: &str) -> Result<String, String> {
    let next = *idx + 1;
    if next >= args.len() {
        return Err(tr!(
            es: "La opción {flag} requiere un valor.",
            en: "The option {flag} needs a value.",
        ));
    }
    *idx = next;
    Ok(args[next].clone())
}

pub fn default_job_name(explicit: Option<String>, source_path: &Path) -> String {
    if let Some(name) = explicit {
        return name;
    }
    let stem = source_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    // El modelo de un trabajo se llama `<trabajo>.cad.3mf`.
    let is_3mf = source_path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("3mf"));
    let name = match stem.rsplit_once('.') {
        Some((name, suffix)) if is_3mf && suffix.eq_ignore_ascii_case("cad") => name,
        _ => stem,
    }
    .trim();
    if name.is_empty() {
        tr!(es: "modelo", en: "model")
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cad2bambu_core::lang::use_in_this_thread;

    #[test]
    fn default_job_name_drops_the_whole_model_suffix() {
        for (source, expected) in [
            ("x.cad.3mf", "x"),
            (r"C:\Diseños\Cajón pequeño.CAD.3MF", "Cajón pequeño"),
            ("x.3mf", "x"),
            ("caja.v1.3mf", "caja.v1"),
            ("x.cad.py", "x.cad"),
            ("pieza.py", "pieza"),
        ] {
            assert_eq!(default_job_name(None, Path::new(source)), expected);
        }
        for (language, expected) in [(Language::Es, "modelo"), (Language::En, "model")] {
            let _language = use_in_this_thread(language);
            assert_eq!(default_job_name(None, Path::new(" .cad.3mf")), expected);
        }
        let explicit = default_job_name(Some("otro.cad".into()), Path::new("x.cad.3mf"));
        assert_eq!(explicit, "otro.cad");
    }

    #[test]
    fn help_describes_the_same_subcommands_in_both_languages() {
        let [spanish, english] = Language::ALL.map(|language| {
            let _language = use_in_this_thread(language);
            help_text()
        });
        assert!(spanish.contains("USO:") && spanish.contains("Muestra la versión"));
        assert!(english.contains("USAGE:") && english.contains("Shows the version"));
        assert!(english.is_ascii());
        let options = |help: &str| -> Vec<String> {
            help.split(|c: char| c.is_whitespace() || c == '[' || c == ']')
                .filter(|word| word.starts_with("--"))
                .map(str::to_string)
                .collect()
        };
        assert_eq!(options(&spanish), options(&english));
        for name in [
            "doctor",
            "install",
            "setup",
            "register-mcp",
            "build",
            "convert",
            "mcp",
            "language",
            "filaments",
        ] {
            for help in [&spanish, &english] {
                assert!(help.contains(&format!("\n  {name} ")), "{name}");
            }
        }
        for internal in ["stop-cad-server", "unregister-mcp", GUARD_COMMAND] {
            assert!(!format!("{spanish}{english}").contains(internal));
        }
    }

    #[test]
    fn argument_errors_use_the_current_language() {
        let errors = |language| {
            let _language = use_in_this_thread(language);
            [
                &["inventado"][..],
                &["build", "--out", "x"],
                &["convert", "--colors"],
                &["language", "fr"],
            ]
            .map(|args| parse_args(args.iter().copied()).unwrap_err())
        };
        for (language, starts) in [
            (
                Language::Es,
                [
                    "Subcomando desconocido: 'inventado'.\n\ncad2bambu",
                    "Falta el argumento obligatorio --script",
                    "La opción --colors requiere un valor.",
                    "Idioma no disponible: 'fr'.",
                ],
            ),
            (
                Language::En,
                [
                    "Unknown subcommand: 'inventado'.\n\ncad2bambu",
                    "The required argument --script",
                    "The option --colors needs a value.",
                    "Language not available: 'fr'.",
                ],
            ),
        ] {
            for (error, start) in errors(language).iter().zip(starts) {
                assert!(error.starts_with(start), "{error}");
            }
        }
    }

    #[test]
    fn parses_language_and_the_internal_stop_command() {
        for (args, change_to) in [
            (&["language"][..], None),
            (&["language", "es"], Some(Language::Es)),
            (&["language", "EN"], Some(Language::En)),
        ] {
            assert_eq!(
                parse_args(args.iter().copied()).unwrap(),
                CliCommand::Language { change_to }
            );
        }
        assert!(parse_args(["language", "es", "en"]).is_err());
        assert_eq!(
            parse_args(["stop-cad-server"]).unwrap(),
            CliCommand::StopCadServer
        );
        assert!(parse_args(["stop-cad-server", "x"]).is_err());
        for (args, wait) in [
            ([GUARD_COMMAND, "ficha"].as_slice(), false),
            (&[GUARD_COMMAND, "ficha", GUARD_WAIT], true),
        ] {
            assert_eq!(
                parse_args(args.iter().copied()).unwrap(),
                CliCommand::GuardCadJob {
                    record: PathBuf::from("ficha"),
                    wait,
                }
            );
        }
        assert!(parse_args([GUARD_COMMAND]).is_err());
        assert!(parse_args([GUARD_COMMAND, "ficha", "x"]).is_err());
        assert_eq!(
            parse_args(["unregister-mcp"]).unwrap(),
            CliCommand::UnregisterMcp
        );
        assert!(parse_args(["unregister-mcp", "x"]).is_err());
    }

    #[test]
    fn parses_filaments_and_rejects_counts_outside_one_to_twenty() {
        for (args, change_to) in [
            (&["filaments"][..], None),
            (&["filaments", "1"], Some(1)),
            (&["filaments", "12"], Some(12)),
            (&["filaments", "20"], Some(20)),
        ] {
            assert_eq!(
                parse_args(args.iter().copied()).unwrap(),
                CliCommand::Filaments { change_to }
            );
        }
        assert_eq!(
            parse_args(["filaments", "--help"]).unwrap(),
            CliCommand::Help
        );
        for (language, start) in [
            (Language::Es, "Cantidad de filamentos no válida: "),
            (Language::En, "Invalid number of filaments: "),
        ] {
            let _language = use_in_this_thread(language);
            for args in [
                &["filaments", "0"][..],
                &["filaments", "21"],
                &["filaments", "ocho"],
                &["filaments", "4", "8"],
            ] {
                let error = parse_args(args.iter().copied()).unwrap_err();
                assert!(error.starts_with(start), "{error}");
                assert!(error.contains("cad2bambu filaments N"), "{error}");
            }
        }
    }

    #[test]
    fn parses_doctor_and_flags() {
        assert_eq!(
            parse_args(["doctor"]).unwrap(),
            CliCommand::Doctor { json: false }
        );
        assert_eq!(
            parse_args(["doctor", "--json"]).unwrap(),
            CliCommand::Doctor { json: true }
        );
        assert!(parse_args(["doctor", "--unknown"]).is_err());
    }

    #[test]
    fn parses_install_and_setup_alias() {
        for name in ["install", "setup"] {
            assert_eq!(
                parse_args([name]).unwrap(),
                CliCommand::Install {
                    yes: false,
                    clients: vec![],
                    no_notify: false
                }
            );
            assert_eq!(
                parse_args([
                    name,
                    "--yes",
                    "--clients",
                    "codex-cli, agy-cli",
                    "--no-notify"
                ])
                .unwrap(),
                CliCommand::Install {
                    yes: true,
                    clients: vec![AgentClientKind::CodexCli, AgentClientKind::AgyCli],
                    no_notify: true
                }
            );
        }
        for client in AgentClientKind::ALL {
            let name = client.option_name();
            assert!(help_text().contains(name), "{name}");
            assert_eq!(
                parse_args(["install-clients", name]).unwrap(),
                CliCommand::InstallClients {
                    clients: vec![client]
                }
            );
        }
        for wrong in ["", "codex", "codex-cli,", "Codex-CLI"] {
            let err = parse_args(["setup", "--clients", wrong]).unwrap_err();
            assert!(err.contains("codex-cli"), "{err}");
        }
        assert!(parse_args(["setup", "--clients"]).is_err());
        assert!(parse_args(["setup", "--bad"]).is_err());
    }

    #[test]
    fn parses_register_mcp_with_and_without_exe() {
        assert_eq!(
            parse_args(["register-mcp"]).unwrap(),
            CliCommand::RegisterMcp { exe: None }
        );
        assert_eq!(
            parse_args(["register-mcp", "--exe", r"C:\Apps\cad2bambu.exe"]).unwrap(),
            CliCommand::RegisterMcp {
                exe: Some(PathBuf::from(r"C:\Apps\cad2bambu.exe"))
            }
        );
        assert!(parse_args(["register-mcp", "--exe"]).is_err());
    }

    #[test]
    fn parses_build_required_and_optional_flags() {
        assert_eq!(
            parse_args([
                "build", "--script", "pieza.py", "--out", "salida", "--name", "mi_pieza", "--json"
            ])
            .unwrap(),
            CliCommand::Build {
                script: PathBuf::from("pieza.py"),
                out: PathBuf::from("salida"),
                name: Some("mi_pieza".into()),
                expected_size_mm: None,
                expected_bodies: None,
                expected_fits: Vec::new(),
                json: true,
            }
        );
        assert_eq!(
            parse_args(["build", "--script", "pieza.py", "--out", "salida"]).unwrap(),
            CliCommand::Build {
                script: PathBuf::from("pieza.py"),
                out: PathBuf::from("salida"),
                name: None,
                expected_size_mm: None,
                expected_bodies: None,
                expected_fits: Vec::new(),
                json: false,
            }
        );
        assert!(parse_args(["build", "--out", "salida"]).is_err());
        assert!(parse_args(["build", "--script", "pieza.py"]).is_err());
    }

    fn build_with(options: &[&str]) -> Result<CliCommand, String> {
        parse_args(
            [
                &["build", "--script", "pieza.py", "--out", "salida"],
                options,
            ]
            .concat(),
        )
    }

    #[test]
    fn build_accepts_the_expected_size_and_bodies_together_or_apart() {
        for (options, size, bodies) in [
            (
                &["--expected-size", "40, 31,48.5", "--expected-bodies", "2"][..],
                Some([40.0, 31.0, 48.5]),
                Some(2),
            ),
            (
                &["--expected-size", "40,31,48"],
                Some([40.0, 31.0, 48.0]),
                None,
            ),
            (&["--expected-bodies", "1"], None, Some(1)),
        ] {
            let Ok(CliCommand::Build {
                expected_size_mm,
                expected_bodies,
                ..
            }) = build_with(options)
            else {
                panic!("{options:?}");
            };
            assert_eq!((expected_size_mm, expected_bodies), (size, bodies));
        }
    }

    #[test]
    fn build_accepts_one_expected_fit_per_hole() {
        let options = ["--expected-fit", "22.2,7", "--expected-fit", "6.1, 2"];
        let Ok(CliCommand::Build { expected_fits, .. }) = build_with(&options) else {
            panic!("{options:?}");
        };
        let sizes: Vec<[f64; 2]> = expected_fits
            .iter()
            .map(|fit| [fit.diameter_mm, fit.depth_mm])
            .collect();
        assert_eq!(sizes, [[22.2, 7.0], [6.1, 2.0]]);
    }

    #[test]
    fn build_rejects_an_impossible_expected_size_body_count_or_fit() {
        for (option, values) in [
            (
                "--expected-size",
                &[
                    "40,31",
                    "40,31,48,5",
                    "40,31,0",
                    "40,31,-48",
                    "40,31,NaN",
                    "40,31,inf",
                    "40x31x48",
                    "",
                ][..],
            ),
            ("--expected-bodies", &["0", "-1", "1.5", "uno", ""]),
            (
                "--expected-fit",
                &[
                    "22.2", "22.2,0", "-22.2,7", "22.2,7,1", "22.2x7", "NaN,7", "",
                ],
            ),
        ] {
            for value in values {
                let err = build_with(&[option, value]).unwrap_err();
                assert!(err.starts_with(option), "{value}: {err}");
            }
            assert!(build_with(&[option]).is_err(), "{option}");
        }
    }

    #[test]
    fn parses_convert_single_and_multicolor() {
        assert_eq!(
            parse_args([
                "convert",
                "--input",
                "pieza.3mf",
                "--out",
                "salida",
                "--colors",
                "#4A6FA5, #D9822B",
                "--name",
                "caja",
                "--layer-height",
                "0.16",
                "--material",
                "PETG HF",
                "--strength",
                "strong",
                "--json",
                "--no-notify"
            ])
            .unwrap(),
            CliCommand::Convert {
                input: PathBuf::from("pieza.3mf"),
                out: PathBuf::from("salida"),
                colors: vec!["#4A6FA5".into(), "#D9822B".into()],
                name: Some("caja".into()),
                layer_height: Some(0.16),
                material: Some("PETG HF".into()),
                strength: Strength::Strong,
                json: true,
                no_notify: true,
            }
        );
        assert!(parse_args(["convert", "--input", "a.3mf", "--out", "b"]).is_err());
        let unknown = "convert --input a.3mf --out b --colors #4A6FA5 --strength fuerte";
        let err = parse_args(unknown.split(' ')).unwrap_err();
        assert!(err.contains("strong"), "{err}");
        assert!(
            parse_args([
                "convert", "--input", "a.3mf", "--out", "b", "--colors", "   "
            ])
            .is_err()
        );
        assert!(
            parse_args([
                "convert",
                "--input",
                "a.3mf",
                "--out",
                "b",
                "--colors",
                "#FFFFFF",
                "--layer-height",
                "abc"
            ])
            .is_err()
        );
    }

    #[test]
    fn a_missing_color_between_commas_is_rejected() {
        for colors in ["#FF0000,", ",#FF0000", "#FF0000, ,#00FF00", ","] {
            for (language, start) in [
                (Language::Es, "A --colors le falta un color"),
                (Language::En, "--colors is missing a color"),
            ] {
                let _language = use_in_this_thread(language);
                let args = ["convert", "--input", "a.3mf", "--out", "b", "--colors"];
                let err = parse_args(args.into_iter().chain([colors])).unwrap_err();
                assert!(err.starts_with(start), "{colors}: {err}");
                assert!(err.contains(&format!("'{colors}'")), "{err}");
            }
        }
    }

    #[test]
    fn parses_mcp_help_version_and_rejects_empty_or_unknown() {
        assert_eq!(
            parse_args(["mcp"]).unwrap(),
            CliCommand::Mcp { no_notify: false }
        );
        assert_eq!(
            parse_args(["mcp", "--no-notify"]).unwrap(),
            CliCommand::Mcp { no_notify: true }
        );
        assert!(parse_args(["mcp", "--no-notify", "--extra"]).is_err());
        assert_eq!(parse_args(["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["-h"]).unwrap(), CliCommand::Help);
        assert_eq!(parse_args(["--version"]).unwrap(), CliCommand::Version);
        assert_eq!(parse_args(["-V"]).unwrap(), CliCommand::Version);
        assert!(parse_args::<_, &str>([]).is_err());
        assert!(parse_args(["desconocido"]).is_err());
        assert!(parse_args(["mcp", "--extra"]).is_err());
    }
}
