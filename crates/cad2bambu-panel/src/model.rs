//! La pieza tal como quedó en la placa: su malla, su sitio y el color de cada cuerpo.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use zip::ZipArchive;

const BUILD: &str = "3D/3dmodel.model";
const SETTINGS: &str = "Metadata/model_settings.config";
/// Una malla mayor tardaría más en dibujarse que en mirarla: se usa su vista guardada.
const LARGEST_ENTRY: u64 = 60 * 1024 * 1024;

pub struct Body {
    pub triangles: Vec<[[f32; 3]; 3]>,
    /// Qué filamento lo imprime, contando desde 0.
    pub filament: usize,
}

pub struct Model {
    pub bodies: Vec<Body>,
    /// Si da sombra en la placa.
    pub shadow: bool,
}

impl Model {
    /// El hueco que ocupa en la placa, en milímetros desde su esquina.
    pub fn bounds(&self) -> [[f32; 3]; 2] {
        let mut bounds = [[f32::INFINITY; 3], [f32::NEG_INFINITY; 3]];
        for corner in self
            .bodies
            .iter()
            .flat_map(|b| b.triangles.iter().flatten())
        {
            for axis in 0..3 {
                bounds[0][axis] = bounds[0][axis].min(corner[axis]);
                bounds[1][axis] = bounds[1][axis].max(corner[axis]);
            }
        }
        bounds
    }
}

/// Filas de una matriz 3MF: tres de giro y una de sitio.
type Place = [f32; 12];
const STAY: Place = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

fn moved([x, y, z]: [f32; 3], m: &Place) -> [f32; 3] {
    [0, 1, 2].map(|at| x * m[at] + y * m[3 + at] + z * m[6 + at] + m[9 + at])
}

struct Component {
    path: String,
    object: String,
    place: Place,
}

#[derive(Default)]
struct Mesh {
    vertices: Vec<[f32; 3]>,
    triangles: Vec<[usize; 3]>,
}

fn bad(why: impl ToString) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why.to_string())
}

pub fn read(project_3mf: &Path) -> io::Result<Model> {
    let mut archive = ZipArchive::new(BufReader::new(File::open(project_3mf)?)).map_err(bad)?;

    let (mut parent, mut whole, mut components) = (String::new(), HashMap::new(), HashMap::new());
    let mut items = Vec::new();
    each(&mut archive, BUILD, |tag| {
        match tag.local_name().as_ref() {
            "object" => parent = value(tag, "id")?.unwrap_or_default(),
            "component" => {
                let component = Component {
                    path: value(tag, "path")?.unwrap_or_default(),
                    object: value(tag, "objectid")?.unwrap_or_default(),
                    place: place(tag)?,
                };
                let all: &mut Vec<Component> = components.entry(parent.clone()).or_default();
                all.push(component);
            }
            "item" => items.push((value(tag, "objectid")?.unwrap_or_default(), place(tag)?)),
            _ => {}
        }
        Ok(())
    })?;

    let (mut object, mut part, mut filaments) = (String::new(), None, HashMap::new());
    each(&mut archive, SETTINGS, |tag| {
        match tag.local_name().as_ref() {
            "object" => (object, part) = (value(tag, "id")?.unwrap_or_default(), None),
            "part" => part = value(tag, "id")?,
            "metadata" if value(tag, "key")?.as_deref() == Some("extruder") => {
                let filament: usize = value(tag, "value")?
                    .and_then(|text| text.parse().ok())
                    .ok_or_else(|| bad("extruder"))?;
                let filament = filament.saturating_sub(1);
                match &part {
                    Some(part) => filaments.insert((object.clone(), part.clone()), filament),
                    None => whole.insert(object.clone(), filament),
                };
            }
            _ => {}
        }
        Ok(())
    })?;

    let mut files: HashMap<String, HashMap<String, Mesh>> = HashMap::new();
    let mut bodies = Vec::new();
    for (object, on_plate) in &items {
        for component in components.get(object).into_iter().flatten() {
            let path = component.path.trim_start_matches('/');
            if !files.contains_key(path) {
                files.insert(path.to_owned(), meshes(&mut archive, path)?);
            }
            let mesh = files[path]
                .get(&component.object)
                .ok_or_else(|| bad("object"))?;
            let corner = |&at: &usize| -> io::Result<[f32; 3]> {
                let vertex = mesh.vertices.get(at).ok_or_else(|| bad("vertex"))?;
                Ok(moved(moved(*vertex, &component.place), on_plate))
            };
            let triangles = mesh
                .triangles
                .iter()
                .map(|[a, b, c]| Ok([corner(a)?, corner(b)?, corner(c)?]))
                .collect::<io::Result<_>>()?;
            let own = filaments.get(&(object.clone(), component.object.clone()));
            bodies.push(Body {
                triangles,
                filament: own.or(whole.get(object)).copied().unwrap_or(0),
            });
        }
    }
    if bodies.iter().all(|body| body.triangles.is_empty()) {
        return Err(bad("sin malla"));
    }
    Ok(Model {
        bodies,
        shadow: true,
    })
}

