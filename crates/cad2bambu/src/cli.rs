use cad2bambu_core::Strength;
use cad2bambu_core::cad_guard::{GUARD_COMMAND, GUARD_WAIT};
use cad2bambu_core::filaments::{MAX_FILAMENTS, slots_from_text};
use cad2bambu_core::{
    ExpectedDistance, ExpectedFit, FitShape, Language, Profile, tr, validate_expected_geometry,
};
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
        expected_distances: Vec<ExpectedDistance>,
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
    /// Lo usa el instalador después de actualizar; no sale en la ayuda.
    RefreshSkill,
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
        \x20 build --script <ruta.py> --out <dir> [--name <nombre>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--expected-distance <N,N,mm>]... [--json]\n\
        \x20                                                  Compila script build123d/cad, genera PNG y valida cama, medidas (mm), cuerpos separados\n\
        \x20                                                  y agujeros donde entra otra pieza (diámetro,profundidad en mm). Otras formas: hexagon:entre caras,profundidad;\n\
        \x20                                                  slot: o rectangle:largo,ancho,profundidad; d:diámetro,ancho,profundidad. Para una espiga, pon peg: delante.\n\
        \x20                                                  --expected-distance: de qué encaje a cuál, por su orden desde 1, y cuántos mm de centro a centro\n\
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
        \x20 build --script <path.py> --out <dir> [--name <name>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--expected-distance <N,N,mm>]... [--json]\n\
        \x20                                                  Runs a build123d/cad script, creates PNGs and checks the bed, size (mm), separate bodies\n\
        \x20                                                  and holes another part goes into (diameter,depth in mm). Other shapes: hexagon:across flats,depth;\n\
        \x20                                                  slot: or rectangle:length,width,depth; d:diameter,width,depth. For a peg, put peg: in front.\n\
        \x20                                                  --expected-distance: from which fit to which one, by their order from 1, and how many mm from center to center\n\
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
        "refresh-skill" if rest.is_empty() => Ok(CliCommand::RefreshSkill),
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
    let mut expected_distances = Vec::new();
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
                        es: "--expected-fit necesita las medidas de un agujero en milímetros, separadas por comas: el diámetro y la profundidad, como 22.2,7, o la forma delante, como hexagon:5.5,2.5 o peg:d:6,5,10 (recibido: '{val}').",
                        en: "--expected-fit needs the sizes of a hole in millimeters, separated by commas: the diameter and the depth, such as 22.2,7, or the shape in front, such as hexagon:5.5,2.5 or peg:d:6,5,10 (received: '{val}').",
                    )
                })?);
            }
            "--expected-distance" => {
                let val = next_value(args, &mut idx, "--expected-distance")?;
                expected_distances.push(parse_expected_distance(&val).ok_or_else(|| {
                    tr!(
                        es: "--expected-distance necesita dos encajes, por su orden desde 1, y los milímetros de centro a centro; por ejemplo 1,2,31 (recibido: '{val}').",
                        en: "--expected-distance needs two fits, by their order from 1, and the millimeters from center to center; for example 1,2,31 (received: '{val}').",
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
    validate_expected_geometry(None, None, &expected_fits, &[])
        .map_err(|e| format!("--expected-fit: {e}"))?;
    validate_expected_geometry(None, None, &expected_fits, &expected_distances)
        .map_err(|e| format!("--expected-distance: {e}"))?;
    Ok(CliCommand::Build {
        script,
        out,
        name,
        expected_size_mm,
        expected_bodies,
        expected_fits,
        expected_distances,
        json,
    })
}

fn parse_expected_size(raw: &str) -> Option<[f64; 3]> {
    let size = parse_measures(raw)?;
    validate_expected_geometry(Some(size), None, &[], &[]).ok()?;
    Some(size)
}

fn parse_expected_fit(raw: &str) -> Option<ExpectedFit> {
    let (peg, rest) = match raw.trim().strip_prefix("peg:") {
        Some(rest) => (true, rest),
        None => (false, raw),
    };
    let (shape, sizes) = match rest.split_once(':') {
        Some((name, sizes)) => {
            let name = name.trim();
            let shape = FitShape::ALL
                .into_iter()
                .find(|shape| shape.name() == name)?;
            (shape, sizes)
        }
        None => (FitShape::Round, rest),
    };
    let (diameter_mm, width_mm, length_mm, depth_mm) = match shape {
        FitShape::Round => {
            let [diameter, depth] = parse_measures(sizes)?;
            (Some(diameter), None, None, depth)
        }
        FitShape::Hexagon => {
            let [width, depth] = parse_measures(sizes)?;
            (None, Some(width), None, depth)
        }
        FitShape::Slot | FitShape::Rectangle => {
            let [length, width, depth] = parse_measures(sizes)?;
            (None, Some(width), Some(length), depth)
        }
        FitShape::D => {
            let [diameter, width, depth] = parse_measures(sizes)?;
            (Some(diameter), Some(width), None, depth)
        }
    };
    let profile = Profile {
        shape,
        diameter_mm,
        width_mm,
        length_mm,
        depth_mm,
    };
    let fit = ExpectedFit { profile, peg };
    validate_expected_geometry(None, None, &[fit], &[]).ok()?;
    Some(fit)
}

fn parse_expected_distance(raw: &str) -> Option<ExpectedDistance> {
    let mut parts = raw.split(',').map(str::trim);
    let distance = ExpectedDistance {
        from: parts.next()?.parse().ok()?,
        to: parts.next()?.parse().ok()?,
        mm: parts.next()?.parse().ok()?,
    };
    parts.next().is_none().then_some(distance)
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
        for internal in [
            "stop-cad-server",
            "refresh-skill",
            "unregister-mcp",
            GUARD_COMMAND,
        ] {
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
                expected_distances: Vec::new(),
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
                expected_distances: Vec::new(),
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
    fn build_accepts_one_expected_fit_per_hole_and_the_distances_between_them() {
        let values = [
            "22.2,7",
            "round: 6.1, 2",
            "hexagon:5.5,2.5",
            "slot:12,4,3",
            "peg:rectangle:20,10,5",
            "peg:d:6,5,10",
        ];
        let mut options: Vec<&str> = values
            .iter()
            .flat_map(|value| ["--expected-fit", value])
            .collect();
        options.extend(["--expected-distance", "1, 2,31.5"]);
        let Ok(CliCommand::Build {
            expected_fits,
            expected_distances,
            ..
        }) = build_with(&options)
        else {
            panic!("{options:?}");
        };
        let fit = |shape, sizes: [Option<f64>; 3], depth_mm, peg| {
            let [diameter_mm, width_mm, length_mm] = sizes;
            let profile = Profile {
                shape,
                diameter_mm,
                width_mm,
                length_mm,
                depth_mm,
            };
            ExpectedFit { profile, peg }
        };
        assert_eq!(
            expected_fits,
            [
                ExpectedFit::round_hole(22.2, 7.0),
                ExpectedFit::round_hole(6.1, 2.0),
                fit(FitShape::Hexagon, [None, Some(5.5), None], 2.5, false),
                fit(FitShape::Slot, [None, Some(4.0), Some(12.0)], 3.0, false),
                fit(
                    FitShape::Rectangle,
                    [None, Some(10.0), Some(20.0)],
                    5.0,
                    true
                ),
                fit(FitShape::D, [Some(6.0), Some(5.0), None], 10.0, true),
            ]
        );
        let apart = ExpectedDistance {
            from: 1,
            to: 2,
            mm: 31.5,
        };
        assert_eq!(expected_distances, [apart]);

        let beyond = ["--expected-fit", "3.4,5", "--expected-distance", "1,2,31"];
        let err = build_with(&beyond).unwrap_err();
        assert!(err.starts_with("--expected-distance"), "{err}");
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
                    "22.2",
                    "22.2,0",
                    "-22.2,7",
                    "22.2,7,1",
                    "22.2x7",
                    "NaN,7",
                    "",
                    "star:5,3",
                    "peg:",
                    "hexagon:5.5",
                    "slot:4,12,3",
                    "d:5,6,10",
                ],
            ),
            (
                "--expected-distance",
                &["1,2", "1,2,0", "1,1,5", "1.5,2,5", "1,2,5,6", "a,b,c", ""],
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
