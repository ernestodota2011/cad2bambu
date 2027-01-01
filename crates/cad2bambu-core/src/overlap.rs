//! Cómo se tocan los cuerpos de un diseño: si ocupan el mismo sitio y si uno descansa sobre otro.

use crate::cad::PlacedMesh;

/// Un solape más fino que esto no cambia lo que se imprime, y dos curvas que se tocan se cruzan un poco
/// menos porque cada malla las aproxima por su cuenta.
const THINNEST_MM: f64 = 0.08;

/// Separación entre rectas: el ancho de una línea de plástico.
const STEP_MM: f64 = 0.4;

#[derive(Debug, Default, PartialEq)]
pub(crate) enum Overlap {
    /// Las mallas no dejan saberlo.
    #[default]
    Unknown,
    Nowhere,
    At([f64; 3]),
}

/// Cruza el diseño con rectas en las tres direcciones y cuenta en cuántos cuerpos está cada tramo.
pub(crate) fn find_overlap(meshes: &[PlacedMesh]) -> Overlap {
    let triangles = triangles(meshes);
    if triangles.is_empty() {
        return Overlap::Unknown;
    }
    let views = [0, 1, 2].map(|axis| View::new(axis, &triangles));
    for view in &views {
        let [across, up] = view.lines();
        for row in 0..up {
            for column in 0..across {
                let at = view.line_at(column, row);
                let Some(shared) = view.shared(at) else {
                    return Overlap::Unknown;
                };
                for [low, high] in shared {
                    let place = view.place(at, (low + high) / 2.0);
                    match thick_in_every(&views, place) {
                        Some(true) => return Overlap::At(place),
                        Some(false) => {}
                        None => return Overlap::Unknown,
                    }
                }
            }
        }
    }
    Overlap::Nowhere
}

/// `None` si alguna de las mallas no deja saberlo.
fn thick_in_every(views: &[View<'_>], place: [f64; 3]) -> Option<bool> {
    for view in views {
        if !view.is_thick(place)? {
            return Some(false);
        }
    }
    Some(true)
}

pub(crate) type Triangle = [[f64; 3]; 3];

pub(crate) fn triangles(meshes: &[PlacedMesh]) -> Vec<Triangle> {
    let of_mesh = |mesh: &PlacedMesh| {
        let corners = |face: &[usize; 3]| face.map(|at| mesh.vertices[at]);
        mesh.triangles.iter().map(corners).collect::<Vec<_>>()
    };
    meshes.iter().flat_map(of_mesh).collect()
}

/// Para saber si una cara que mira hacia abajo descansa sobre otro cuerpo. `cad` mide cada uno por su
/// cuenta y llama voladizo a la cara.
pub(crate) struct Undersides<'a>(View<'a>);

impl<'a> Undersides<'a> {
    pub fn new(triangles: &'a [Triangle]) -> Self {
        Self(View::new(2, triangles))
    }

    /// Si los triángulos que miran hacia abajo en `place` tienen material debajo en toda su superficie,
    /// y no solo en ese punto. Lo que sobresale menos que una línea de plástico no cuenta.
    pub fn rest_on_material(&self, [x, y, z]: [f64; 3]) -> bool {
        const TOLERANCE_MM: f64 = 0.01;
        let at = [x, y];
        let [column, row] = self.0.cell(at);
        let mut faces = self.0.cells[row * self.0.side + column]
            .iter()
            .map(|&index| &self.0.triangles[index as usize])
            .filter(|triangle| {
                let crossing = self.0.crossing(triangle, at);
                crossing.is_some_and(|(depth, step)| step > 0 && (depth - z).abs() < TOLERANCE_MM)
            })
            .peekable();
        faces.peek().is_some() && faces.all(|face| self.is_held(face))
    }

    fn is_held(&self, [a, b, c]: &Triangle) -> bool {
        const MOST_PARTS: usize = 200;
        let length = |p: &[f64; 3], q: &[f64; 3]| (q[0] - p[0]).hypot(q[1] - p[1]);
        let longest = length(a, b).max(length(b, c)).max(length(c, a));
        let parts = ((longest / STEP_MM).ceil() as usize).clamp(1, MOST_PARTS);
        (0..parts).all(|i| {
            (0..parts - i).all(|j| {
                let [u, v] = [i, j].map(|index| (index as f64 + 1.0 / 3.0) / parts as f64);
                let [x, y, z] =
                    [0, 1, 2].map(|axis| a[axis] * (1.0 - u - v) + b[axis] * u + c[axis] * v);
                let near = [0.0, STEP_MM, -STEP_MM];
                near.iter().any(|dx| {
                    near.iter()
                        .any(|dy| self.has_material([x + dx, y + dy], z - THINNEST_MM))
                })
            })
        })
    }

