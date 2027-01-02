use crate::cad::{PlacedMesh, apply_transform, read_placed_items};
use crate::converter::{
    MODEL_ONLY_RELS, PACKAGE_RELS_ENTRY, PLATE_GCODE_ENTRY, escape_xml_attr, read_part_extruders,
};
use crate::extruders::{ItemExtruders, read_item_colors};
use crate::mesh::is_open;
use crate::pockets::Pocket;
use crate::threemf::{ROOT_MODEL_ENTRY, open_3mf, read_zip_string, rewrite_3mf};
use crate::{CoreError, ErrorCode, PrinterSpec, tr};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

/// Bambu Studio guarda las coordenadas en 32 bits; esto queda muy por encima de ese redondeo y muy
/// por debajo de lo que una impresora puede colocar.
const TOLERANCE_MM: f64 = 0.01;

/// Hueco que Bambu Studio deja entre un soporte y la pieza que descansa en él: a esa distancia una pieza
/// se imprime apoyada, por finas que sean las capas.
const SUPPORT_GAP_MM: f64 = 0.2;

/// Cuerpo del diseño, uno por `<item>` del 3MF de `cad`, en el sitio que le da el script.
pub(crate) struct DesignBody {
    pub name: String,
    /// Desde 1.
    pub extruder: usize,
    mesh: PlacedMesh,
}

impl DesignBody {
    pub fn has_open_mesh(&self) -> bool {
        is_open(&self.mesh.vertices, &self.mesh.triangles)
    }
}

pub(crate) fn read_design(
    source: &Path,
    extruders: &ItemExtruders,
) -> Result<Vec<DesignBody>, CoreError> {
    let items = read_placed_items(source)?.into_iter().enumerate();
    Ok(items
        .map(|(index, item)| {
            let mut mesh = PlacedMesh::default();
            for (_, part) in &item.meshes {
                let first = mesh.vertices.len();
                let part = part.moved(&item.transform);
                mesh.vertices.extend(part.vertices);
                mesh.triangles
                    .extend(part.triangles.iter().map(|face| face.map(|at| first + at)));
            }
            DesignBody {
                name: item.name,
                extruder: extruders.for_item(index),
                mesh,
            }
        })
        .collect())
}

/// Color (`#RRGGBB`) y caja de cada cuerpo que tiene color, donde lo pone el script.
pub(crate) type ColorZone = (String, [[f64; 3]; 2]);

pub(crate) fn read_color_zones(source: &Path) -> Result<Vec<ColorZone>, CoreError> {
    let colors = read_item_colors(&read_zip_string(&mut open_3mf(source)?, ROOT_MODEL_ENTRY)?)?;
    let items = read_placed_items(source)?;
    let zones = colors.into_iter().zip(&items).filter_map(|(color, item)| {
        let placed = item.meshes.iter().map(|(_, mesh)| mesh);
        let points: Vec<_> = placed
            .flat_map(|mesh| used_vertices(&mesh.moved(&item.transform)))
            .collect();
        Some((color?.to_ascii_uppercase(), bounds(&points)))
    });
    Ok(zones.collect())
}

pub(crate) fn write_assembly(
    design: &[DesignBody],
    source: &Path,
    dst: &Path,
    job_name: &str,
    pockets: &[Pocket],
) -> Result<(), CoreError> {
    let model = assembly_model(design, job_name, pockets);
    rewrite_3mf(source, dst, &[], |entry, bytes| {
        Ok(match entry {
            "[Content_Types].xml" => Some(bytes),
            PACKAGE_RELS_ENTRY => Some(MODEL_ONLY_RELS.into()),
            ROOT_MODEL_ENTRY => Some(model.clone().into_bytes()),
            _ => None,
        })
    })
}

/// El diseño como un solo objeto con una parte por cuerpo, en su orden. Con un objeto por cuerpo,
/// Bambu Studio mueve, gira y baja a la cama cada uno por su lado. Las copias llevan cada una su malla
/// porque Bambu Studio da el mismo número a las partes que comparten una, y ese número es lo que
/// relaciona cada parte con su filamento.
fn assembly_model(design: &[DesignBody], job_name: &str, pockets: &[Pocket]) -> String {
    let name = match design {
        [only] => &only.name,
        _ => job_name,
    };
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n<metadata name=\"Title\">{}</metadata>\n<resources>\n",
        escape_xml_attr(job_name)
    );
    let mut components = String::new();
    for (index, body) in design.iter().enumerate() {
        let id = index + 1;
        let _ = write!(
            xml,
            "<object id=\"{id}\" type=\"model\" name=\"{}\">",
            escape_xml_attr(&body.name)
        );
        push_mesh(&mut xml, &body.mesh, pockets);
        xml.push_str("</object>\n");
        let _ = write!(components, "<component objectid=\"{id}\"/>");
    }
    let id = design.len() + 1;
    let _ = write!(
        xml,
        "<object id=\"{id}\" type=\"model\" name=\"{}\"><components>{components}</components></object>\n</resources>\n<build><item objectid=\"{id}\"/></build>\n</model>\n",
        escape_xml_attr(name)
    );
    xml
}

