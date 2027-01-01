//! Lo que se ve en cada sección, hecho de cuerpos como los de una pieza: mismas medidas, misma
//! cámara y misma luz.

use std::f32::consts::TAU;

use crate::model::{Body, Model};
use crate::scene::PLATE_MM;

pub const LAYER_SIDE: f32 = 150.0;
pub const LAYER_HIGH: f32 = 20.0;
const MIDDLE: f32 = PLATE_MM / 2.0;

/// Con qué color de la lista va cada cuerpo.
#[derive(Clone, Copy)]
pub enum Tone {
    Plastic,
    Darker,
    Frame,
    Metal,
}

/// De las medidas de una forma a su sitio en la placa.
type Place = fn([f32; 3], [f32; 3]) -> [f32; 3];

fn lying([x, y, z]: [f32; 3], at: [f32; 3]) -> [f32; 3] {
    [at[0] + x, at[1] + y, at[2] + z]
}

/// De canto, con la cara hacia delante.
fn facing([x, y, z]: [f32; 3], at: [f32; 3]) -> [f32; 3] {
    [at[0] + x, at[1] - z, at[2] + y]
}

/// De canto, con la cara hacia la derecha.
fn sideways([x, y, z]: [f32; 3], at: [f32; 3]) -> [f32; 3] {
    [at[0] + z, at[1] + x, at[2] + y]
}

#[derive(Default)]
struct Solid {
    bodies: Vec<Body>,
}

impl Solid {
    fn add(&mut self, tone: Tone, triangles: Vec<[[f32; 3]; 3]>) {
        self.bodies.push(Body {
            triangles,
            filament: tone as usize,
        });
    }

    fn block(&mut self, tone: Tone, low: [f32; 3], high: [f32; 3]) {
        let outline = [
            [low[0], low[1]],
            [high[0], low[1]],
            [high[0], high[1]],
            [low[0], high[1]],
        ];
        self.add(
            tone,
            prism(&outline, &outline, [low[2], high[2]], lying, [0.0; 3]),
        );
    }

    fn model(self, shadow: bool) -> Model {
        Model {
            bodies: self.bodies,
            shadow,
        }
    }
}

fn circle(radius: f32, sides: usize) -> Vec<[f32; 2]> {
    (0..sides)
        .map(|side| {
            let (y, x) = (side as f32 / sides as f32 * TAU).sin_cos();
            [x * radius, y * radius]
        })
        .collect()
}

/// Un contorno convexo, de una altura a otra. `top` puede ser menor que `bottom`.
fn prism(
    bottom: &[[f32; 2]],
    top: &[[f32; 2]],
    [low, high]: [f32; 2],
    place: Place,
    at: [f32; 3],
) -> Vec<[[f32; 3]; 3]> {
    let down = |corner: usize| {
        let [x, y] = bottom[corner % bottom.len()];
        place([x, y, low], at)
    };
    let up = |corner: usize| {
        let [x, y] = top[corner % top.len()];
        place([x, y, high], at)
    };
    let sides = (0..bottom.len()).flat_map(|side| {
        [
            [down(side), down(side + 1), up(side)],
            [down(side + 1), up(side + 1), up(side)],
        ]
    });
    let ends = (1..bottom.len() - 1).flat_map(|side| {
        [
            [down(0), down(side + 1), down(side)],
            [up(0), up(side), up(side + 1)],
        ]
    });
    sides.chain(ends).collect()
}