    fn has_material(&self, at: [f64; 2], z: f64) -> bool {
        let [column, row] = self.0.cell(at);
        let depth: i32 = self.0.cells[row * self.0.side + column]
            .iter()
            .filter_map(|&index| self.0.crossing(&self.0.triangles[index as usize], at))
            .filter(|(depth, _)| *depth <= z)
            .map(|(_, step)| step)
            .sum();
        depth > 0
    }
}

/// Los triángulos vistos a lo largo de un eje, repartidos en casillas para no mirarlos todos.
struct View<'a> {
    axis: usize,
    triangles: &'a [Triangle],
    low: [f64; 2],
    high: [f64; 2],
    side: usize,
    cells: Vec<Vec<u32>>,
}

impl<'a> View<'a> {
    fn new(axis: usize, triangles: &'a [Triangle]) -> Self {
        let mut view = Self {
            axis,
            triangles,
            low: [f64::INFINITY; 2],
            high: [f64::NEG_INFINITY; 2],
            side: (triangles.len() / 4).isqrt().clamp(16, 256),
            cells: Vec::new(),
        };
        for corner in triangles.iter().flatten() {
            let flat = view.flat(corner);
            for side in 0..2 {
                view.low[side] = view.low[side].min(flat[side]);
                view.high[side] = view.high[side].max(flat[side]);
            }
        }
        view.cells = vec![Vec::new(); view.side * view.side];
        for (index, triangle) in (0u32..).zip(triangles) {
            let corners = triangle.each_ref().map(|corner| view.flat(corner));
            let edge = |pick: fn(f64, f64) -> f64| {
                [0, 1].map(|side| corners.iter().map(|c| c[side]).reduce(pick).unwrap_or(0.0))
            };
            let [first, last] = [edge(f64::min), edge(f64::max)].map(|corner| view.cell(corner));
            for row in first[1]..=last[1] {
                for column in first[0]..=last[0] {
                    view.cells[row * view.side + column].push(index);
                }
            }
        }
        view
    }

    fn flat(&self, point: &[f64; 3]) -> [f64; 2] {
        [point[(self.axis + 1) % 3], point[(self.axis + 2) % 3]]
    }

    fn cell(&self, at: [f64; 2]) -> [usize; 2] {
        [0, 1].map(|side| {
            let part = (at[side] - self.low[side]) / (self.high[side] - self.low[side]);
            // De decimal a entero, Rust lleva lo negativo y lo que no es un número a 0.
            ((part * self.side as f64) as usize).min(self.side - 1)
        })
    }

    /// Cuántas rectas hay en cada sentido.
    fn lines(&self) -> [usize; 2] {
        [0, 1].map(|side| ((self.high[side] - self.low[side]) / STEP_MM).ceil() as usize)
    }

    fn line_at(&self, column: usize, row: usize) -> [f64; 2] {
        let along = |side: usize, index: usize| {
            let count = self.lines()[side] as f64;
            self.low[side] + (self.high[side] - self.low[side]) * (index as f64 + 0.5) / count
        };
        [along(0, column), along(1, row)]
    }

    fn place(&self, at: [f64; 2], depth: f64) -> [f64; 3] {
        let mut place = [0.0; 3];
        place[self.axis] = depth;
        place[(self.axis + 1) % 3] = at[0];
        place[(self.axis + 2) % 3] = at[1];
        place
    }

    /// Tramos de la recta que están en más de un cuerpo. Nada si alguna malla está del revés o abierta.
    fn shared(&self, at: [f64; 2]) -> Option<Vec<[f64; 2]>> {
        let [column, row] = self.cell(at);
        let mut crossings: Vec<(f64, i32)> = self.cells[row * self.side + column]
            .iter()
            .filter_map(|&index| self.crossing(&self.triangles[index as usize], at))
            .collect();
        crossings.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut shared = Vec::new();
        let (mut depth, mut since) = (0, 0.0);
        for (index, &(place, step)) in crossings.iter().enumerate() {
            let before = depth;
            depth += step;
            if before < 2 && depth >= 2 {
                since = place;
            } else if before >= 2 && depth < 2 {
                shared.push([since, place]);
            }
            let next = crossings
                .get(index + 1)
                .map_or(f64::INFINITY, |next| next.0);
            if depth < 0 && next - place > THINNEST_MM {
                return None;
            }
        }
        (depth == 0).then_some(shared)
    }

