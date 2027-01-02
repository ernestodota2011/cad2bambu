//! Lo que `cad threemf dfm --json` encuentra, dicho en el idioma elegido y con qué hacer.

use crate::cad_cli::{CadOutput, cad_failed};
use crate::overlap::{Overlap, Triangle, Undersides};
use crate::placement::ColorZone;
use crate::pockets::Pocket;
use crate::profiles::format_dim;
use crate::{CoreError, tr};
use serde_json::Value;

const FAILED: i32 = 1;
const NOT_CHECKED: i32 = 3;

/// El informe que `cad` imprime con `--json`, que puede llegar tras otras líneas.
pub(crate) fn report_json(output: &CadOutput) -> Option<Value> {
    output.stdout.lines().find_map(|line| {
        serde_json::from_str::<Value>(line)
            .ok()
            .filter(Value::is_object)
    })
}

/// Lo que `cad` no sabe del diseño y convierte en aviso lo que está bien.
#[derive(Default)]
pub(crate) struct Design {
    pub zones: Vec<ColorZone>,
    /// Tiene los cuerpos que se dijo antes de construirlo.
    pub has_expected_bodies: bool,
    /// Los cuerpos contados en el archivo, si se contaron.
    pub body_count: Option<usize>,
    pub overlap: Overlap,
    pub triangles: Vec<Triangle>,
    /// Huecos cerrados a propósito, que se imprimen sin soportes.
    pub pockets: Vec<Pocket>,
}

impl Design {
    /// Quita los avisos de que un hueco acordado está cerrado y de que su techo queda en el aire.
    fn without_pockets(&self, findings: &[Value]) -> Vec<Value> {
        const MARGIN_MM: f64 = 0.05;
        if self.pockets.is_empty() {
            return findings.to_vec();
        }
        let is_inside = |finding: &Value| {
            let at = place(finding["location"].as_str().unwrap_or_default());
            at.is_some_and(|at| {
                self.pockets.iter().any(|Pocket { low, high }| {
                    (0..3).all(|axis| {
                        (low[axis] - MARGIN_MM..=high[axis] + MARGIN_MM).contains(&at[axis])
                    })
                })
            })
        };
        let kept = findings.iter().flat_map(|finding| {
            let code = topic(finding["code"].as_str().unwrap_or_default());
            let is_expected = matches!(code, "internal_void" | "bridge_length" | "overhang_angle");
            if is_expected && finding["severity"] != "error" {
                without(finding, finding["limit"].as_f64(), &is_inside)
            } else {
                vec![finding.clone()]
            }
        });
        kept.collect()
    }

    /// Quita los voladizos de las caras que descansan sobre otro cuerpo.
    fn without_held_faces(&self, findings: &[Value]) -> Vec<Value> {
        const FACE: &str = "overhang_angle";
        let code =
            |finding: &Value| topic(finding["code"].as_str().unwrap_or_default()).to_string();
        if self.triangles.is_empty() || !findings.iter().any(|finding| code(finding) == FACE) {
            return findings.to_vec();
        }
        let undersides = Undersides::new(&self.triangles);
        let rests = |finding: &Value| {
            let at = place(finding["location"].as_str().unwrap_or_default());
            at.is_some_and(|at| undersides.rest_on_material(at))
        };
        let kept = findings
            .iter()
            .flat_map(|finding| match code(finding).as_str() {
                FACE => without(finding, limit_of(findings, FACE), &rests),
                // Da el total de todas las caras, también de las que se quitan.
                "overhangs" => Vec::new(),
                _ => vec![finding.clone()],
            });
        kept.collect()
    }

    fn is_multicolor(&self) -> bool {
        let mut colors = self.zones.iter().map(|(color, _)| color);
        let first = colors.next();
        colors.any(|color| Some(color) != first)
    }

    /// Dos zonas de colores distintos se tocan ahí: así se diseña una pieza de varios colores.
    fn zones_touch_at(&self, place: [f64; 3]) -> bool {
        const TOLERANCE_MM: f64 = 0.01;
        let zones = self.zones.iter().filter(|(_, [low, high])| {
            (0..3).all(|axis| {
                (low[axis] - TOLERANCE_MM..=high[axis] + TOLERANCE_MM).contains(&place[axis])
            })
        });
        let mut colors = zones.map(|(color, _)| color);
        let first = colors.next();
        colors.any(|color| Some(color) != first)
    }

    /// Cambia lo que `cad` cuenta mal cuando los cuerpos comparten una cara: los da por cruzados y cuenta
    /// cuerpos de más. Con otro código, un cruce es otra cosa y se deja.
    fn with_own_counts(&self, findings: &[Value]) -> Vec<Value> {
        let mut kept = Vec::new();
        let mut overlap_is_said = false;
        for finding in findings {
            let code = finding["code"].as_str().unwrap_or_default();
            let mut one = finding.clone();
            match (topic(code), self.body_count) {
                ("several_solids", Some(0 | 1)) => continue,
                ("several_solids", Some(count)) => one["message"] = count.to_string().into(),
                _ if code == "bodies_intersect" => match self.overlap {
                    Overlap::Unknown => {}
                    Overlap::At([x, y, z]) if !overlap_is_said => {
                        one["message"] = "".into();
                        one["location"] = format!("{x}, {y}, {z}").into();
                        overlap_is_said = true;
                    }
                    Overlap::At(_) | Overlap::Nowhere => continue,
                },
                _ => {}
            }
            kept.push(one);
        }
        kept
    }