/// El techo de cada hueco va con soportes prohibidos, como al pintarlo en Bambu Studio: ocuparían el sitio
/// de lo que va dentro y no habría por dónde sacarlos.
fn push_mesh(xml: &mut String, mesh: &PlacedMesh, pockets: &[Pocket]) {
    const BLOCKED: &str = " paint_supports=\"8\"";
    xml.push_str("<mesh><vertices>");
    for vertex in &mesh.vertices {
        let [x, y, z] = vertex.map(|value| (value * 1e6).round() / 1e6);
        let _ = write!(xml, "<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>");
    }
    xml.push_str("</vertices><triangles>");
    for face in &mesh.triangles {
        let [a, b, c] = face;
        let corners = face.map(|at| mesh.vertices[at]);
        let is_roof = pockets.iter().any(|pocket| is_roof_of(corners, pocket));
        let paint = if is_roof { BLOCKED } else { "" };
        let _ = write!(xml, "<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"{paint}/>");
    }
    xml.push_str("</triangles></mesh>");
}

/// Mira hacia abajo a la altura del techo y tapa parte del hueco.
fn is_roof_of(corners: [[f64; 3]; 3], pocket: &Pocket) -> bool {
    let is_level = corners
        .iter()
        .all(|corner| (corner[2] - pocket.high[2]).abs() <= TOLERANCE_MM);
    let flat = corners.map(|[x, y, _]| [x, y]);
    let sides = [0, 1, 2].map(|at| {
        let (from, to) = (flat[at], flat[(at + 1) % 3]);
        [to[0] - from[0], to[1] - from[1]]
    });
    let faces_down = sides[0][0] * sides[1][1] - sides[0][1] * sides[1][0] < 0.0;
    if !is_level || !faces_down {
        return false;
    }
    let outline = [0, 1, 2, 3].map(|at| {
        let [x, y] = [at & 1, at >> 1];
        [
            [pocket.low[0], pocket.high[0]][x],
            [pocket.low[1], pocket.high[1]][y],
        ]
    });
    // Dos contornos convexos se solapan si ninguna dirección perpendicular a un lado los separa.
    let across = sides.map(|[x, y]| [-y / x.hypot(y), x / x.hypot(y)]);
    across.iter().chain(&[[1.0, 0.0], [0.0, 1.0]]).all(|way| {
        let span = |points: &[[f64; 2]]| {
            let along = points
                .iter()
                .map(|point| point[0] * way[0] + point[1] * way[1]);
            along.fold([f64::INFINITY, f64::NEG_INFINITY], |[low, high], value| {
                [low.min(value), high.max(value)]
            })
        };
        let ([a_low, a_high], [b_low, b_high]) = (span(&flat), span(&outline));
        a_low + TOLERANCE_MM < b_high && b_low + TOLERANCE_MM < a_high
    })
}

/// Comprueba en las mallas de `delivered` que cada cuerpo del diseño conserva su filamento y, respecto de
/// los demás, su sitio y su giro. Devuelve el movimiento que lleva el diseño entero a la cama.
pub(crate) fn require_design_kept(
    design: &[DesignBody],
    delivered: &Path,
    file_name: &str,
) -> Result<[f64; 12], CoreError> {
    let extruders = read_part_extruders(delivered)?;
    let mut items = read_placed_items(delivered)?;
    let moved: Vec<&str> = match (items.pop(), items.is_empty()) {
        (Some(assembly), true)
            if is_upright_motion(&assembly.transform) && assembly.meshes.len() == design.len() =>
        {
            let mut parts: Vec<_> = assembly
                .meshes
                .iter()
                .map(|(id, mesh)| (extruders.get(id), used_vertices(mesh)))
                .collect();
            let expected: Vec<_> = design
                .iter()
                .map(|body| used_vertices(&body.mesh))
                .collect();
            let [from, _] = bounds(expected.iter().flatten());
            let [to, _] = bounds(parts.iter().flat_map(|(_, points)| points));
            // El laminador elige el origen del objeto: todas las partes comparten ese corrimiento.
            let offset = [0, 1, 2].map(|axis| to[axis] - from[axis]);
            let moved: Vec<&str> = design
                .iter()
                .zip(&expected)
                .filter(|(body, points)| {
                    let points: Vec<[f64; 3]> = points
                        .iter()
                        .map(|point| [0, 1, 2].map(|axis| point[axis] + offset[axis]))
                        .collect();
                    let found = parts.iter().position(|(extruder, part)| {
                        *extruder == Some(&body.extruder) && same_points(&points, part)
                    });
                    found.map(|at| parts.swap_remove(at)).is_none()
                })
                .map(|(body, _)| body.name.as_str())
                .collect();
            if moved.is_empty() {
                let mut to_bed = assembly.transform;
                let origin = apply_transform(&assembly.transform, offset);
                to_bed[9..].copy_from_slice(&origin);
                return Ok(to_bed);
            }
            moved
        }
        _ => design.iter().map(|body| body.name.as_str()).collect(),
    };
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "No se pudo comprobar que estas piezas conserven el sitio, el giro y el filamento del diseño en {file_name}: {}.",
            en: "Could not verify that these parts keep the position, rotation and filament of the design in {file_name}: {}.",
            moved.join(", "),
        ),
        tr!(
            es: "No se entregó ningún archivo. Convierte otra vez el archivo '<job_name>.cad.3mf'; si se repite, comprueba la versión de Bambu Studio.",
            en: "No file was delivered. Convert the file '<job_name>.cad.3mf' again; if it happens again, check the version of Bambu Studio.",
        ),
    ))
}

