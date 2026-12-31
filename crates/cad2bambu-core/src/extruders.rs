use crate::threemf::{ROOT_MODEL_ENTRY, invalid_xml, open_3mf, read_zip_string, xml_attr};
use crate::{CoreError, ErrorCode, tr, validate_filament_colors};
use quick_xml::Reader;
use quick_xml::events::Event;
use std::collections::HashMap;
use std::path::Path;

/// Extrusor (desde 1) de cada `<item>` del 3MF de origen, en su orden.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemExtruders {
    extruders: Vec<usize>,
    filament_colors: Vec<String>,
    /// Piezas sin color, o con uno que no está en `filament_colors`, asignadas por orden.
    assigned_by_order: usize,
    /// Las asignadas por orden que sí tienen color propio.
    recolored: usize,
}

impl ItemExtruders {
    pub fn for_item(&self, index: usize) -> usize {
        self.extruders
            .get(index)
            .copied()
            .unwrap_or_else(|| by_order(index, self.filament_colors.len()))
    }

    /// Lo que no coincide entre los colores pedidos y los del diseño.
    pub(crate) fn warnings(&self) -> Vec<String> {
        let [only] = self.filament_colors.as_slice() else {
            return self.multicolor_warnings();
        };
        if self.recolored == 0 || self.extruders.len() < 2 {
            return Vec::new();
        }
        vec![tr!(
            es: "Pediste un solo color: {} pieza(s) que tienen otro en el diseño se imprimirán en {only}.",
            en: "You asked for a single color: {} part(s) that have another one in the design will be printed in {only}.",
            self.recolored,
        )]
    }

    fn multicolor_warnings(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if self.assigned_by_order > 0 {
            warnings.push(tr!(
                es: "{} pieza(s) no tienen ninguno de los colores que pediste y recibieron uno por orden: revisa los colores en Bambu Studio antes de imprimir.",
                en: "{} part(s) have none of the colors you asked for and were given one by order: check the colors in Bambu Studio before printing.",
                self.assigned_by_order,
            ));
        }
        warnings
    }

    pub(crate) fn require_every_color(&self) -> Result<(), CoreError> {
        require_filaments_used(&self.filament_colors, &self.extruders)
    }
}

/// Falla si alguno de los colores pedidos no está entre los filamentos en uso, numerados desde 1.
pub(crate) fn require_filaments_used(
    filament_colors: &[String],
    used: &[usize],
) -> Result<(), CoreError> {
    let missing: Vec<&str> = (1..)
        .zip(filament_colors)
        .filter(|(filament, _)| !used.contains(filament))
        .map(|(_, color)| color.as_str())
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    Err(CoreError::new(
        ErrorCode::ValidationFailed,
        tr!(
            es: "Faltan colores: pediste {} y nada se imprime en {}.",
            en: "Colors are missing: you asked for {} and nothing is printed in {}.",
            filament_colors.len(),
            missing.join(", "),
        ),
        tr!(
            es: "Da ese color a su pieza en el script (por ejemplo pieza.color = \"#D9822B\") y vuelve a construir. Quítalo de la lista solo si la persona ya no lo quiere.",
            en: "Give that color to its part in the script (for example part.color = \"#D9822B\") and build again. Remove it from the list only if the person no longer wants it.",
        ),
    ))
}

fn by_order(index: usize, filament_count: usize) -> usize {
    index % filament_count + 1
}