    /// Quita los avisos que solo dicen que las zonas de color son cuerpos o se tocan.
    fn without_color_zones(&self, findings: &[Value]) -> Vec<Value> {
        if !self.is_multicolor() {
            return findings.to_vec();
        }
        let code =
            |finding: &Value| topic(finding["code"].as_str().unwrap_or_default()).to_string();
        let is_contact = |finding: &Value| {
            let at = place(finding["location"].as_str().unwrap_or_default());
            finding["value"].as_f64().is_some_and(|gap| gap < 0.005)
                && at.is_some_and(|at| self.zones_touch_at(at))
        };
        let mut kept = Vec::new();
        for finding in findings {
            match code(finding).as_str() {
                "several_solids" if self.has_expected_bodies => {}
                "clearance" => kept.extend(without(
                    finding,
                    limit_of(findings, "clearance"),
                    &is_contact,
                )),
                _ => kept.push(finding.clone()),
            }
        }
        kept
    }
}

fn limit_of(findings: &[Value], wanted: &str) -> Option<f64> {
    let code = |finding: &&Value| topic(finding["code"].as_str().unwrap_or_default()) == wanted;
    let same = findings.iter().filter(code);
    same.filter_map(|finding| finding["limit"].as_f64()).next()
}

/// Lo que queda de un aviso al quitar los casos que están bien. El resumen trae cada caso, que se mira
/// como los demás; si no los trae todos, se deja entero.
fn without(finding: &Value, limit: Option<f64>, is_fine: &dyn Fn(&Value) -> bool) -> Vec<Value> {
    let items = finding["items"].as_array().map_or(&[][..], Vec::as_slice);
    let message = finding["message"].as_str().unwrap_or_default();
    if more_of_the_same(message) != Some(items.len()) {
        let is_kept = !is_fine(finding);
        return is_kept.then(|| finding.clone()).into_iter().collect();
    }
    let others = items.iter().filter(|item| !is_fine(item));
    others
        .map(|item| {
            let mut one = finding.clone();
            one["message"] = "".into();
            one["location"] = item["location"].clone();
            one["value"] = item["value"].clone();
            one["limit"] = limit.into();
            one
        })
        .collect()
}

/// El noveno aviso de una regla resume los demás: «12 more of the same».
fn more_of_the_same(message: &str) -> Option<usize> {
    message.split_once(" more of the same")?.0.parse().ok()
}

/// Si la pieza se puede imprimir y qué se encontró. Solo aprueba con un informe leído.
pub(crate) fn read_report(
    output: &CadOutput,
    design: &Design,
) -> Result<(bool, Vec<String>), CoreError> {
    let report = report_json(output);
    let (Some(report), Some(0 | FAILED | NOT_CHECKED), false) = (
        report,
        output.code,
        !output.success() && output.needs_network(),
    ) else {
        return Err(cad_failed(
            "cad threemf dfm",
            output,
            &tr!(
                es: "Repite la operación. Si vuelve a pasar, simplifica la pieza.",
                en: "Try again. If it happens again, simplify the part.",
            ),
        ));
    };

    let mut findings = report["findings"]
        .as_array()
        .map(|findings| design.with_own_counts(findings))
        .map(|findings| design.without_held_faces(&design.without_pockets(&findings)))
        .map(|findings| describe(&design.without_color_zones(&findings)))
        .unwrap_or_default();
    if let Some(problem) = report["error"].as_str().filter(|text| !text.is_empty()) {
        findings.push(tr!(
            es: "cad no pudo revisar si la pieza se puede imprimir: {problem}. Repite la operación; si vuelve a pasar, simplifica la pieza.",
            en: "cad could not check whether the part can be printed: {problem}. Try again; if it happens again, simplify the part.",
        ));
    }
    if !output.success() && findings.is_empty() {
        findings.push(tr!(
            es: "cad no aprobó la pieza y no dijo por qué. Repite la operación; si vuelve a pasar, simplifica la pieza.",
            en: "cad did not approve the part and gave no reason. Try again; if it happens again, simplify the part.",
        ));
    }
    Ok((output.success(), findings))
}

/// Avisos del mismo tipo, que `cad` repite por cada sitio de la pieza.
struct Group<'a> {
    topic: &'a str,
    blocks: bool,
    original: &'a str,
    hint: &'a str,
    /// Medida más alejada de `limit`.
    worst: Option<f64>,
    limit: Option<f64>,
    place: Option<[f64; 3]>,
    count: usize,
}