/// Un cilindro con un agujero en medio.
fn ring(
    [outer, inner]: [f32; 2],
    sides: usize,
    [low, high]: [f32; 2],
    place: Place,
    at: [f32; 3],
) -> Vec<[[f32; 3]; 3]> {
    let (around, hole) = (circle(outer, sides), circle(inner, sides));
    let corner = |of: &[[f32; 2]], side: usize, z: f32| {
        let [x, y] = of[side % sides];
        place([x, y, z], at)
    };
    (0..sides)
        .flat_map(|side| {
            let [a, b] = [side, side + 1].map(|side| corner(&around, side, low));
            let [c, d] = [side, side + 1].map(|side| corner(&around, side, high));
            let [e, f] = [side, side + 1].map(|side| corner(&hole, side, low));
            let [g, h] = [side, side + 1].map(|side| corner(&hole, side, high));
            [
                [a, b, c],
                [b, d, c],
                [e, g, f],
                [f, g, h],
                [c, d, g],
                [d, h, g],
                [a, e, b],
                [b, e, f],
            ]
        })
        .collect()
}

/// `wound` es hasta dónde llega el plástico, de 0, vacía, a 1.
fn spool(solid: &mut Solid, radius: f32, wide: f32, wound: f32, place: Place, at: [f32; 3]) {
    const SIDES: usize = 48;
    let hole = radius * 0.3;
    let edge = wide * 0.1;
    let put = |solid: &mut Solid, tone, outer, from_to| {
        solid.add(tone, ring([outer, hole], SIDES, from_to, place, at));
    };
    put(solid, Tone::Frame, radius, [0.0, edge]);
    if wound > 0.0 {
        let outer = hole + (radius - hole) * wound;
        put(solid, Tone::Plastic, outer, [edge, wide - edge]);
    } else {
        put(solid, Tone::Frame, hole * 1.35, [edge, wide - edge]);
    }
    // Los brazos del lado que se ve: por sus huecos asoma el plástico.
    put(solid, Tone::Frame, hole * 1.5, [wide - edge, wide]);
    solid.add(
        Tone::Frame,
        ring(
            [radius, radius * 0.88],
            SIDES,
            [wide - edge, wide],
            place,
            at,
        ),
    );
    for arm in 0..3 {
        let turn = |[x, y]: [f32; 2]| {
            let (sin, cos) = (arm as f32 / 3.0 * TAU + TAU / 4.0).sin_cos();
            [x * cos - y * sin, x * sin + y * cos]
        };
        let (from, to, half) = (hole * 1.3, radius * 0.93, radius * 0.07);
        let bar = [[from, -half], [to, -half], [to, half], [from, half]].map(turn);
        solid.add(
            Tone::Frame,
            prism(&bar, &bar, [wide - edge, wide], place, at),
        );
    }
}

/// Un cilindro metido justo en el agujero de otro cuerpo.
#[cfg(test)]
pub fn inlaid() -> Model {
    let mut solid = Solid::default();
    let (at, high) = ([MIDDLE, MIDDLE, 0.0], [0.0, 10.0]);
    solid.add(Tone::Plastic, ring([20.0, 12.0], 48, high, lying, at));
    solid.add(
        Tone::Darker,
        prism(&circle(12.0, 48), &circle(12.0, 48), high, lying, at),
    );
    solid.model(false)
}

/// Una bobina de pie, de frente.
pub fn standing_spool(full: bool) -> Model {
    let mut solid = Solid::default();
    let wound = if full { 0.82 } else { 0.0 };
    spool(
        &mut solid,
        40.0,
        24.0,
        wound,
        facing,
        [MIDDLE, MIDDLE, 40.0],
    );
    solid.model(false)
}

/// Cuánto mide cada tramo de lo que se imprime en «Conexiones»: uno por app conectada.
const BAND: f32 = 20.0;

/// Por dónde entra el filamento al cabezal.
pub fn head_inlet(connected: usize, strand: usize) -> [f32; 3] {
    let top = head_bottom(connected) + 54.0;
    [MIDDLE + (strand as f32 - 1.0) * 13.0, MIDDLE, top]
}

fn head_bottom(connected: usize) -> f32 {
    if connected == 0 {
        60.0
    } else {
        connected as f32 * BAND + 0.5
    }
}