/// Giro sobre el eje vertical y desplazamiento, sin escala, reflejo ni inclinación.
fn is_upright_motion(t: &[f64; 12]) -> bool {
    let turn = [t[0], t[1], 0.0, -t[1], t[0], 0.0, 0.0, 0.0, 1.0];
    (t[0].hypot(t[1]) - 1.0).abs() < 1e-5 && (0..9).all(|at| (t[at] - turn[at]).abs() < 1e-5)
}

fn used_vertices(mesh: &PlacedMesh) -> Vec<[f64; 3]> {
    let mut used = vec![false; mesh.vertices.len()];
    for &at in mesh.triangles.iter().flatten() {
        used[at] = true;
    }
    let vertices = mesh.vertices.iter().zip(used);
    vertices
        .filter_map(|(vertex, used)| used.then_some(*vertex))
        .collect()
}

fn bounds<'a>(points: impl IntoIterator<Item = &'a [f64; 3]>) -> [[f64; 3]; 2] {
    let empty = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
    points.into_iter().fold(empty, |[low, high], point| {
        [
            [0, 1, 2].map(|axis| low[axis].min(point[axis])),
            [0, 1, 2].map(|axis| high[axis].max(point[axis])),
        ]
    })
}

/// Compara dos nubes de vértices sin contar con su orden, que cada laminador puede cambiar.
fn same_points(a: &[[f64; 3]], b: &[[f64; 3]]) -> bool {
    let near = |p: f64, q: f64| (p - q).abs() <= TOLERANCE_MM;
    let ([a_low, a_high], [b_low, b_high]) = (bounds(a), bounds(b));
    !a.is_empty()
        && (0..3).all(|axis| near(a_low[axis], b_low[axis]) && near(a_high[axis], b_high[axis]))
        && covers(a, b)
        && covers(b, a)
}

/// Cada punto de `wanted` tiene uno de `points` a menos de la tolerancia.
fn covers(points: &[[f64; 3]], wanted: &[[f64; 3]]) -> bool {
    const CELL_MM: f64 = 0.1;
    let cell = |value: f64| (value / CELL_MM).floor() as i64;
    let mut cells: HashMap<[i64; 3], Vec<&[f64; 3]>> = HashMap::new();
    for point in points {
        cells.entry(point.map(cell)).or_default().push(point);
    }
    wanted.iter().all(|point| {
        let [xs, ys, zs] = point.map(|c| cell(c - TOLERANCE_MM)..=cell(c + TOLERANCE_MM));
        xs.into_iter().any(|x| {
            ys.clone().any(|y| {
                zs.clone().any(|z| {
                    cells.get(&[x, y, z]).is_some_and(|near| {
                        near.iter()
                            .any(|q| (0..3).all(|at| (q[at] - point[at]).abs() <= TOLERANCE_MM))
                    })
                })
            })
        })
    })
}

/// Cuerpos que no quedan enteros dentro del volumen de impresión.
pub(crate) fn outside_bed(
    design: &[DesignBody],
    to_bed: &[f64; 12],
    printer: &PrinterSpec,
) -> Vec<String> {
    let bed = [
        [0.0; 3],
        [
            printer.bed_width_mm,
            printer.bed_depth_mm,
            printer.bed_height_mm,
        ],
    ];
    design
        .iter()
        .filter(|body| !contains(&bed, &bounds(&used_vertices(&body.mesh.moved(to_bed)))))
        .map(|body| body.name.clone())
        .collect()
}

/// Altura a la que empieza el diseño, que el laminador pone sobre la cama.
pub(crate) fn lowest_point(design: &[DesignBody]) -> f64 {
    let boxes = body_boxes(design);
    boxes
        .iter()
        .map(|[low, _]| low[2])
        .fold(f64::INFINITY, f64::min)
}

/// Una pieza suelta en el aire suele ser un error del diseño: los soportes son para lo que sobresale, no
/// para sostener una pieza entera.
pub(crate) fn require_no_airborne_body(
    design: &[DesignBody],
    layer_height: f64,
) -> Result<(), CoreError> {
    let airborne = airborne_bodies(design, layer_height);
    if airborne.is_empty() {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Estas piezas quedan en el aire y se imprimirían sin nada debajo: {}.",
            en: "These parts are in the air and would be printed with nothing under them: {}.",
            airborne.join(", "),
        ),
        tr!(
            es: "Pon cada pieza suelta en z = 0 en el diseño, o haz que toque otra que llegue a la cama.",
            en: "Put each loose part at z = 0 in the design, or make it touch another one that reaches the bed.",
        ),
    ))
}

/// Cuerpos que no se apoyan en nada: empiezan a más de una capa de la base del diseño y su caja no toca,
/// ni a través de otras, la de un cuerpo que llegue a ella.
fn airborne_bodies(design: &[DesignBody], layer_height: f64) -> Vec<&str> {
    let reach = layer_height.max(SUPPORT_GAP_MM) + TOLERANCE_MM;
    let boxes = body_boxes(design);
    let bottom = lowest_point(design);
    let (mut held, mut airborne): (Vec<usize>, Vec<usize>) =
        (0..design.len()).partition(|&at| boxes[at][0][2] <= bottom + reach);
    while let Some(support) = held.pop() {
        let touches = |at: usize| {
            (0..3).all(|axis| {
                boxes[at][0][axis] <= boxes[support][1][axis] + reach
                    && boxes[support][0][axis] <= boxes[at][1][axis] + reach
            })
        };
        held.extend(airborne.iter().filter(|&&at| touches(at)));
        airborne.retain(|&at| !touches(at));
    }
    airborne
        .iter()
        .map(|&at| design[at].name.as_str())
        .collect()
}