pub fn plan_item_extruders(
    source_3mf: &Path,
    filament_colors: &[String],
) -> Result<ItemExtruders, CoreError> {
    validate_filament_colors(filament_colors)?;
    let model = read_zip_string(&mut open_3mf(source_3mf)?, ROOT_MODEL_ENTRY)?;
    let item_colors = read_item_colors(&model)?;
    if item_colors.is_empty() {
        return Err(CoreError::new(
            ErrorCode::ValidationFailed,
            tr!(
                es: "El 3MF de entrada no coloca ninguna pieza en la cama.",
                en: "The input 3MF does not place any part on the bed.",
            ),
            tr!(
                es: "Exporta un .3mf con al menos un objeto sólido.",
                en: "Export a .3mf with at least one solid object.",
            ),
        ));
    }

    let mut assigned_by_order = 0;
    let mut recolored = 0;
    let extruders = item_colors
        .iter()
        .enumerate()
        .map(|(index, color)| {
            let matching = color.as_deref().and_then(|color| {
                filament_colors
                    .iter()
                    .position(|filament| filament.eq_ignore_ascii_case(color))
            });
            matching.map_or_else(
                || {
                    assigned_by_order += 1;
                    recolored += usize::from(color.is_some());
                    by_order(index, filament_colors.len())
                },
                |filament| filament + 1,
            )
        })
        .collect();
    Ok(ItemExtruders {
        extruders,
        filament_colors: filament_colors.to_vec(),
        assigned_by_order,
        recolored,
    })
}