/// El cabezal sobre lo que lleva impreso.
pub fn printing(connected: usize) -> Model {
    let mut solid = Solid::default();
    for band in 0..connected {
        let low = band as f32 * BAND;
        let tone = if band % 2 == 0 {
            Tone::Plastic
        } else {
            Tone::Darker
        };
        let at = [MIDDLE, MIDDLE, 0.0];
        solid.add(tone, ring([46.0, 24.0], 6, [low, low + BAND], lying, at));
    }
    // La punta toca el borde de la tuerca que mira hacia la cámara.
    let z = head_bottom(connected);
    let at = [MIDDLE, MIDDLE, z];
    solid.add(
        Tone::Metal,
        prism(&circle(2.0, 20), &circle(9.0, 20), [0.0, 9.0], lying, at),
    );
    solid.block(
        Tone::Metal,
        [MIDDLE - 13.0, MIDDLE - 11.0, z + 9.0],
        [MIDDLE + 13.0, MIDDLE + 11.0, z + 19.0],
    );
    solid.block(
        Tone::Frame,
        [MIDDLE - 25.0, MIDDLE - 19.0, z + 19.0],
        [MIDDLE + 25.0, MIDDLE + 19.0, z + 54.0],
    );
    // La tapa de delante, con su ventilador.
    solid.block(
        Tone::Metal,
        [MIDDLE - 21.0, MIDDLE - 23.0, z + 15.0],
        [MIDDLE + 21.0, MIDDLE - 19.0, z + 50.0],
    );
    let face = [MIDDLE, MIDDLE - 23.0, z + 32.5];
    for [outer, inner] in [[14.5, 12.0], [5.0, 1.0]] {
        solid.add(
            Tone::Frame,
            ring([outer, inner], 32, [0.0, 1.5], facing, face),
        );
    }
    for blade in 0..5 {
        let turn = |[x, y]: [f32; 2]| {
            let (sin, cos) = (blade as f32 / 5.0 * TAU).sin_cos();
            [x * cos - y * sin, x * sin + y * cos]
        };
        let shape = [[4.0, -2.0], [11.0, -4.0], [11.5, 1.0], [4.0, 2.0]].map(turn);
        solid.add(Tone::Frame, prism(&shape, &shape, [0.0, 1.0], facing, face));
    }
    for strand in 0..3 {
        let [x, y, top] = head_inlet(connected, strand);
        solid.add(
            Tone::Metal,
            ring([5.0, 2.6], 20, [0.0, 5.0], lying, [x, y, top]),
        );
    }
    solid.model(true)
}

/// Las tres capas de «Estado», de arriba abajo: el motor de diseño, Bambu Studio y el disco.
pub fn layer(which: usize) -> Model {
    let mut solid = Solid::default();
    let half = LAYER_SIDE / 2.0;
    let low = [MIDDLE - half, MIDDLE - half];
    let high = [MIDDLE + half, MIDDLE + half];
    let slab = |solid: &mut Solid, tone, inset: f32, from: f32, to: f32| {
        solid.block(
            tone,
            [low[0] + inset, low[1] + inset, from],
            [high[0] - inset, high[1] - inset, to],
        );
    };
    match which {
        0 => {
            slab(&mut solid, Tone::Plastic, 0.0, 0.0, LAYER_HIGH);
            let top = [LAYER_HIGH, LAYER_HIGH + 26.0];
            let round = circle(21.0, 48);
            solid.add(
                Tone::Darker,
                prism(
                    &round,
                    &round,
                    top,
                    lying,
                    [MIDDLE + 34.0, MIDDLE + 30.0, 0.0],
                ),
            );
            solid.block(
                Tone::Darker,
                [MIDDLE - 52.0, MIDDLE - 46.0, top[0]],
                [MIDDLE - 12.0, MIDDLE - 6.0, top[1]],
            );
        }
        // Laminada: se le ven las capas de canto.
        1 => {
            for cut in 0..5 {
                let (from, inset) = (cut as f32 * 4.0, if cut % 2 == 0 { 0.0 } else { 1.6 });
                slab(&mut solid, Tone::Darker, inset, from, from + 4.0);
            }
        }
        _ => slab(&mut solid, Tone::Frame, 0.0, 0.0, LAYER_HIGH),
    }
    solid.model(which == 2)
}