fn describe(findings: &[Value]) -> Vec<String> {
    let mut groups: Vec<Group> = Vec::new();
    for finding in findings {
        let text = |name: &str| finding[name].as_str().unwrap_or_default();
        let code = text("code");
        // Notas de cad sobre sus propias reglas: no dicen nada de la pieza.
        if matches!(code, "rules_general" | "families_not_measured") {
            continue;
        }
        let topic = topic(code);
        let original = text("message");
        let count = more_of_the_same(original).unwrap_or(1);
        let (value, limit) = (finding["value"].as_f64(), finding["limit"].as_f64());
        let blocks = text("severity") == "error";
        let known = groups
            .iter_mut()
            .find(|group| group.topic == topic && explain(group).is_some());
        let Some(group) = known else {
            groups.push(Group {
                topic,
                blocks,
                original,
                hint: text("hint"),
                worst: value,
                limit,
                place: place(text("location")),
                count,
            });
            continue;
        };
        group.count += count;
        group.blocks |= blocks;
        if let (Some(value), Some(worst), Some(limit)) = (value, group.worst, limit)
            && (value - limit).abs() > (worst - limit).abs()
        {
            group.worst = Some(value);
            group.limit = Some(limit);
            group.place = place(text("location"));
        }
    }
    // `overhangs` da el total de lo que la regla ya señala cara a cara.
    if groups.iter().any(|group| group.topic == "overhang_angle") {
        groups.retain(|group| group.topic != "overhangs");
    }
    groups.sort_by_key(|group| !group.blocks);
    groups
        .iter()
        .map(|group| explain(group).unwrap_or_else(|| original(group)))
        .collect()
}

fn topic(code: &str) -> &str {
    let code = code.strip_prefix("printing.").unwrap_or(code);
    match code {
        "wall_supported" | "wall_unsupported" => "wall",
        "skin_layers" => "skin_layer",
        "horizontal_hole_diameter" => "horizontal_hole",
        "several_bodies" => "several_solids",
        "mesh_overlap" => "bodies_intersect",
        _ => code,
    }
}

fn place(location: &str) -> Option<[f64; 3]> {
    let numbers: Option<Vec<f64>> = location
        .split(',')
        .map(|number| number.trim().parse().ok())
        .collect();
    numbers?.try_into().ok()
}

fn original(group: &Group) -> String {
    let hint = match group.hint {
        "" => String::new(),
        hint => format!(" ({hint})"),
    };
    tr!(
        es: "Aviso de cad, en inglés: {}{hint}",
        en: "Notice from cad: {}{hint}",
        group.original,
    )
}

fn where_it_is(group: &Group) -> String {
    let near = group.place.map(|place| {
        let [x, y, z] = place.map(|value| format_dim((value * 100.0).round() / 100.0));
        tr!(es: "cerca de X {x}, Y {y}, Z {z} mm", en: "near X {x}, Y {y}, Z {z} mm")
    });
    let others = match group.count {
        0 | 1 => None,
        2 => Some(tr!(es: "en 1 sitio más", en: "in 1 more place")),
        count => Some(tr!(es: "en {} sitios más", en: "in {} more places", count - 1)),
    };
    match (near, others) {
        (None, None) => String::new(),
        (Some(text), None) | (None, Some(text)) => format!(" ({text})"),
        (Some(near), Some(others)) => {
            tr!(es: " ({near} y {others})", en: " ({near} and {others})")
        }
    }
}

