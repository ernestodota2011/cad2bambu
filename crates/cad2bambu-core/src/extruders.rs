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
    filament_count: usize,
    /// Piezas sin color, o con uno que no está en `filament_colors`, asignadas por orden.
    pub assigned_by_order: usize,
}

impl ItemExtruders {
    pub fn for_item(&self, index: usize) -> usize {
        self.extruders
            .get(index)
            .copied()
            .unwrap_or_else(|| by_order(index, self.filament_count))
    }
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
                    by_order(index, filament_colors.len())
                },
                |filament| filament + 1,
            )
        })
        .collect();
    Ok(ItemExtruders {
        extruders,
        filament_count: filament_colors.len(),
        assigned_by_order,
    })
}

fn read_item_colors(model_xml: &str) -> Result<Vec<Option<String>>, CoreError> {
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
}