    /// Dónde corta la recta al triángulo, y si ahí entra en el cuerpo (1) o sale de él (-1).
    fn crossing(&self, triangle: &Triangle, at: [f64; 2]) -> Option<(f64, i32)> {
        let [a, b, c] = triangle.each_ref().map(|corner| self.flat(corner));
        // Cada lado se mira siempre en el mismo sentido: los dos triángulos que lo comparten
        // responden igual y la recta no se cuela entre ellos ni los corta dos veces.
        let passes = |p: [f64; 2], q: [f64; 2]| {
            let [p, q] = if p[1] <= q[1] { [p, q] } else { [q, p] };
            (p[1] <= at[1]) != (q[1] <= at[1])
                && at[0] < p[0] + (q[0] - p[0]) * ((at[1] - p[1]) / (q[1] - p[1]))
        };
        if !(passes(a, b) ^ passes(b, c) ^ passes(c, a)) {
            return None;
        }
        let area = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
            (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
        };
        let whole = area(a, b, c);
        let depths = triangle.map(|corner| corner[self.axis]);
        let [low, high] = [f64::min, f64::max].map(|pick| depths.into_iter().fold(depths[0], pick));
        let depth =
            (depths[0] * area(b, c, at) + depths[1] * area(c, a, at) + depths[2] * area(a, b, at))
                / whole;
        Some((depth.clamp(low, high), if whole > 0.0 { -1 } else { 1 }))
    }