/// `None` si es un aviso que no conocemos.
fn explain(group: &Group) -> Option<String> {
    let at = where_it_is(group);
    if let Some(text) = explain_shape(group, &at) {
        return Some(text);
    }
    let v = format_dim((group.worst? * 100.0).round() / 100.0);
    let l = format_dim(group.limit?);
    Some(match group.topic {
        "wall" => tr!(
            es: "Pared demasiado fina{at}: mide {v} mm y necesita al menos {l} mm. Dale más grosor o únela a otra parte de la pieza.",
            en: "Wall too thin{at}: it measures {v} mm and needs at least {l} mm. Make it thicker or join it to another part of the model.",
        ),
        "skin_layer" => tr!(
            es: "Techo o piso demasiado fino{at}: mide {v} mm y necesita al menos {l} mm. Dale más grosor.",
            en: "Roof or floor too thin{at}: it measures {v} mm and needs at least {l} mm. Make it thicker.",
        ),
        "overhang_angle" => tr!(
            es: "Voladizo de {v}° respecto de la horizontal{at}: por debajo de {l}° puede necesitar soportes. cad2bambu pone soportes al laminar si hacen falta; si prefieres evitarlos, gira la pieza.",
            en: "Overhang at {v}° from horizontal{at}: below {l}° it may need supports. cad2bambu adds supports when slicing if they are needed; to avoid them, rotate the part.",
        ),
        "bridge_length" => tr!(
            es: "Tramo en el aire entre dos apoyos{at}: mide {v} mm y se recomiendan {l} mm como máximo. cad2bambu pone soportes al laminar si hacen falta; si prefieres evitarlos, acorta el tramo.",
            en: "Span in the air between two supports{at}: it measures {v} mm and at most {l} mm is recommended. cad2bambu adds supports when slicing if they are needed; to avoid them, shorten the span.",
        ),
        "cantilever_length" => tr!(
            es: "Saliente en el aire{at}: mide {v} mm y se recomiendan {l} mm como máximo. cad2bambu pone soportes al laminar si hacen falta; si prefieres evitarlos, acorta el saliente.",
            en: "Part sticking out in the air{at}: it measures {v} mm and at most {l} mm is recommended. cad2bambu adds supports when slicing if they are needed; to avoid them, make it shorter.",
        ),
        "hole_diameter" => tr!(
            es: "Agujero demasiado pequeño{at}: mide {v} mm y se recomienda al menos {l} mm, o puede quedar cerrado. Hazlo más grande.",
            en: "Hole too small{at}: it measures {v} mm and at least {l} mm is recommended, or it may close up. Make it bigger.",
        ),
        "horizontal_hole" => tr!(
            es: "Agujero horizontal grande{at}: mide {v} mm y por encima de {l} mm el techo puede descolgarse. Dale forma de gota. cad2bambu pone soportes al laminar si hacen falta.",
            en: "Large horizontal hole{at}: it measures {v} mm and above {l} mm its roof may sag. Give it a teardrop shape. cad2bambu adds supports when slicing if they are needed.",
        ),
        "pin_diameter" => tr!(
            es: "Pasador demasiado fino{at}: mide {v} mm y se recomienda al menos {l} mm. Hazlo más grueso.",
            en: "Pin too thin{at}: it measures {v} mm and at least {l} mm is recommended. Make it thicker.",
        ),
        "pin_aspect" => tr!(
            es: "Pasador demasiado alto para su grosor{at}: es {v} veces más alto que ancho y se recomienda {l} como máximo. Hazlo más grueso o más corto.",
            en: "Pin too tall for its thickness{at}: it is {v} times taller than wide and at most {l} is recommended. Make it thicker or shorter.",
        ),
        "clearance" => tr!(
            es: "Partes demasiado juntas{at}: las separan {v} mm y se recomienda al menos {l} mm, o pueden quedar pegadas. Sepáralas más, o únelas si son una sola pieza.",
            en: "Parts too close together{at}: they are {v} mm apart and at least {l} mm is recommended, or they may fuse. Move them apart, or join them if they are one part.",
        ),
        "gap" => tr!(
            es: "Ranura demasiado estrecha{at}: mide {v} mm y se recomienda al menos {l} mm, o puede quedar cerrada. Ábrela más o ciérrala.",
            en: "Gap too narrow{at}: it measures {v} mm and at least {l} mm is recommended, or it may close up. Open it more or close it.",
        ),
        "emboss_height" => tr!(
            es: "Relieve demasiado bajo{at}: sobresale {v} mm y se recomienda al menos {l} mm para que se vea. Súbelo.",
            en: "Raised detail too low{at}: it stands out {v} mm and at least {l} mm is recommended so it can be seen. Raise it.",
        ),
        "engrave_depth" => tr!(
            es: "Grabado poco profundo{at}: mide {v} mm y se recomienda al menos {l} mm para que se vea. Hazlo más hondo.",
            en: "Engraving too shallow{at}: it measures {v} mm and at least {l} mm is recommended so it can be seen. Make it deeper.",
        ),
        "engrave_width" => tr!(
            es: "Grabado demasiado estrecho{at}: mide {v} mm y se recomienda al menos {l} mm para que se vea. Hazlo más ancho.",
            en: "Engraving too narrow{at}: it measures {v} mm and at least {l} mm is recommended so it can be seen. Make it wider.",
        ),
        "knife_edge" => tr!(
            es: "Borde en filo{at}: su punta es más fina que {l} mm y saldrá redondeada. Achátala si necesitas la medida exacta.",
            en: "Knife edge{at}: its tip is thinner than {l} mm and will come out rounded. Flatten it if you need the exact size.",
        ),
        "warp_length" => tr!(
            es: "Pieza larga{at}: mide {v} mm y por encima de {l} mm las esquinas pueden despegarse. Si pasa, divídela.",
            en: "Long part{at}: it measures {v} mm and above {l} mm its corners may lift. If they do, split it.",
        ),
        _ => return None,
    })
}