/// Los AMS que hacen falta para `loaded` bobinas, con sus cuatro espacios.
pub fn ams(loaded: usize) -> Model {
    const APART: f32 = 31.0;
    const LONG: f32 = 4.0 * APART + 10.0;
    const DEEP: f32 = 72.0;
    let units = loaded.div_ceil(4).max(1);
    let columns = if units > 2 { 2 } else { 1 };
    let mut solid = Solid::default();
    for unit in 0..units {
        let x = (unit % columns) as f32 * (LONG + 16.0);
        let y = (unit / columns) as f32 * -(DEEP + 22.0);
        let wall = |solid: &mut Solid, tone, low: [f32; 3], high: [f32; 3]| {
            solid.block(
                tone,
                [x + low[0], y + low[1], low[2]],
                [x + high[0], y + high[1], high[2]],
            );
        };
        wall(&mut solid, Tone::Frame, [0.0, 0.0, 0.0], [LONG, DEEP, 10.0]);
        wall(
            &mut solid,
            Tone::Frame,
            [0.0, DEEP - 5.0, 10.0],
            [LONG, DEEP, 30.0],
        );
        wall(&mut solid, Tone::Frame, [0.0, 0.0, 10.0], [LONG, 5.0, 24.0]);
        for side in [0.0, LONG - 5.0] {
            wall(
                &mut solid,
                Tone::Frame,
                [side, 5.0, 10.0],
                [side + 5.0, DEEP - 5.0, 24.0],
            );
        }
        for slot in 0..4 {
            let at = [x + 9.0 + slot as f32 * APART, y + DEEP / 2.0, 41.0];
            if unit * 4 + slot < loaded {
                spool(&mut solid, 30.0, 22.0, 0.84, sideways, at);
            } else {
                // El eje vacío, para que se vea que ahí cabe otra.
                solid.add(
                    Tone::Metal,
                    ring([7.0, 4.0], 24, [0.0, 22.0], sideways, [at[0], at[1], 20.0]),
                );
            }
        }
    }
    solid.model(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un cuerpo cerrado y con las caras hacia fuera tiene el volumen que le toca, y positivo.
    fn volume(triangles: &[[[f32; 3]; 3]]) -> f32 {
        let of = |[a, b, c]: &[[f32; 3]; 3]| {
            a[0] * (b[1] * c[2] - b[2] * c[1])
                + a[1] * (b[2] * c[0] - b[0] * c[2])
                + a[2] * (b[0] * c[1] - b[1] * c[0])
        };
        triangles.iter().map(of).sum::<f32>() / 6.0
    }

    #[test]
    fn every_shape_looks_outwards_however_it_is_placed() {
        let square = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0]];
        for place in [lying as Place, facing, sideways] {
            let at = [3.0, 4.0, 5.0];
            assert!((volume(&prism(&square, &square, [0.0, 2.0], place, at)) - 8.0).abs() < 0.01);
            let pipe = volume(&ring([2.0, 1.0], 96, [0.0, 2.0], place, at));
            assert!((pipe - 3.0 * TAU).abs() < 0.1, "{pipe}");
        }
    }

    #[test]
    fn every_body_of_every_section_is_closed() {
        let models = [standing_spool(true), standing_spool(false)]
            .into_iter()
            .chain((0..4).map(printing))
            .chain((0..3).map(layer))
            .chain((1..=20).map(ams));
        for body in models.flat_map(|model| model.bodies) {
            assert!(volume(&body.triangles) > 0.0);
        }
    }

    #[test]
    fn there_is_a_spool_for_each_filament() {
        let plastics = |model: Model| {
            let bodies = model.bodies.iter();
            bodies
                .filter(|body| body.filament == Tone::Plastic as usize)
                .count()
        };
        for loaded in 1..=20 {
            assert_eq!(plastics(ams(loaded)), loaded);
        }
    }
}