    fn is_thick(&self, place: [f64; 3]) -> Option<bool> {
        let depth = place[self.axis];
        let shared = self.shared(self.flat(&place))?;
        Some(
            shared
                .iter()
                .any(|[low, high]| high - low > THINNEST_MM && (*low..=*high).contains(&depth)),
        )
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Prisma recto sobre un contorno en sentido antihorario.
    fn prism(outline: &[[f64; 2]], low: f64, high: f64) -> PlacedMesh {
        let count = outline.len();
        let layer = |z: f64| outline.iter().map(move |[x, y]| [*x, *y, z]);
        let mut triangles = Vec::new();
        for at in 1..count - 1 {
            triangles.push([0, at + 1, at]);
            triangles.push([count, count + at, count + at + 1]);
        }
        for at in 0..count {
            let next = (at + 1) % count;
            triangles.push([at, next, count + next]);
            triangles.push([at, count + next, count + at]);
        }
        PlacedMesh {
            vertices: layer(low).chain(layer(high)).collect(),
            triangles,
        }
    }

    pub(crate) fn cube(low: [f64; 3], high: [f64; 3]) -> PlacedMesh {
        let ([x, y, z], [far_x, far_y, top]) = (low, high);
        prism(&[[x, y], [far_x, y], [far_x, far_y], [x, far_y]], z, top)
    }

    fn circle(radius: f64, sides: usize) -> Vec<[f64; 2]> {
        let angle = |at: usize| std::f64::consts::TAU * at as f64 / sides as f64;
        (0..sides)
            .map(|at| [radius * angle(at).cos(), radius * angle(at).sin()])
            .collect()
    }

    fn turned_inside_out(mut mesh: PlacedMesh) -> PlacedMesh {
        for face in &mut mesh.triangles {
            face.swap(1, 2);
        }
        mesh
    }

    /// Un cuerpo con un hueco cerrado o abierto a ras de la forma que se le quita.
    fn without(mut body: PlacedMesh, hole: PlacedMesh) -> PlacedMesh {
        let first = body.vertices.len();
        let hole = turned_inside_out(hole);
        body.vertices.extend(hole.vertices);
        body.triangles
            .extend(hole.triangles.iter().map(|face| face.map(|at| at + first)));
        body
    }

    fn base() -> PlacedMesh {
        cube([0.0; 3], [20.0, 20.0, 4.0])
    }

    #[test]
    fn bodies_that_only_touch_do_not_overlap() {
        let inlay = || cube([7.0, 7.0, 2.0], [13.0, 13.0, 4.0]);
        let disc = |sides| prism(&circle(6.0, sides), 0.0, 4.0);
        for (name, meshes) in [
            ("uno solo", vec![base()]),
            (
                "apilados",
                vec![base(), cube([0.0, 0.0, 4.0], [20.0, 20.0, 8.0])],
            ),
            (
                "de lado",
                vec![base(), cube([20.0, 3.0, 0.0], [28.0, 9.0, 4.0])],
            ),
            ("embutido", vec![without(base(), inlay()), inlay()]),
            // El mismo círculo, con otra malla en cada cuerpo.
            (
                "curvo",
                vec![
                    without(prism(&circle(12.0, 60), 0.0, 4.0), disc(90)),
                    disc(62),
                ],
            ),
        ] {
            assert_eq!(find_overlap(&meshes), Overlap::Nowhere, "{name}");
        }
    }

    #[test]
    fn bodies_in_the_same_place_are_found_however_thin_the_overlap() {
        for (name, other, [low, high]) in [
            (
                "encima",
                cube([0.0, 0.0, 3.9], [20.0, 20.0, 8.0]),
                [3.9, 4.0],
            ),
            (
                "dentro",
                cube([7.0, 7.0, 1.0], [13.0, 13.0, 3.0]),
                [1.0, 3.0],
            ),
            ("repetido", base(), [0.0, 4.0]),
        ] {
            let Overlap::At([_, _, z]) = find_overlap(&[base(), other]) else {
                panic!("{name}");
            };
            assert!((low..=high).contains(&z), "{name}: {z}");
        }
        for (axis, corner) in [(0, [19.9, 3.0, 0.0]), (1, [3.0, 19.9, 0.0])] {
            let side = cube(corner, corner.map(|low| low + 6.0));
            let Overlap::At(place) = find_overlap(&[base(), side]) else {
                panic!("de lado, eje {axis}");
            };
            assert!((19.9..=20.0).contains(&place[axis]), "{place:?}");
        }
    }

    #[test]
    fn a_face_rests_only_when_there_is_material_under_all_of_it() {
        let inlay = || cube([7.0, 7.0, 2.0], [13.0, 13.0, 4.0]);
        let disc = |sides, low| prism(&circle(6.0, sides), low, 4.0);
        let on_top = |low: [f64; 2], high: [f64; 2]| {
            let top = cube([low[0], low[1], 4.0], [high[0], high[1], 6.0]);
            vec![base(), top]
        };
        let inside = [9.0, 11.0, 2.0];
        let center = [9.0, 11.0, 4.0];
        for (name, meshes, place, rests) in [
            (
                "embutido",
                vec![without(base(), inlay()), inlay()],
                inside,
                true,
            ),
            (
                "hueco cerrado",
                vec![without(base(), cube([7.0, 7.0, 1.0], [13.0, 13.0, 3.0]))],
                [9.0, 11.0, 3.0],
                false,
            ),
            (
                "curvo",
                vec![
                    without(prism(&circle(12.0, 60), 0.0, 4.0), disc(90, 2.0)),
                    disc(62, 2.0),
                ],
                [1.0, 0.5, 2.0],
                true,
            ),
            ("apoyado", on_top([2.0; 2], [18.0; 2]), center, true),
            (
                "asoma una línea",
                on_top([-0.3; 2], [20.3; 2]),
                center,
                true,
            ),
            // El punto que se mira está apoyado, y los bordes de la misma cara cuelgan.
            ("seta", on_top([-9.0; 2], [29.0; 2]), center, false),
            ("repisa", on_top([2.0; 2], [24.0, 18.0]), center, false),
            (
                "separado",
                vec![base(), cube([2.0, 2.0, 4.3], [18.0, 18.0, 6.0])],
                [9.0, 11.0, 4.3],
                false,
            ),
            ("sin cara ahí", vec![base()], [9.0, 11.0, 3.0], false),
        ] {
            let triangles = triangles(&meshes);
            let undersides = Undersides::new(&triangles);
            assert_eq!(undersides.rest_on_material(place), rests, "{name}");
        }
    }

    #[test]
    fn a_mesh_that_cannot_be_trusted_is_not_an_answer() {
        let mut open = base();
        open.triangles.truncate(4);
        open.triangles.remove(1);
        for (name, meshes) in [
            ("sin mallas", vec![]),
            (
                "del revés",
                vec![
                    base(),
                    turned_inside_out(cube([30.0, 0.0, 0.0], [40.0, 9.0, 4.0])),
                ],
            ),
            ("abierta", vec![open]),
        ] {
            assert_eq!(find_overlap(&meshes), Overlap::Unknown, "{name}");
        }
    }
}