pub(crate) fn read_item_colors(model_xml: &str) -> Result<Vec<Option<String>>, CoreError> {
    let mut reader = Reader::from_str(model_xml);
    let mut buf = Vec::new();
    let mut materials: HashMap<String, Vec<String>> = HashMap::new();
    let mut material_id = String::new();
    let mut object_material: HashMap<String, (String, usize)> = HashMap::new();
    let mut items = Vec::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                match e.name().as_ref().rsplit(':').next().unwrap_or_default() {
                    "basematerials" => material_id = xml_attr(e, "id")?.unwrap_or_default(),
                    "base" => materials
                        .entry(material_id.clone())
                        .or_default()
                        .push(xml_attr(e, "displaycolor")?.unwrap_or_default()),
                    "object" => {
                        if let (Some(id), Some(pid)) = (xml_attr(e, "id")?, xml_attr(e, "pid")?) {
                            let index = xml_attr(e, "pindex")?
                                .and_then(|raw| raw.parse().ok())
                                .unwrap_or(0);
                            object_material.insert(id, (pid, index));
                        }
                    }
                    "item" => items.push(xml_attr(e, "objectid")?.unwrap_or_default()),
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(invalid_xml(ROOT_MODEL_ENTRY, &e)),
            _ => {}
        }
        buf.clear();
    }

    Ok(items
        .iter()
        .map(|object| {
            let (pid, index) = object_material.get(object)?;
            let color = materials.get(pid)?.get(*index)?;
            // displaycolor es #RRGGBB o #RRGGBBAA; el filamento no tiene transparencia.
            color.get(..7).map(str::to_string)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{Language, use_in_this_thread};
    use crate::threemf::write_zip;
    use tempfile::TempDir;

    fn plan(resources: &str, items: &str, colors: &[&str]) -> ItemExtruders {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("m.3mf");
        let xml = format!(
            r#"<model unit="millimeter"><resources>{resources}</resources><build>{items}</build></model>"#
        );
        write_zip(&path, &[(ROOT_MODEL_ENTRY, xml.as_bytes())]);
        let colors: Vec<String> = colors.iter().map(|c| c.to_string()).collect();
        plan_item_extruders(&path, &colors).unwrap()
    }

    const MATERIALS: &str = r##"<basematerials id="1"><base name="a" displaycolor="#D9822BFF"/><base name="b" displaycolor="#4A6FA5FF"/><base name="c" displaycolor="#00FF00FF"/></basematerials>"##;

    #[test]
    fn three_pieces_in_two_colors_follow_their_color_not_their_order() {
        let resources = format!(
            r#"{MATERIALS}<object id="3" pid="1" pindex="0"/><object id="4" pid="1" pindex="0"/><object id="5" pid="1" pindex="1"/>"#
        );
        let items = r#"<item objectid="3"/><item objectid="4"/><item objectid="5"/>"#;
        let plan = plan(&resources, items, &["#4a6fa5", "#D9822B"]);
        assert_eq!(plan.extruders, [2, 2, 1]);
        assert_eq!(plan.assigned_by_order, 0);
    }

    #[test]
    fn repeated_object_keeps_its_color_and_unknown_colors_fall_back_to_order() {
        let resources = format!(
            r#"{MATERIALS}<object id="3" pid="1" pindex="0"/><object id="4" pid="1" pindex="2"/><object id="5"/>"#
        );
        let items =
            r#"<item objectid="3"/><item objectid="3"/><item objectid="4"/><item objectid="5"/>"#;
        let plan = plan(&resources, items, &["#4A6FA5", "#D9822B"]);
        assert_eq!(plan.extruders, [2, 2, 1, 2]);
        assert_eq!(plan.assigned_by_order, 2);
        assert_eq!(plan.for_item(4), 1);
    }

    #[test]
    fn colors_that_do_not_match_the_design_are_told() {
        let resources = format!(
            r#"{MATERIALS}<object id="3" pid="1" pindex="0"/><object id="4" pid="1" pindex="1"/><object id="5"/>"#
        );
        let [orange, blue, bare] = ["3", "4", "5"].map(|id| format!(r#"<item objectid="{id}"/>"#));
        let both = format!("{orange}{blue}");
        let two = ["#4A6FA5", "#D9822B"];
        for (case, items, colors, es, en) in [
            ("cada una con el suyo", &both, &two[..], vec![], vec![]),
            (
                "ninguno de la pieza",
                &format!("{blue}{orange}{bare}"),
                &["#4A6FA5", "#FF0000"][..],
                vec!["2 pieza(s) no tienen ninguno de los colores que pediste"],
                vec!["2 part(s) have none of the colors you asked for"],
            ),
            (
                "uno para varias",
                &format!("{both}{orange}{bare}"),
                &["#4a6fa5"][..],
                vec!["Pediste un solo color: 2 pieza(s)"],
                vec!["You asked for a single color: 2 part(s)"],
            ),
            (
                "otro color para la única pieza",
                &orange,
                &["#FF0000"][..],
                vec![],
                vec![],
            ),
            (
                "piezas sin color",
                &bare.repeat(2),
                &["#FF0000"][..],
                vec![],
                vec![],
            ),
        ] {
            for (language, expected) in [(Language::Es, es), (Language::En, en)] {
                let _language = use_in_this_thread(language);
                let found = plan(&resources, items, colors).warnings();
                assert_eq!(found.len(), expected.len(), "{case}: {found:?}");
                for (text, start) in found.iter().zip(expected) {
                    assert!(text.starts_with(start), "{case}: {text}");
                }
            }
        }
    }

    #[test]
    fn every_requested_color_must_be_on_a_part() {
        let resources = format!(
            r#"{MATERIALS}<object id="3" pid="1" pindex="0"/><object id="4" pid="1" pindex="1"/>"#
        );
        let items = r#"<item objectid="3"/><item objectid="4"/>"#;
        let two = ["#4a6fa5", "#D9822B"];
        plan(&resources, items, &two).require_every_color().unwrap();
        plan(&resources, items, &["#FF0000"])
            .require_every_color()
            .unwrap();

        let four = ["#4A6FA5", "#FF0000", "#D9822B", "#00FF00"];
        let plan = plan(&resources, items, &four);
        for (language, message) in [
            (
                Language::Es,
                "Faltan colores: pediste 4 y nada se imprime en #FF0000, #00FF00.",
            ),
            (
                Language::En,
                "Colors are missing: you asked for 4 and nothing is printed in #FF0000, #00FF00.",
            ),
        ] {
            let _language = use_in_this_thread(language);
            let err = plan.require_every_color().unwrap_err();
            assert_eq!(err.code, ErrorCode::ValidationFailed);
            assert_eq!(err.message, message);
        }
    }
}