fn meshes(
    archive: &mut ZipArchive<BufReader<File>>,
    path: &str,
) -> io::Result<HashMap<String, Mesh>> {
    let mut all: Vec<(String, Mesh)> = Vec::new();
    each(archive, path, |tag| {
        let number = |name: &str| -> io::Result<f32> {
            let text = value(tag, name)?.ok_or_else(|| bad("vertex"))?;
            let number: f32 = text.parse().map_err(bad)?;
            number
                .is_finite()
                .then_some(number)
                .ok_or_else(|| bad(text))
        };
        let index = |name: &str| -> io::Result<usize> {
            let text = value(tag, name)?.ok_or_else(|| bad("triangle"))?;
            text.parse().map_err(bad)
        };
        match tag.local_name().as_ref() {
            "object" => all.push((value(tag, "id")?.unwrap_or_default(), Mesh::default())),
            "vertex" => {
                let (_, mesh) = all.last_mut().ok_or_else(|| bad("vertex"))?;
                mesh.vertices
                    .push([number("x")?, number("y")?, number("z")?]);
            }
            "triangle" => {
                let (_, mesh) = all.last_mut().ok_or_else(|| bad("triangle"))?;
                mesh.triangles
                    .push([index("v1")?, index("v2")?, index("v3")?]);
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(all.into_iter().collect())
}

fn each(
    archive: &mut ZipArchive<BufReader<File>>,
    name: &str,
    mut seen: impl FnMut(&BytesStart) -> io::Result<()>,
) -> io::Result<()> {
    let entry = archive.by_name(name).map_err(bad)?;
    if entry.size() > LARGEST_ENTRY {
        return Err(bad("malla demasiado grande"));
    }
    let mut reader = Reader::from_reader(BufReader::new(entry.take(LARGEST_ENTRY)));
    let mut buffer = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer).map_err(bad)? {
            Event::Start(tag) | Event::Empty(tag) => seen(&tag)?,
            Event::Eof => return Ok(()),
            _ => {}
        }
        buffer.clear();
    }
}

fn value(tag: &BytesStart, name: &str) -> io::Result<Option<String>> {
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(bad)?;
        if attribute.key.local_name().as_ref() == name {
            let text = attribute
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(bad)?;
            return Ok(Some(text.into_owned()));
        }
    }
    Ok(None)
}

fn place(tag: &BytesStart) -> io::Result<Place> {
    let Some(text) = value(tag, "transform")? else {
        return Ok(STAY);
    };
    let numbers: Vec<f32> = text
        .split_whitespace()
        .map(|number| number.parse().map_err(bad))
        .collect::<io::Result<_>>()?;
    numbers.try_into().map_err(|_| bad(text))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;
    use zip::write::{SimpleFileOptions, ZipWriter};

    /// Dos dados de 10 mm con colores distintos, uno junto al otro y girados a la vez 90°.
    pub fn project(path: &Path) {
        let corners = (0..8).map(|n| [n & 1, n >> 1 & 1, n >> 2 & 1].map(|c| c * 10));
        let vertices: String = corners
            .map(|[x, y, z]| format!(r#"<vertex x="{x}" y="{y}" z="{z}"/>"#))
            .collect();
        let sides = [
            [0, 2, 1],
            [1, 2, 3],
            [4, 5, 6],
            [5, 7, 6],
            [0, 1, 4],
            [1, 5, 4],
            [2, 6, 3],
            [3, 6, 7],
            [0, 4, 2],
            [2, 4, 6],
            [1, 3, 5],
            [3, 7, 5],
        ];
        let triangles: String = sides
            .iter()
            .map(|[a, b, c]| format!(r#"<triangle v1="{a}" v2="{b}" v3="{c}"/>"#))
            .collect();
        let build = r#"<model xmlns:p="p"><resources><object id="3"><components>
            <component p:path="/3D/Objects/o.model" objectid="1"/>
            <component p:path="/3D/Objects/o.model" objectid="1" transform="1 0 0 0 1 0 0 0 1 10 0 0"/>
            </components></object></resources>
            <build><item objectid="3" transform="0 1 0 -1 0 0 0 0 1 128 100 0"/></build></model>"#;
        let settings =
            r#"<config><object id="3"><metadata key="extruder" value="2"/></object></config>"#;
        let object =
            format!(r#"<model><object id="1"><mesh>{vertices}{triangles}</mesh></object></model>"#);
        let mut zip = ZipWriter::new(File::create(path).unwrap());
        for (name, text) in [
            (BUILD, build),
            (SETTINGS, settings),
            ("3D/Objects/o.model", &object),
        ] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(text.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn every_body_is_where_it_will_be_printed() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dados.3mf");
        project(&file);
        let model = read(&file).unwrap();
        assert_eq!(model.bodies.len(), 2);
        assert!(model.bodies.iter().all(|body| body.filament == 1));
        assert_eq!(model.bounds(), [[118.0, 100.0, 0.0], [128.0, 120.0, 10.0]]);
    }

    #[test]
    fn a_file_that_is_not_a_project_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("roto.3mf");
        std::fs::write(&file, "x").unwrap();
        assert!(read(&file).is_err());
        assert!(read(&dir.path().join("no-existe.3mf")).is_err());
    }
}