fn body_boxes(design: &[DesignBody]) -> Vec<[[f64; 3]; 2]> {
    let boxes = design.iter().map(|body| bounds(&used_vertices(&body.mesh)));
    boxes.collect()
}

/// Lo que el diseño ocupa en la placa.
pub(crate) struct Footprint {
    /// Ancho y fondo de todos los cuerpos juntos.
    pub size: [f64; 2],
    /// La diagonal de apoyo más larga de un solo cuerpo.
    pub longest_contact: f64,
}

pub(crate) fn footprint(design: &[DesignBody]) -> Footprint {
    let points: Vec<_> = design
        .iter()
        .map(|body| used_vertices(&body.mesh))
        .collect();
    let [low, high] = bounds(points.iter().flatten());
    let diagonal = |points: &Vec<[f64; 3]>| {
        let touching: Vec<_> = points
            .iter()
            .filter(|point| point[2] <= low[2] + TOLERANCE_MM)
            .collect();
        if touching.is_empty() {
            return 0.0;
        }
        let [low, high] = bounds(touching);
        (high[0] - low[0]).hypot(high[1] - low[1])
    };
    Footprint {
        size: [high[0] - low[0], high[1] - low[1]],
        longest_contact: points.iter().map(diagonal).fold(0.0, f64::max),
    }
}

/// Comprueba en el G-code que el filamento de cada cuerpo se deposita dentro de la caja que ocupa en el
/// diseño. Bambu Studio omite sin avisar una parte de la que no sale ninguna línea. Un cuerpo dentro
/// de la caja de otro del mismo filamento queda fuera: se funden y el G-code no los distingue.
pub(crate) fn require_every_body_printed(
    design: &[DesignBody],
    to_bed: &[f64; 12],
    sliced: &Path,
) -> Result<(), CoreError> {
    let gcode = read_zip_string(&mut open_3mf(sliced)?, PLATE_GCODE_ENTRY)?;
    let boxes = body_boxes(design);
    let fused = |at: usize| {
        (0..design.len()).any(|other| {
            other != at
                && design[other].extruder == design[at].extruder
                && contains(&boxes[other], &boxes[at])
                && (other < at || !contains(&boxes[at], &boxes[other]))
        })
    };
    let mut missing: Vec<usize> = (0..design.len()).filter(|&at| !fused(at)).collect();

    let mut tool = 0_usize;
    // Sin altura de capa no se sabe a qué pieza toca cada línea: ninguna cuenta como impresa.
    let mut layer_height = f64::INFINITY;
    let mut on_body = false;
    let mut from = [0.0_f64; 3];
    for line in gcode.lines().map(str::trim) {
        if missing.is_empty() {
            return Ok(());
        }
        if let Some(feature) = line.strip_prefix("; FEATURE: ") {
            on_body = !matches!(feature, "Custom" | "Prime tower" | "Brim" | "Skirt")
                && !feature.starts_with("Support");
        } else if let Some(height) = line.strip_prefix("; LAYER_HEIGHT: ") {
            layer_height = height.parse().unwrap_or(layer_height);
        } else if let Some(number) = line.strip_prefix('T').and_then(|n| n.parse().ok()) {
            // T255, T1000 y T65535 son órdenes de la impresora, no filamentos.
            if number < 255 {
                tool = number;
            }
        } else if ["G0 ", "G1 ", "G2 ", "G3 "]
            .iter()
            .any(|g| line.starts_with(g))
        {
            let mut to = from;
            let mut extruded = 0.0;
            let words = line.split(';').next().unwrap_or_default();
            for word in words.split_whitespace().skip(1) {
                let Some((axis, value)) = word.split_at_checked(1) else {
                    continue;
                };
                let Ok(value) = value.parse::<f64>() else {
                    continue;
                };
                match axis {
                    "X" => to[0] = value,
                    "Y" => to[1] = value,
                    "Z" => to[2] = value,
                    "E" => extruded = value,
                    _ => {}
                }
            }
            if on_body && extruded > 0.0 {
                // El laminador corta la malla a media altura de cada capa.
                let line = [from, to]
                    .map(|[x, y, _]| into_design(to_bed, [x, y, to[2] - layer_height / 2.0]));
                missing.retain(|&at| {
                    design[at].extruder != tool + 1 || !crosses(&boxes[at], line[0], line[1])
                });
            }
            from = to;
        }
    }
    if missing.is_empty() {
        return Ok(());
    }
    let names: Vec<&str> = missing.iter().map(|&at| design[at].name.as_str()).collect();
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "El laminado no imprime estas piezas en su sitio: {}.",
            en: "The sliced file does not print these parts in their place: {}.",
            names.join(", "),
        ),
        tr!(
            es: "Una pieza más fina que una capa o que una línea, o tapada por otra, no se imprime: hazla más gruesa o corrige el diseño.",
            en: "A part thinner than a layer or a line, or covered by another one, is not printed: make it thicker or fix the design.",
        ),
    ))
}