/// Avisos sin medida que comparar.
fn explain_shape(group: &Group, at: &str) -> Option<String> {
    Some(match group.topic {
        "overhangs" => tr!(
            es: "Hay caras en el aire{at} que pueden necesitar soportes. cad2bambu pone soportes al laminar si hacen falta; si prefieres evitarlos, gira la pieza.",
            en: "There are faces in the air{at} that may need supports. cad2bambu adds supports when slicing if they are needed; to avoid them, rotate the part.",
        ),
        "several_solids" => tr!(
            es: "La pieza está formada por {} cuerpos separados. Si debe ser una sola, únelos; si van sueltos a propósito, sigue adelante.",
            en: "The part is made of {} separate bodies. If it should be a single one, join them; if they are loose on purpose, go ahead.",
            first_number(group.original)?,
        ),
        "bodies_intersect" => tr!(
            es: "Hay cuerpos o caras que se atraviesan{at} y el laminador puede leerlos mal. Si son del mismo color, únelos en un solo cuerpo; si son de colores distintos, resta uno del otro.",
            en: "Some bodies or faces pass through each other{at} and the slicer may misread them. If they share a color, join them into one body; if they have different colors, cut one out of the other.",
        ),
        "not_watertight" => tr!(
            es: "La superficie está abierta{at}: el laminador no sabe qué es interior. Ciérrala para que sea un sólido.",
            en: "The surface is open{at}: the slicer cannot tell what is inside. Close it so it is a solid.",
        ),
        "not_sound" => tr!(
            es: "La superficie se cruza consigo misma{at} y el laminador puede rellenarla mal. Une las formas en un solo cuerpo o simplifica los redondeos.",
            en: "The surface crosses itself{at} and the slicer may fill it wrong. Join the shapes into one body or simplify the fillets.",
        ),
        "mesh_repaired" => tr!(
            es: "cad tuvo que reparar la malla antes de medirla. Compara las vistas con lo que pediste y, si falta algo, corrige el modelo.",
            en: "cad had to repair the mesh before measuring it. Compare the views with what you asked for and, if something is missing, fix the model.",
        ),
        "no_bed_contact" => tr!(
            es: "La pieza no tiene ninguna cara plana sobre la cama: se apoya en un borde o en una punta. Gírala o dale una base plana.",
            en: "The part has no flat face on the bed: it stands on an edge or a point. Rotate it or give it a flat base.",
        ),
        "elephant_foot" => tr!(
            es: "Los agujeros que tocan la cama se cierran un poco en las primeras capas. Si necesitas la medida exacta, achaflana su boca de 0.3 a 0.5 mm.",
            en: "Holes that touch the bed close a little on the first layers. If you need the exact size, chamfer their edge by 0.3 to 0.5 mm.",
        ),
        "plate_edge_round" => tr!(
            es: "Hay bordes redondeados contra la cama{at} que se descuelgan en las primeras capas. Un chaflán de 45° sale más limpio.",
            en: "Some rounded edges touch the bed{at} and sag on the first layers. A 45° chamfer comes out cleaner.",
        ),
        "internal_void" => tr!(
            es: "La pieza tiene un hueco cerrado por dentro{at}. Si ahí va un imán, una tuerca u otra pieza, añádelo a expected_fits para que la impresora se detenga a tiempo de meterla; si no lo querías, rellénalo.",
            en: "The part has a closed hollow inside{at}. If a magnet, a nut or another part goes there, add it to expected_fits so that the printer stops in time to put it in; if you did not want it, fill it.",
        ),
        "build_volume" => tr!(
            es: "La pieza no cabe en el espacio de impresión. Redúcela, gírala o divídela.",
            en: "The part does not fit in the build volume. Make it smaller, rotate it or split it.",
        ),
        "units_suspect" => tr!(
            es: "El tamaño de la pieza no parece normal. Comprueba que las medidas del script estén en milímetros.",
            en: "The size of the part does not look right. Check that the measurements in the script are in millimeters.",
        ),
        _ => return None,
    })
}

