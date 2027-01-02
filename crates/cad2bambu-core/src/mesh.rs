use std::collections::HashMap;

/// Vértices a menos de esta distancia son el mismo: hay exportadores que los repiten en cada cara.
const WELD_MM: f64 = 1e-3;

/// Parte conexa de una malla.
struct Component {
    /// Negativo si sus caras miran hacia dentro, como las de una cavidad.
    volume: f64,
    min: [f64; 3],
    max: [f64; 3],
}

/// Cuerpos separados de una malla: sus partes conexas, sin contar las cavidades internas.
/// `unit_mm` lleva las coordenadas a milímetros.
pub(crate) fn count_bodies(vertices: &[[f64; 3]], triangles: &[[usize; 3]], unit_mm: f64) -> usize {
    let components = components(vertices, triangles, unit_mm);
    let Some(largest) = components
        .iter()
        .max_by(|a, b| a.volume.abs().total_cmp(&b.volume.abs()))
    else {
        return 0;
    };
    let is_body = |part: &Component| part.volume.signum() == largest.volume.signum();
    let is_cavity = |part: &Component| {
        !is_body(part)
            && components.iter().any(|other| {
                is_body(other)
                    && (0..3).all(|axis| {
                        other.min[axis] <= part.min[axis] && part.max[axis] <= other.max[axis]
                    })
            })
    };
    components.iter().filter(|part| !is_cavity(part)).count()
}

/// Si falta alguna cara o está al revés. En milímetros.
pub(crate) fn is_open(vertices: &[[f64; 3]], triangles: &[[usize; 3]]) -> bool {
    let welded = weld(vertices, 1.0);
    // Cada borde se recorre tantas veces en un sentido como en el otro, también donde se tocan dos cuerpos.
    let mut sides: HashMap<(usize, usize), i64> = HashMap::new();
    for corners in triangles {
        let [a, b, c] = corners.map(|at| welded[at]);
        for (from, to) in [(a, b), (b, c), (c, a)] {
            *sides.entry((from.min(to), from.max(to))).or_default() +=
                if from < to { 1 } else { -1 };
        }
    }
    sides
        .iter()
        .any(|((a, b), balance)| a != b && *balance != 0)
}

/// El primer vértice que está en el mismo sitio que cada uno.
fn weld(vertices: &[[f64; 3]], unit_mm: f64) -> Vec<usize> {
    let mut first_at = HashMap::new();
    vertices
        .iter()
        .enumerate()
        .map(|(index, vertex)| {
            // Sumar 0 iguala -0 con 0, que no comparten bits.
            let cell = vertex.map(|c| ((c * unit_mm / WELD_MM).round() + 0.0).to_bits());
            *first_at.entry(cell).or_insert(index)
        })
        .collect()
}

fn components(vertices: &[[f64; 3]], triangles: &[[usize; 3]], unit_mm: f64) -> Vec<Component> {
    let welded = weld(vertices, unit_mm);
    let faces = || {
        triangles
            .iter()
            .map(|corners| corners.map(|at| welded[at]))
            .filter(|[a, b, c]| a != b && b != c && a != c)
    };
    let mut parent: Vec<usize> = (0..vertices.len()).collect();
    for [a, b, c] in faces() {
        for other in [b, c] {
            let (a, other) = (root(&mut parent, a), root(&mut parent, other));
            parent[other] = a;
        }
    }

    let mut found: HashMap<usize, Component> = HashMap::new();
    for [a, b, c] in faces() {
        let part_root = root(&mut parent, a);
        let origin = vertices[part_root];
        let part = found.entry(part_root).or_insert(Component {
            volume: 0.0,
            min: origin,
            max: origin,
        });
        let [p, q, r] = [a, b, c].map(|at| {
            let vertex = vertices[at];
            for (axis, value) in vertex.into_iter().enumerate() {
                part.min[axis] = part.min[axis].min(value);
                part.max[axis] = part.max[axis].max(value);
            }
            [0, 1, 2].map(|axis| vertex[axis] - origin[axis])
        });
        part.volume += (p[0] * (q[1] * r[2] - q[2] * r[1])
            + p[1] * (q[2] * r[0] - q[0] * r[2])
            + p[2] * (q[0] * r[1] - q[1] * r[0]))
            / 6.0;
    }
    found.into_values().collect()
}