fn contains(outer: &[[f64; 3]; 2], inner: &[[f64; 3]; 2]) -> bool {
    (0..3).all(|at| {
        outer[0][at] <= inner[0][at] + TOLERANCE_MM && inner[1][at] <= outer[1][at] + TOLERANCE_MM
    })
}

/// Deshace el movimiento que devuelve [`require_design_kept`].
fn into_design(to_bed: &[f64; 12], point: [f64; 3]) -> [f64; 3] {
    let moved = [0, 1, 2].map(|at| point[at] - to_bed[9 + at]);
    [0, 1, 2].map(|row| (0..3).map(|at| to_bed[row * 3 + at] * moved[at]).sum())
}

/// El tramo horizontal de `from` a `to` pasa por la caja.
fn crosses([low, high]: &[[f64; 3]; 2], from: [f64; 3], to: [f64; 3]) -> bool {
    if to[2] < low[2] || to[2] > high[2] {
        return false;
    }
    let (mut enter, mut leave) = (0.0_f64, 1.0_f64);
    for axis in 0..2 {
        let step = to[axis] - from[axis];
        let [near, far] = [low[axis] - from[axis], high[axis] - from[axis]];
        if step.abs() < f64::EPSILON {
            if near > 0.0 || far < 0.0 {
                return false;
            }
        } else {
            enter = enter.max((near / step).min(far / step));
            leave = leave.min((near / step).max(far / step));
        }
    }
    enter <= leave
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::extruders::plan_item_extruders;
    use crate::mesh::tests::push_box;
    use crate::threemf::{MODEL_SETTINGS_ENTRY, write_zip};
    use tempfile::TempDir;

    /// Corrimiento del origen y viaje a la cama, con un cuarto de vuelta, como los del laminador.
    const OFFSET: [f64; 3] = [4.0, -7.0, -3.0];
    const PLACED: &str = "0 1 0 -1 0 0 0 0 1 128 120 3";

    fn body(name: &str, extruder: usize, min: [f64; 3], max: [f64; 3]) -> DesignBody {
        let mut mesh = Default::default();
        push_box(&mut mesh, min, max, false);
        DesignBody {
            name: name.into(),
            extruder,
            mesh: PlacedMesh {
                vertices: mesh.0,
                triangles: mesh.1,
            },
        }
    }

    /// Malla de una caja con una esquina en el origen.
    pub(crate) fn box_xml(size: [f64; 3]) -> String {
        let mut xml = String::new();
        push_mesh(&mut xml, &body("", 1, [0.0; 3], size).mesh, &[]);
        xml
    }

    /// Una placa y, encima y descentrado, un punto que empieza a media altura.
    fn tag() -> Vec<DesignBody> {
        vec![
            body("placa", 1, [0.0; 3], [30.0, 20.0, 2.0]),
            body("punto", 2, [20.0, 5.0, 1.0], [26.0, 9.0, 3.0]),
        ]
    }

    /// El conjunto como lo escribe Bambu Studio en un proyecto o un laminado.
    pub(crate) fn delivered_model(design: &[DesignBody], job_name: &str) -> String {
        let [x, y, z] = OFFSET;
        assembly_model(design, job_name, &[])
            .replace(
                "<component ",
                &format!("<component transform=\"1 0 0 0 1 0 0 0 1 {x} {y} {z}\" "),
            )
            .replace("<item ", &format!("<item transform=\"{PLACED}\" "))
    }

    pub(crate) fn delivered_settings(job_name: &str, parts: &[(&str, usize)]) -> String {
        let object = parts.len() + 1;
        let parts: String = parts
            .iter()
            .enumerate()
            .map(|(index, (name, extruder))| {
                format!(
                    r#"<part id="{}" subtype="normal_part"><metadata key="name" value="{}"/><metadata key="extruder" value="{extruder}"/><mesh_stat edges_fixed="0"/></part>"#,
                    index + 1,
                    escape_xml_attr(name)
                )
            })
            .collect();
        format!(
            r#"<config><object id="{object}"><metadata key="name" value="{}"/><metadata key="extruder" value="1"/>{parts}</object><plate><metadata key="plater_id" value="1"/><model_instance><metadata key="object_id" value="{object}"/></model_instance></plate></config>"#,
            escape_xml_attr(job_name)
        )
    }

    pub(crate) fn named_parts(design: &[DesignBody]) -> Vec<(&str, usize)> {
        let parts = design
            .iter()
            .map(|body| (body.name.as_str(), body.extruder));
        parts.collect()
    }

    /// Una línea por cuerpo, a media altura y en su sitio de la cama.
    pub(crate) fn printed_gcode(design: &[DesignBody]) -> String {
        let mut gcode = String::from("; LAYER_HEIGHT: 0.2\n");
        for body in design {
            let [low, high] = bounds(&body.mesh.vertices);
            let middle = [0, 1, 2].map(|at| (low[at] + high[at]) / 2.0 + OFFSET[at]);
            let [x, y, z] = [128.0 - middle[1], 120.0 + middle[0], 3.0 + middle[2] + 0.1];
            let _ = write!(
                gcode,
                "  T{}\n; FEATURE: Outer wall\nG1 X{x} Y{y} Z{z} F600\nG1 X{} E.5\n",
                body.extruder - 1,
                x + 1.0
            );
        }
        gcode
    }

    fn deliver(dir: &TempDir, model: &str, settings: &str) -> std::path::PathBuf {
        let path = dir.path().join("p.3mf");
        write_zip(
            &path,
            &[
                (ROOT_MODEL_ENTRY, model.as_bytes()),
                (MODEL_SETTINGS_ENTRY, settings.as_bytes()),
            ],
        );
        path
    }

    fn volume(mesh: &PlacedMesh) -> f64 {
        let six_times: f64 = mesh
            .triangles
            .iter()
            .map(|face| {
                let [a, b, c] = face.map(|at| mesh.vertices[at]);
                a[0] * (b[1] * c[2] - b[2] * c[1])
                    + a[1] * (b[2] * c[0] - b[0] * c[2])
                    + a[2] * (b[0] * c[1] - b[1] * c[0])
            })
            .sum();
        six_times / 6.0
    }

    #[test]
    fn only_the_roof_of_a_pocket_refuses_supports() {
        let pocket = Pocket {
            low: [10.0, 10.0, 1.0],
            high: [16.0, 16.0, 2.0],
        };
        // Como una caja con un hueco hasta z = 2, una tapa de otro color y, al lado, un saliente.
        let design = [
            body("tapa", 2, [5.0, 5.0, 2.0], [20.0, 20.0, 4.0]),
            body("saliente", 1, [16.0, 10.0, 2.0], [30.0, 16.0, 4.0]),
            body("suelo", 1, [5.0, 5.0, 0.0], [20.0, 20.0, 2.0]),
        ];
        let blocked = |design: &[DesignBody]| {
            let model = assembly_model(design, "x", &[pocket]);
            let objects = model.split("</object>").take(design.len());
            objects
                .map(|object| object.matches("paint_supports=\"8\"").count())
                .collect::<Vec<_>>()
        };
        assert_eq!(blocked(&design), [2, 0, 0]);
        assert!(!assembly_model(&design, "x", &[]).contains("paint_supports"));
    }

    #[test]
    fn the_color_zones_are_where_the_script_puts_them() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("m.3mf");
        let model = format!(
            r##"<model unit="millimeter" xmlns="http://schemas.microsoft.com/3dmanufacturing/core/2015/02"><resources><basematerials id="1"><base name="a" displaycolor="#d9822bFF"/></basematerials><object id="2" type="model" pid="1" pindex="0">{0}</object><object id="3" type="model">{0}</object></resources><build><item objectid="2" transform="1 0 0 0 1 0 0 0 1 5 -4 3"/><item objectid="3"/></build></model>"##,
            box_xml([2.0, 3.0, 1.0]),
        );
        write_zip(&path, &[(ROOT_MODEL_ENTRY, model.as_bytes())]);
        let expected = [[5.0, -4.0, 3.0], [7.0, -1.0, 4.0]];
        assert_eq!(
            read_color_zones(&path).unwrap(),
            [("#D9822B".to_string(), expected)]
        );
    }

    #[test]
    fn the_set_is_one_object_with_every_body_where_the_design_puts_it() {
        let tmp = TempDir::new().unwrap();
        let [source, assembly] = ["m.3mf", "a.3mf"].map(|name| tmp.path().join(name));
        let peg = box_xml([1.0, 2.0, 3.0]);
        // En centímetros: la misma clavija suelta, girada un cuarto de vuelta y reflejada en un grupo.
        let model = format!(
            r##"<model unit="centimeter"><resources>
<basematerials id="9"><base name="r" displaycolor="#FF0000FF"/><base name="a" displaycolor="#0000FFFF"/></basematerials>
<object id="1" name="clavija ñ" pid="9" pindex="1">{peg}</object>
<object id="2" name="grupo" pid="9" pindex="0"><components><component objectid="1" transform="-1 0 0 0 1 0 0 0 1 0 0 1"/></components></object>
</resources><build><item objectid="1" transform="1 0 0 0 1 0 0 0 1 5 0 0.7"/><item objectid="1" transform="0 1 0 -1 0 0 0 0 1 0 6 0"/><item objectid="2" transform="1 0 0 0 1 0 0 0 1 0 0 4"/></build></model>"##
        );
        write_zip(&source, &[(ROOT_MODEL_ENTRY, model.as_bytes())]);

        let colors = ["#FF0000", "#0000FF"].map(String::from);
        let extruders = plan_item_extruders(&source, &colors).unwrap();
        let design = read_design(&source, &extruders).unwrap();
        assert_eq!(
            named_parts(&design),
            [("clavija ñ", 2), ("clavija ñ", 2), ("grupo", 1)]
        );

        write_assembly(&design, &source, &assembly, "trabajo", &[]).unwrap();
        let items = read_placed_items(&assembly).unwrap();
        assert_eq!(items.len(), 1, "un solo objeto");
        let ids: Vec<&str> = items[0].meshes.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(
            ids,
            ["1", "2", "3"],
            "una malla por cuerpo, también en las copias"
        );
        let expected = [
            [[50.0, 0.0, 7.0], [60.0, 20.0, 37.0]],
            [[-20.0, 60.0, 0.0], [0.0, 70.0, 30.0]],
            [[-10.0, 0.0, 50.0], [0.0, 20.0, 80.0]],
        ];
        for ((_, mesh), expected) in items[0].meshes.iter().zip(expected) {
            let mesh = mesh.moved(&items[0].transform);
            let found = bounds(&mesh.vertices);
            for (found, expected) in found.iter().flatten().zip(expected.iter().flatten()) {
                assert!((found - expected).abs() < 1e-6, "{found} no es {expected}");
            }
            assert!((volume(&mesh) - 6000.0).abs() < 1e-3, "caras hacia fuera");
        }
    }

    #[test]
    fn a_delivery_that_keeps_the_design_tells_where_the_set_went() {
        let tmp = TempDir::new().unwrap();
        let design = tag();
        let settings = delivered_settings("tag", &named_parts(&design));
        let path = deliver(&tmp, &delivered_model(&design, "tag"), &settings);
        let to_bed = require_design_kept(&design, &path, "tag.3mf").unwrap();
        let corner = apply_transform(&to_bed, [30.0, 20.0, 2.0]);
        for (found, expected) in corner.iter().zip([115.0, 154.0, 2.0]) {
            assert!((found - expected).abs() < 1e-6, "{corner:?}");
        }
    }

    #[test]
    fn a_moved_turned_or_recolored_part_is_never_delivered() {
        let tmp = TempDir::new().unwrap();
        let design = tag();
        let model = delivered_model(&design, "tag");
        let settings = delivered_settings("tag", &named_parts(&design));
        let dot = |transform: &str| {
            let changed = model.replace(
                "transform=\"1 0 0 0 1 0 0 0 1 4 -7 -3\" objectid=\"2\"",
                &format!("transform=\"{transform}\" objectid=\"2\""),
            );
            assert_ne!(changed, model);
            changed
        };
        let set = |transform: &str| model.replace(PLACED, transform);
        let item = format!("<item transform=\"{PLACED}\" objectid=\"3\"/>");
        assert!(model.contains(&item));

        let rounding = deliver(&tmp, &dot("1 0 0 0 1 0 0 0 1 4.004 -7 -3"), &settings);
        require_design_kept(&design, &rounding, "tag.3mf").unwrap();

        let all = "placa, punto";
        for (case, model, settings, named) in [
            (
                "X",
                dot("1 0 0 0 1 0 0 0 1 4.05 -7 -3"),
                settings.clone(),
                "punto",
            ),
            (
                "Z",
                dot("1 0 0 0 1 0 0 0 1 4 -7 -4"),
                settings.clone(),
                "punto",
            ),
            (
                "giro sobre sí",
                dot("0 1 0 -1 0 0 0 0 1 34 -23 -3"),
                settings.clone(),
                "punto",
            ),
            (
                "filamento",
                model.clone(),
                delivered_settings("tag", &[("placa", 1), ("punto", 1)]),
                "punto",
            ),
            (
                "parte sin número conocido",
                model.clone(),
                settings.replace("part id=\"2\"", "part id=\"7\""),
                "punto",
            ),
            (
                "falta una parte",
                model.replace(
                    "<component transform=\"1 0 0 0 1 0 0 0 1 4 -7 -3\" objectid=\"2\"/>",
                    "",
                ),
                settings.clone(),
                all,
            ),
            (
                "dos objetos",
                model.replace(&item, &item.repeat(2)),
                settings.clone(),
                all,
            ),
            (
                "nada en la placa",
                model.replace(&item, ""),
                settings.clone(),
                all,
            ),
            (
                "tumbado",
                set("1 0 0 0 0 1 0 -1 0 128 120 3"),
                settings.clone(),
                all,
            ),
            (
                "a otra escala",
                set("2 0 0 0 2 0 0 0 2 128 120 3"),
                settings.clone(),
                all,
            ),
            (
                "reflejado",
                set("-1 0 0 0 1 0 0 0 1 128 120 3"),
                settings.clone(),
                all,
            ),
        ] {
            let path = deliver(&tmp, &model, &settings);
            let err = require_design_kept(&design, &path, "tag.3mf").unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{case}");
            assert!(err.message.contains("tag.3mf"), "{case}: {err}");
            assert!(
                err.message.ends_with(&format!(": {named}.")),
                "{case}: {err}"
            );
        }
    }

    #[test]
    fn every_part_must_be_printed_with_its_filament_in_its_place() {
        let tmp = TempDir::new().unwrap();
        let design = tag();
        let settings = delivered_settings("tag", &named_parts(&design));
        let project = deliver(&tmp, &delivered_model(&design, "tag"), &settings);
        let to_bed = require_design_kept(&design, &project, "tag.3mf").unwrap();
        let check = |design: &[DesignBody], gcode: &str| {
            let sliced = tmp.path().join("p.gcode.3mf");
            write_zip(&sliced, &[(PLATE_GCODE_ENTRY, gcode.as_bytes())]);
            require_every_body_printed(design, &to_bed, &sliced)
        };

        let gcode = printed_gcode(&design);
        check(&design, &gcode).unwrap();
        for (case, gcode, named) in [
            ("sin líneas del punto", printed_gcode(&design[..1]), "punto"),
            (
                "con otro filamento",
                gcode.replace("  T1\n", "  T0\n"),
                "punto",
            ),
            (
                "en otro sitio",
                printed_gcode(&[
                    body("placa", 1, [0.0; 3], [30.0, 20.0, 2.0]),
                    body("punto", 2, [2.0, 5.0, 1.0], [8.0, 9.0, 3.0]),
                ]),
                "punto",
            ),
            (
                "a otra altura",
                printed_gcode(&[
                    body("placa", 1, [0.0; 3], [30.0, 20.0, 2.0]),
                    body("punto", 2, [20.0, 5.0, 0.0], [26.0, 9.0, 1.0]),
                ]),
                "punto",
            ),
            (
                "solo la torre",
                gcode.replace("Outer wall", "Prime tower"),
                "placa, punto",
            ),
            (
                "solo los soportes",
                gcode.replace("Outer wall", "Support interface"),
                "placa, punto",
            ),
            ("sin extruir", gcode.replace("E.5", "E-.5"), "placa, punto"),
            (
                "sin altura de capa",
                gcode.replace("; LAYER_HEIGHT: 0.2\n", ""),
                "placa, punto",
            ),
        ] {
            let err = check(&design, &gcode).unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed, "{case}");
            assert!(
                err.message.ends_with(&format!(": {named}.")),
                "{case}: {err}"
            );
        }

        // Fundido con la placa, del mismo filamento, no se distingue en el G-code.
        let mut fused = tag();
        fused.push(body("relleno", 1, [1.0, 1.0, 0.0], [5.0, 5.0, 2.0]));
        check(&fused, &gcode).unwrap();
    }

    #[test]
    fn only_a_part_that_rests_on_nothing_is_airborne() {
        let block = || body("caja", 1, [0.0; 3], [40.0, 40.0, 30.0]);
        let at = |name: &str, low: [f64; 3], high: [f64; 3]| body(name, 2, low, high);
        for (case, rest, expected) in [
            (
                "al lado",
                vec![at("tapa", [60.0, 0.0, 20.0], [90.0, 40.0, 22.0])],
                vec!["tapa"],
            ),
            (
                "encima",
                vec![at("tapa", [0.0, 0.0, 45.0], [40.0, 40.0, 47.0])],
                vec!["tapa"],
            ),
            (
                "dos que solo se apoyan entre sí",
                vec![
                    at("asa", [60.0, 0.0, 20.0], [70.0, 10.0, 25.0]),
                    at("pomo", [70.0, 0.0, 22.0], [75.0, 10.0, 30.0]),
                ],
                vec!["asa", "pomo"],
            ),
            (
                "a dos capas",
                vec![at("tapa", [0.0, 0.0, 30.4], [40.0, 40.0, 32.0])],
                vec!["tapa"],
            ),
            (
                "a una capa",
                vec![at("tapa", [0.0, 0.0, 30.2], [40.0, 40.0, 32.0])],
                vec![],
            ),
            (
                "en la cama",
                vec![at("tapa", [60.0, 0.0, 0.0], [90.0, 40.0, 2.0])],
                vec![],
            ),
            (
                "disco embutido",
                vec![at("disco", [5.0, 5.0, 12.0], [15.0, 15.0, 16.0])],
                vec![],
            ),
            (
                "inserto que asoma",
                vec![at("pin", [35.0, 5.0, 12.0], [50.0, 9.0, 16.0])],
                vec![],
            ),
            (
                "bisagra con holgura",
                vec![
                    at("eje", [10.0, 40.3, 25.0], [30.0, 44.3, 29.0]),
                    at("hoja", [5.0, 39.9, 24.0], [35.0, 80.0, 30.0]),
                ],
                vec![],
            ),
            (
                "apoyada en otra que se apoya",
                vec![
                    at("remate", [60.0, 0.0, 20.0], [70.0, 10.0, 25.0]),
                    at("brazo", [40.0, 0.0, 15.0], [62.0, 10.0, 20.0]),
                ],
                vec![],
            ),
        ] {
            let mut design = rest;
            design.push(block());
            assert_eq!(airborne_bodies(&design, 0.2), expected, "{case}");
        }
        assert!(airborne_bodies(&tag(), 0.2).is_empty());
        for (gap, expected) in [(0.1, vec![]), (0.2, vec![]), (0.4, vec!["tapa"])] {
            let lid = at("tapa", [0.0, 0.0, 30.0 + gap], [40.0, 40.0, 32.0]);
            let design = [block(), lid];
            let found = airborne_bodies(&design, 0.08);
            assert_eq!(found, expected, "holgura de {gap} mm en capas finas");
        }
        let raised = [body("sola", 1, [0.0, 0.0, 50.0], [9.0, 9.0, 60.0])];
        assert!(
            airborne_bodies(&raised, 0.2).is_empty(),
            "el conjunto baja a la cama"
        );
    }

    #[test]
    fn a_part_outside_the_bed_is_named() {
        let printer = PrinterSpec::bambu_p2s_default();
        let at = |x: f64| [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x, 0.0, 0.0];
        assert!(outside_bed(&tag(), &at(226.0), &printer).is_empty());
        assert_eq!(
            outside_bed(&tag(), &at(231.0), &printer),
            ["placa", "punto"]
        );
        assert_eq!(outside_bed(&tag(), &at(-1.0), &printer), ["placa"]);
    }
}