fn first_number(text: &str) -> Option<u32> {
    text.split_whitespace().find_map(|word| word.parse().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorCode;
    use crate::lang::{Language, use_in_this_thread};
    use crate::overlap::tests::cube;
    use crate::overlap::triangles;
    use serde_json::json;

    fn output(code: i32, stdout: &str) -> CadOutput {
        CadOutput {
            code: Some(code),
            stdout: stdout.into(),
            stderr: String::new(),
        }
    }

    fn report(code: i32, findings: Value) -> (bool, Vec<String>) {
        report_of(&Design::default(), code, findings)
    }

    fn report_of(design: &Design, code: i32, findings: Value) -> (bool, Vec<String>) {
        let output = output(code, &json!({ "findings": findings }).to_string());
        read_report(&output, design).unwrap()
    }

    /// Dos zonas apiladas, de colores distintos, y una tercera suelta del segundo color.
    fn zones() -> Design {
        let zone = |color: &str, low: f64, high: f64| {
            (color.to_string(), [[0.0, 0.0, low], [10.0, 10.0, high]])
        };
        Design {
            zones: vec![
                zone("#4A6FA5", 0.0, 2.0),
                zone("#D9822B", 2.0, 4.0),
                zone("#D9822B", 4.3, 6.0),
            ],
            has_expected_bodies: true,
            body_count: None,
            overlap: Overlap::Unknown,
            triangles: Vec::new(),
            pockets: Vec::new(),
        }
    }

    /// Respuesta real de cad 0.11.30, con otras medidas.
    fn touching() -> Value {
        let clearance = |at: &str, gap: f64| json!({"severity": "warning", "code": "printing.clearance", "message": "clearance between parts is under the 0.762 mm recommended minimum", "location": at, "value": gap, "limit": 0.762, "op": "min"});
        json!([
            {"severity": "warning", "code": "several_solids", "message": "the mesh is 3 separate bodies: a process makes a part of one solid", "location": "mesh", "value": null, "limit": null},
            clearance("4, 6, 2", 0.0),
            clearance("0, 0, 2", 0.0),
            {"severity": "warning", "code": "printing.clearance", "message": "3 more of the same (measurements.rules lists every one)", "location": "measurements.rules", "value": null, "limit": null, "op": "min", "items": [
                {"location": "12, 6, 2", "value": 0.0},
                {"location": "10, 10, 2", "value": 0.0},
                {"location": "5, 5, 4", "value": 0.3}
            ]}
        ])
    }

    #[test]
    fn an_agreed_pocket_is_not_a_problem_and_another_hollow_is() {
        let _language = use_in_this_thread(Language::Es);
        let one = |code: &str, at: &str, severity: &str| json!({"severity": severity, "code": code, "message": "", "location": at, "value": 6.2, "limit": 5.0});
        let findings = json!([
            one("internal_void", "0, 0, 4.1", "warning"),
            one("printing.bridge_length", "-3.0, 0.1, 5.2", "warning"),
        ]);
        let pocket = Pocket {
            low: [-3.1, -3.1, 3.0],
            high: [3.1, 3.1, 5.2],
        };
        let design = Design {
            zones: Vec::new(),
            pockets: vec![pocket],
            ..zones()
        };
        assert_eq!(report_of(&design, 0, findings.clone()).1, [""; 0]);
        let unknown = Design {
            pockets: Vec::new(),
            ..design
        };
        let said = report_of(&unknown, 0, findings).1;
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said[0].contains("añádelo a expected_fits"), "{said:?}");

        let design = Design {
            pockets: vec![pocket],
            ..unknown
        };
        let others = json!([
            one("internal_void", "20, 0, 4.1", "warning"),
            one("internal_void", "0, 0, 4.1", "error"),
            one("printing.wall_thickness", "0, 0, 4.1", "warning"),
        ]);
        assert!(!report_of(&design, 0, others).1.is_empty());
    }

    #[test]
    fn color_zones_that_touch_are_not_a_problem() {
        let _language = use_in_this_thread(Language::Es);
        // Quedan el hueco de verdad y el contacto que no está entre dos colores.
        let near = "Partes demasiado juntas (cerca de X 12, Y 6, Z 2 mm y en 1 sitio más): las separan 0 mm y se recomienda al menos 0.762 mm, o pueden quedar pegadas. Sepáralas más, o únelas si son una sola pieza.";
        assert_eq!(
            report_of(&zones(), 0, touching()),
            (true, vec![near.into()])
        );

        let mut findings = touching();
        findings[3]["items"] = json!([{"location": "5, 5, 2", "value": 0.0}]);
        findings[3]["message"] = "1 more of the same (measurements.rules lists every one)".into();
        assert_eq!(report_of(&zones(), 0, findings.clone()).1, [""; 0]);

        // Si el resumen no trae todos los casos, no se puede descartar.
        findings[3]["message"] = "2 more of the same (measurements.rules lists every one)".into();
        assert_eq!(report_of(&zones(), 0, findings).1.len(), 1);
    }

    #[test]
    fn color_zones_are_said_to_overlap_only_where_they_do() {
        let _language = use_in_this_thread(Language::Es);
        // Respuesta real de cad 0.11.30 a dos cajas que solo se tocan.
        let pair = json!({"severity": "warning", "code": "bodies_intersect", "message": "body 1 and body 2 pass through each other: a slicer may join them or fill the overlap twice", "location": "0, 0, 4", "hint": "join them into one body (a union), or move them apart"});
        let more = json!({"severity": "warning", "code": "bodies_intersect", "message": "13 more pairs pass through each other (measurements.clearances lists every one)", "location": "clearances", "hint": null});
        let doubled = json!({"severity": "warning", "code": "mesh_overlap", "message": "faces lie on faces 0.01 mm apart", "location": "1, 2, 3"});
        let findings = json!([pair, pair, more]);
        let with = |overlap| Design { overlap, ..zones() };

        assert_eq!(
            report_of(&with(Overlap::Nowhere), 0, findings.clone()).1,
            [""; 0]
        );
        let found = report_of(&with(Overlap::At([1.5, 2.0, 3.25])), 0, findings.clone()).1;
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("(cerca de X 1.5, Y 2, Z 3.25 mm)"),
            "{found:?}"
        );

        // Sin una respuesta propia, o por otra causa, vale lo que diga cad.
        for (overlap, findings) in [
            (Overlap::Unknown, findings.clone()),
            (Overlap::Nowhere, json!([doubled])),
        ] {
            assert_eq!(report_of(&with(overlap), 0, findings).1.len(), 1);
        }
        for (overlap, said) in [(Overlap::Nowhere, 0), (Overlap::At([1.0; 3]), 1)] {
            let without_colors = Design {
                zones: Vec::new(),
                ..with(overlap)
            };
            let found = report_of(&without_colors, 0, findings.clone()).1;
            assert_eq!(found.len(), said, "{found:?}");
        }
    }

    #[test]
    fn the_bodies_are_the_ones_counted_in_the_file() {
        let _language = use_in_this_thread(Language::Es);
        // Lo que dice cad 0.11.30 de cuatro cajas apiladas que comparten caras.
        let findings = json!([{"severity": "warning", "code": "several_solids", "message": "the mesh is 16 separate bodies: a process makes a part of one solid", "location": "mesh", "value": null, "limit": null}]);
        for (body_count, said) in [
            (Some(4), Some(" 4 ")),
            (None, Some(" 16 ")),
            (Some(1), None),
        ] {
            let design = Design {
                body_count,
                ..Design::default()
            };
            let found = report_of(&design, 0, findings.clone()).1;
            assert_eq!(found.len(), said.iter().len(), "{found:?}");
            assert!(said.is_none_or(|said| found[0].contains(said)), "{found:?}");
        }
    }

    #[test]
    fn a_body_that_rests_on_another_is_not_an_overhang() {
        let _language = use_in_this_thread(Language::Es);
        // Lo que responde cad 0.11.30 a una zona apoyada en otra: un aviso por triángulo y el total.
        let overhang = |at: &str| json!({"severity": "warning", "code": "printing.overhang_angle", "message": "down-facing surface angle from horizontal 0 deg is under the 45 deg recommended minimum", "location": at, "value": 0.0, "limit": 45.0});
        let total = json!({"severity": "info", "code": "overhangs", "message": "100 mm2 faces down at under 45 deg from horizontal, off the plate, 2 triangles", "location": "6.67, 3.33, 2", "value": null, "limit": null});
        let rest = json!({"severity": "warning", "code": "printing.overhang_angle", "message": "1 more of the same (measurements.rules lists every one)", "location": "measurements.rules", "value": null, "limit": null, "items": [{"location": "3.3333, 6.6667, 2", "value": 0.0}]});
        let findings = json!([overhang("6.6667, 3.3333, 2"), rest, total]);
        let on_base = |far: f64| Design {
            triangles: triangles(&[
                cube([0.0; 3], [10.0, 10.0, 2.0]),
                cube([0.0, 0.0, 2.0], [far, 10.0, 4.0]),
            ]),
            ..zones()
        };
        // Un archivo ya hecho se abre sin sus colores.
        let without_colors = |far: f64| Design {
            zones: Vec::new(),
            ..on_base(far)
        };
        let said = |design: &Design| report_of(design, 0, findings.clone()).1;
        for design in [on_base(10.0), without_colors(10.0)] {
            assert_eq!(said(&design), [""; 0]);
        }
        for design in [on_base(12.0), without_colors(12.0), zones()] {
            let said = said(&design);
            assert!(
                said.len() == 1 && said[0].contains("en 1 sitio más"),
                "{said:?}"
            );
        }
    }

    #[test]
    fn in_one_color_or_with_other_bodies_than_expected_everything_is_said() {
        let _language = use_in_this_thread(Language::Es);
        let mut one_color = zones();
        for zone in &mut one_color.zones {
            zone.0 = "#4A6FA5".into();
        }
        for design in [one_color, Design::default()] {
            let (_, findings) = report_of(&design, 0, touching());
            assert!(findings[0].contains("3 cuerpos separados"), "{findings:?}");
            assert!(findings[1].contains("en 4 sitios más"), "{findings:?}");
        }
        let unexpected = Design {
            has_expected_bodies: false,
            ..zones()
        };
        let (_, findings) = report_of(&unexpected, 0, touching());
        assert!(findings[0].contains("3 cuerpos separados"), "{findings:?}");
    }

    /// Respuestas reales de cad 0.11.30, sin los campos que no se usan.
    fn overhang() -> Value {
        json!([
            {"severity": "warning", "code": "printing.overhang_angle", "message": "down-facing surface angle from horizontal 0 deg is under the 45 deg recommended minimum", "location": "-28.3333, -1.6667, 30", "hint": "support it, chamfer it to at least 45 deg from horizontal, or turn the part", "value": 0.0, "limit": 45.0, "op": "min"},
            {"severity": "info", "code": "overhangs", "message": "6300 mm2 (41.2% of the surface) faces down at under 45 deg from horizontal, off the plate, 8 triangles: printing.overhang_angle judges each", "location": "-28.33, -1.67, 30", "hint": "support it, chamfer the undersides to the angle or steeper, or turn the part (--candidates ranks the orientations; turn it in the model)"},
            {"severity": "info", "code": "families_not_measured", "message": "pins, details are not measured on this source", "location": "rules", "hint": "check the part's exact geometry (its STEP or its model) for them"},
            {"severity": "info", "code": "rules_general", "message": "the verdicts are cad general rules (version 2026-11-10)", "location": "rules", "hint": "for a named shop, compare the measurements with its own published limits"}
        ])
    }

    fn engraved_text() -> Value {
        json!([
            {"severity": "warning", "code": "printing.gap", "message": "gap between faces 0.2005 mm is under the 0.762 mm recommended minimum", "location": "-8.4893, -0.6064, 2.056", "hint": "open the gap to at least 0.762 mm or close it", "value": 0.200503194, "limit": 0.762, "op": "min"},
            {"severity": "error", "code": "printing.wall_supported", "message": "supported wall thickness 0.2008 mm is under the 0.8 mm minimum (2 beads of the 0.4 mm nozzle given)", "location": "4.5242, 0.4946, 2.2528", "hint": "thicken it to at least 0.8 mm", "value": 0.200836039, "limit": 0.8, "op": "min"},
            {"severity": "error", "code": "printing.wall_supported", "message": "12 more of the same (measurements.rules lists every one)", "location": "measurements.rules", "hint": "thicken it to at least 0.8 mm", "items": [{"location": "6.8169, -0.9584, 2.0933", "value": 0.230872336}], "op": "min"},
            {"severity": "error", "code": "printing.wall_unsupported", "message": "unsupported wall thickness 0.1 mm is under the 0.8 mm minimum", "location": "1, 2, 3", "hint": "thicken it to at least 0.8 mm, or join it to the part on a second side", "value": 0.1, "limit": 0.8, "op": "min"}
        ])
    }

    #[test]
    fn an_overhang_is_said_once_and_says_who_adds_the_supports() {
        for (language, text) in [
            (
                Language::Es,
                "Voladizo de 0° respecto de la horizontal (cerca de X -28.33, Y -1.67, Z 30 mm): por debajo de 45° puede necesitar soportes. cad2bambu pone soportes al laminar si hacen falta; si prefieres evitarlos, gira la pieza.",
            ),
            (
                Language::En,
                "Overhang at 0° from horizontal (near X -28.33, Y -1.67, Z 30 mm): below 45° it may need supports. cad2bambu adds supports when slicing if they are needed; to avoid them, rotate the part.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(report(0, overhang()), (true, vec![text.to_string()]));
        }
    }

    #[test]
    fn repeated_findings_are_one_with_the_worst_value_and_what_blocks_goes_first() {
        let _language = use_in_this_thread(Language::Es);
        let (passed, findings) = report(1, engraved_text());
        assert!(!passed);
        assert_eq!(
            findings,
            [
                "Pared demasiado fina (cerca de X 1, Y 2, Z 3 mm y en 13 sitios más): mide 0.1 mm y necesita al menos 0.8 mm. Dale más grosor o únela a otra parte de la pieza.",
                "Ranura demasiado estrecha (cerca de X -8.49, Y -0.61, Z 2.06 mm): mide 0.2 mm y se recomienda al menos 0.762 mm, o puede quedar cerrada. Ábrela más o ciérrala.",
            ]
        );
    }

    #[test]
    fn a_finding_we_do_not_know_keeps_the_original_text_with_an_introduction() {
        let unknown = json!([{"severity": "warning", "code": "printing.new_rule", "message": "the part is odd", "location": "mesh", "hint": "make it even", "value": 1.0, "limit": 2.0}]);
        for (language, text) in [
            (
                Language::Es,
                "Aviso de cad, en inglés: the part is odd (make it even)",
            ),
            (
                Language::En,
                "Notice from cad: the part is odd (make it even)",
            ),
        ] {
            let _language = use_in_this_thread(language);
            assert_eq!(report(0, unknown.clone()).1, [text]);
        }
    }

    #[test]
    fn every_known_finding_speaks_the_language_and_leaves_no_english_behind() {
        let _language = use_in_this_thread(Language::Es);
        for code in [
            "printing.wall",
            "printing.wall_supported",
            "printing.wall_unsupported",
            "printing.skin_layer",
            "printing.skin_layers",
            "printing.overhang_angle",
            "printing.bridge_length",
            "printing.cantilever_length",
            "printing.hole_diameter",
            "printing.horizontal_hole",
            "printing.horizontal_hole_diameter",
            "printing.pin_diameter",
            "printing.pin_aspect",
            "printing.clearance",
            "printing.gap",
            "printing.emboss_height",
            "printing.engrave_depth",
            "printing.engrave_width",
            "printing.knife_edge",
            "printing.warp_length",
            "printing.build_volume",
            "overhangs",
            "several_solids",
            "several_bodies",
            "bodies_intersect",
            "mesh_overlap",
            "not_watertight",
            "not_sound",
            "mesh_repaired",
            "no_bed_contact",
            "elephant_foot",
            "plate_edge_round",
            "internal_void",
            "units_suspect",
        ] {
            let finding = json!([{"severity": "warning", "code": code, "message": "2 english words", "location": "mesh", "hint": "do it", "value": 1.0, "limit": 2.0}]);
            let (_, findings) = report(0, finding);
            assert_eq!(findings.len(), 1, "{code}");
            assert!(!findings[0].contains("english"), "{code}: {}", findings[0]);
        }
    }

    #[test]
    fn a_check_that_could_not_be_done_never_approves_and_says_so() {
        let _language = use_in_this_thread(Language::Es);
        let too_big = r#"{"ok": false, "error": "the mesh is too big", "status": "not_checked"}"#;
        let (passed, findings) = read_report(&output(3, too_big), &Design::default()).unwrap();
        assert!(!passed);
        assert_eq!(
            findings,
            [
                "cad no pudo revisar si la pieza se puede imprimir: the mesh is too big. Repite la operación; si vuelve a pasar, simplifica la pieza."
            ]
        );

        for silent in [output(1, ""), output(0, ""), output(0, "listo")] {
            let err = read_report(&silent, &Design::default()).unwrap_err();
            assert_eq!(err.code, ErrorCode::ProcessFailed);
            assert!(!err.message.contains("Some("), "{err}");
            assert!(err.remedy.contains("Repite"), "{err}");
        }
    }
}