fn root(parent: &mut [usize], mut at: usize) -> usize {
    while parent[at] != at {
        parent[at] = parent[parent[at]];
        at = parent[at];
    }
    at
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Caja con las caras hacia fuera, o hacia dentro si es una cavidad.
    pub(crate) fn push_box(
        mesh: &mut (Vec<[f64; 3]>, Vec<[usize; 3]>),
        min: [f64; 3],
        max: [f64; 3],
        inward: bool,
    ) {
        let first = mesh.0.len();
        for corner in 0..8_usize {
            mesh.0.push([0, 1, 2].map(|axis| {
                if corner >> axis & 1 == 1 {
                    max[axis]
                } else {
                    min[axis]
                }
            }));
        }
        for [a, b, c, d] in [
            [0, 2, 3, 1],
            [4, 5, 7, 6],
            [0, 1, 5, 4],
            [2, 6, 7, 3],
            [0, 4, 6, 2],
            [1, 3, 7, 5],
        ] {
            for [i, j, k] in [[a, b, c], [a, c, d]] {
                let [j, k] = if inward { [k, j] } else { [j, k] };
                mesh.1.push([first + i, first + j, first + k]);
            }
        }
    }

    fn bodies(boxes: &[([f64; 3], [f64; 3], bool)]) -> usize {
        let mut mesh = Default::default();
        for &(min, max, inward) in boxes {
            push_box(&mut mesh, min, max, inward);
        }
        count_bodies(&mesh.0, &mesh.1, 1.0)
    }

    #[test]
    fn a_mesh_is_open_if_a_face_is_missing_or_turned_around() {
        let mut mesh = Default::default();
        push_box(&mut mesh, [0.0; 3], [20.0; 3], false);
        push_box(&mut mesh, [5.0; 3], [15.0; 3], true);
        // Otra caja que comparte una cara con la primera.
        push_box(&mut mesh, [20.0, 0.0, 0.0], [40.0, 20.0, 20.0], false);
        let (vertices, whole) = mesh;
        assert!(!is_open(&vertices, &whole));
        // Como un STL, que repite los vértices en cada cara.
        let loose: Vec<[f64; 3]> = whole.iter().flatten().map(|&at| vertices[at]).collect();
        let apart: Vec<[usize; 3]> = (0..whole.len())
            .map(|i| [3 * i, 3 * i + 1, 3 * i + 2])
            .collect();
        assert!(!is_open(&loose, &apart));

        assert!(is_open(&vertices, &whole[1..]));
        let mut turned = whole;
        turned[0].reverse();
        assert!(is_open(&vertices, &turned));
    }

    #[test]
    fn counts_separate_bodies_and_not_their_cavities() {
        let outer = ([0.0; 3], [20.0; 3], false);
        let cavity = ([5.0; 3], [15.0; 3], true);
        let apart = ([40.0, 0.0, 0.0], [50.0, 10.0, 10.0], false);
        let inside_the_cavity = ([8.0; 3], [12.0; 3], false);
        assert_eq!(bodies(&[outer]), 1);
        assert_eq!(bodies(&[outer, apart]), 2);
        assert_eq!(bodies(&[outer, cavity]), 1);
        assert_eq!(bodies(&[outer, cavity, inside_the_cavity, apart]), 3);
    }

    #[test]
    fn a_body_turned_inside_out_is_still_a_body() {
        let inverted = ([0.0; 3], [20.0; 3], true);
        let apart = ([40.0, 0.0, 0.0], [50.0, 10.0, 10.0], false);
        assert_eq!(bodies(&[inverted]), 1);
        assert_eq!(bodies(&[inverted, apart]), 2);
    }

    #[test]
    fn welds_faces_that_repeat_their_vertices() {
        let mut mesh = Default::default();
        push_box(&mut mesh, [0.0; 3], [20.0; 3], false);
        push_box(&mut mesh, [30.0; 3], [50.0; 3], false);
        let vertices: Vec<[f64; 3]> = mesh.1.iter().flatten().map(|&at| mesh.0[at]).collect();
        let triangles: Vec<[usize; 3]> = (0..mesh.1.len())
            .map(|at| [at * 3, at * 3 + 1, at * 3 + 2])
            .collect();
        assert_eq!(count_bodies(&vertices, &triangles, 1.0), 2);
    }

    #[test]
    fn welding_measures_in_millimeters_whatever_the_unit() {
        let mut mesh = Default::default();
        push_box(&mut mesh, [0.0; 3], [0.01; 3], false);
        push_box(&mut mesh, [0.0102, 0.0, 0.0], [0.02, 0.01, 0.01], false);
        assert_eq!(
            count_bodies(&mesh.0, &mesh.1, 1000.0),
            2,
            "metros: separados 0,2 mm"
        );
        assert_eq!(
            count_bodies(&mesh.0, &mesh.1, 0.001),
            0,
            "micras: motas sin volumen"
        );
    }
}
