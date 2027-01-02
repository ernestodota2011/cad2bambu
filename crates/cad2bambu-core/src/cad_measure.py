"""Mide en la geometría exacta los agujeros y las espigas de una pieza: redondos, hexagonales,
rectangulares, con forma de ranura o de D. cad2bambu lo ejecuta con `cad run`.

Uso: cad_measure.py <pieza.xbf> <salida.json>
"""

import json
import math
import sys
from functools import cached_property

import build123d as bd
from cad import xbf
from OCP.BRepAdaptor import BRepAdaptor_Curve, BRepAdaptor_Surface
from OCP.BRepClass3d import BRepClass3d_SolidClassifier
from OCP.GeomAbs import GeomAbs_Circle, GeomAbs_Cylinder, GeomAbs_Line, GeomAbs_Plane
from OCP.gp import gp_Pnt
from OCP.TopAbs import TopAbs_IN, TopAbs_REVERSED

SAME = 1e-3
PARALLEL = 1e-5
# Con menos vuelta es una esquina redondeada, no un agujero.
ROUND_DEGREES = 250.0
# Una malla con curvas por todas partes tiene miles de caras planas, y no se busca en ellas.
MOST_PLANES = 1500
# Desde cuántos lados un polígono es un redondo de una malla, y cuánto se apartan sus puntos del círculo.
FACETS = 12
MESH_SLACK = 0.01
# Distancia a la que se mira si hay material justo después de cada extremo de un agujero.
BEYOND = 0.02


def dot(a, b):
    return sum(x * y for x, y in zip(a, b))


def along(point, direction, distance):
    return [p + d * distance for p, d in zip(point, direction)]


def unit(vector):
    size = math.sqrt(dot(vector, vector))
    return [value / size for value in vector]


def cross(a, b):
    return [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]


def xyz(value):
    return [value.X(), value.Y(), value.Z()]


def upright(axis):
    """Sentido único para un eje y su opuesto."""
    lead = next(value for value in reversed(axis) if abs(value) > PARALLEL)
    return [-value for value in axis] if lead < 0 else list(axis)


class Wall:
    def __init__(self, face):
        self.shape = face
        surface = BRepAdaptor_Surface(face.wrapped)
        self.kind = surface.GetType()
        flipped = face.wrapped.Orientation() == TopAbs_REVERSED
        if self.kind == GeomAbs_Plane:
            plane = surface.Plane()
            normal = xyz(plane.Axis().Direction())
            # Una base zurda invierte la normal que da la superficie.
            outward = plane.Position().Direct() != flipped
            self.normal = normal if outward else [-value for value in normal]
            self.offset = dot(self.normal, xyz(plane.Location()))
        elif self.kind == GeomAbs_Cylinder:
            cylinder = surface.Cylinder()
            self.axis = upright(xyz(cylinder.Axis().Direction()))
            place = xyz(cylinder.Location())
            self.center = along(place, self.axis, -dot(place, self.axis))
            self.radius = cylinder.Radius()
            self.is_hole = cylinder.Position().Direct() == flipped

    @cached_property
    def edges(self):
        return [(edge, BRepAdaptor_Curve(edge.wrapped)) for edge in self.shape.edges()]

    @cached_property
    def points(self):
        points = [list(vertex) for vertex in self.shape.vertices()]
        # El borde de un agujero en una cara curva sube y baja entre sus vértices.
        for _, curve in self.edges:
            if curve.GetType() not in (GeomAbs_Line, GeomAbs_Circle):
                first, last = curve.FirstParameter(), curve.LastParameter()
                points += [xyz(curve.Value(first + (last - first) * step / 16)) for step in range(17)]
        return points

    def span(self, axis):
        heights = [dot(point, axis) for point in self.points]
        return min(heights), max(heights)


def feature(shape, is_hole, axis, center, span, reach, **sizes):
    """`reach` son puntos de dentro del contorno, cerca de su pared, vistos desde el centro."""
    return {"shape": shape, "hole": is_hole, "axis": axis,
            "center": along(center, axis, (span[0] + span[1]) / 2 - dot(center, axis)),
            "depth_mm": span[1] - span[0], "reach": reach, **sizes}


def sideways(axis, direction, half_length, half_width):
    other = cross(axis, direction)
    return [[value * size for value in way] for way, half in ((direction, half_length), (other, half_width))
            for size in (0.9 * half, -0.9 * half)]


def round_walls(walls):
    """Los tramos de una misma pared redonda llegan en caras sueltas."""
    groups = []
    for wall in walls:
        for group in groups:
            first = group[0]
            if (wall.is_hole == first.is_hole and abs(wall.radius - first.radius) < SAME
                    and abs(dot(wall.axis, first.axis)) > 1 - PARALLEL
                    and math.dist(wall.center, first.center) < SAME):
                group.append(wall)
                break
        else:
            groups.append([wall])
    for group in groups:
        first = group[0]
        stretches = []
        for wall in sorted(group, key=lambda wall: wall.span(first.axis)):
            low, high = wall.span(first.axis)
            if stretches and low < stretches[-1][1] + SAME:
                stretches[-1][1] = max(high, stretches[-1][1])
                stretches[-1][2] += wall.shape.area
            else:
                stretches.append([low, high, wall.shape.area])
        for low, high, area in stretches:
            if high - low > SAME and math.degrees(area / (first.radius * (high - low))) >= ROUND_DEGREES:
                aside = unit(cross(first.axis, [0, 0, 1] if abs(first.axis[2]) < 0.9 else [0, 1, 0]))
                yield feature("round", first.is_hole, first.axis, first.center, (low, high),
                              sideways(first.axis, aside, first.radius, first.radius),
                              diameter_mm=2 * first.radius)


def rings(walls):
    """Paredes que dan la vuelta completa a un eje, unidas por aristas paralelas a él."""
    sides = {}
    for index, wall in enumerate(walls):
        for edge, curve in wall.edges:
            if curve.GetType() == GeomAbs_Line:
                sides.setdefault(edge, (upright(xyz(curve.Line().Direction())), []))[1].append(index)
    by_axis = {}
    for axis, pair in sides.values():
        if len(pair) == 2 and pair[0] != pair[1]:
            key = tuple(round(value, 4) + 0.0 for value in axis)
            by_axis.setdefault(key, (axis, {}))
            neighbors = by_axis[key][1]
            neighbors.setdefault(pair[0], []).append(pair[1])
            neighbors.setdefault(pair[1], []).append(pair[0])
    for axis, neighbors in by_axis.values():
        seen = set()
        for start in neighbors:
            if start in seen:
                continue
            ring, pending = [], [start]
            while pending:
                index = pending.pop()
                if index not in seen:
                    seen.add(index)
                    ring.append(index)
                    pending.extend(neighbors[index])
            if all(len(neighbors[index]) == 2 for index in ring):
                yield axis, [walls[index] for index in ring]


def classify(axis, ring):
    flats = [wall for wall in ring if wall.kind == GeomAbs_Plane]
    curves = [wall for wall in ring if wall.kind == GeomAbs_Cylinder]
    spans = [wall.span(axis) for wall in ring]
    span = max(low for low, _ in spans), min(high for _, high in spans)
    if not flats or span[1] - span[0] < SAME:
        return None
    # En una D todos los vértices están en la cara plana: el centro de la curva da un punto de dentro.
    points = [point for wall in ring for point in wall.points] + [
        along(wall.center, axis, span[0] - dot(wall.center, axis)) for wall in curves]
    middle = [sum(values) / len(points) for values in zip(*points)]
    sides = []
    for wall in flats:
        if not any(dot(wall.normal, other.normal) > 1 - PARALLEL for other in sides):
            sides.append(wall)
    if len(sides) > 6:
        return None
    # La normal de un hueco mira hacia su interior.
    facing = [dot(wall.normal, middle) - wall.offset for wall in sides]
    if not (all(value > 0 for value in facing) or all(value < 0 for value in facing)):
        return None
    is_hole = facing[0] > 0

    def opposite(wall):
        return next((other for other in sides if dot(wall.normal, other.normal) < PARALLEL - 1), None)

    opposites = [opposite(wall) for wall in sides]
    widths = [None if other is None else abs(wall.offset + other.offset) for wall, other in zip(sides, opposites)]
    first = sides[0]

    def centered(one, other):
        """Centro entre dos parejas de paredes enfrentadas, aunque no sean perpendiculares."""
        center = along(middle, one.normal, (one.offset - opposite(one).offset) / 2 - dot(middle, one.normal))
        slide = cross(axis, one.normal)
        missing = (other.offset - opposite(other).offset) / 2 - dot(center, other.normal)
        return along(center, slide, missing / dot(slide, other.normal))

    if len(sides) == 4 and None not in widths:
        second = next((wall for wall in sides if abs(dot(wall.normal, first.normal)) < PARALLEL), None)
        if second is not None:
            pairs = [(widths[0], first.normal), (widths[sides.index(second)], second.normal)]
            (short, _), (long, direction) = sorted(pairs, key=lambda pair: pair[0])
            return feature("rectangle", is_hole, axis, centered(first, second), span,
                           sideways(axis, direction, long / 2, short / 2),
                           width_mm=short, length_mm=long, direction=direction)
    if len(sides) == 6 and None not in widths and max(widths) - min(widths) < SAME:
        turns = [abs(dot(first.normal, wall.normal)) for wall in sides]
        if all(min(abs(turn - 0.5), abs(turn - 1)) < 1e-4 for turn in turns):
            second = next(wall for wall, turn in zip(sides, turns) if turn < 0.9)
            return feature("hexagon", is_hole, axis, centered(first, second), span,
                           sideways(axis, first.normal, widths[0] / 2, widths[0] / 2),
                           width_mm=widths[0], direction=first.normal)
    if len({round(wall.radius, 3) for wall in curves}) != 1:
        return None
    radius = curves[0].radius
    if len(sides) == 2 and widths[0] is not None and abs(widths[0] - 2 * radius) < SAME:
        ends = []
        for wall in curves:
            if all(math.dist(wall.center, end) > SAME for end in ends):
                ends.append(wall.center)
        if len(ends) == 2:
            length = math.dist(*ends) + 2 * radius
            direction = unit([a - b for a, b in zip(*ends)])
            return feature("slot", is_hole, axis, [(a + b) / 2 for a, b in zip(*ends)], span,
                           sideways(axis, direction, length / 2, radius),
                           width_mm=2 * radius, length_mm=length, direction=direction)
    if len(sides) == 1:
        center = curves[0].center
        flat = abs(dot(first.normal, center) - first.offset)
        return feature("d", is_hole, axis, center, span, sideways(axis, first.normal, flat, flat),
                       diameter_mm=2 * radius, width_mm=radius + flat, direction=first.normal)
    return None


def faceted_round(axis, ring):
    """Un redondo de una malla: caras planas con todos sus bordes en un círculo."""
    spans = [wall.span(axis) for wall in ring]
    span = max(low for low, _ in spans), min(high for _, high in spans)
    if len(ring) < FACETS or any(wall.kind != GeomAbs_Plane for wall in ring) or span[1] - span[0] < SAME:
        return None
    points = [point for wall in ring for point in wall.points]
    flat = [along(point, axis, -dot(point, axis)) for point in points]
    low, high = ([pick(values) for values in zip(*flat)] for pick in (min, max))
    center = [(a + b) / 2 for a, b in zip(low, high)]
    # El centro de la caja se aparta si el círculo no tiene un punto en cada extremo.
    for _ in range(50):
        radii = [math.dist(point, center) for point in flat]
        mean = sum(radii) / len(radii)
        pull = [sum((point[i] - center[i]) * (1 - mean / radius) for point, radius in zip(flat, radii)) / len(flat)
                for i in range(3)]
        center = along(center, pull, 2.0)
    radius = sum(radii) / len(radii)
    if max(abs(value - radius) for value in radii) > MESH_SLACK:
        return None
    facing = [dot(wall.normal, center) - wall.offset for wall in ring]
    if not (all(value > 0 for value in facing) or all(value < 0 for value in facing)):
        return None
    aside = unit(along(flat[0], center, -1.0))
    return feature("round", facing[0] > 0, axis, center, span, sideways(axis, aside, radius, radius),
                   diameter_mm=2 * radius)


def features_of(solid):
    walls = [Wall(face) for face in solid.faces()]
    flats = [wall for wall in walls if wall.kind == GeomAbs_Plane]
    curves = [wall for wall in walls if wall.kind == GeomAbs_Cylinder]
    found = []
    if len(flats) <= MOST_PLANES:
        around = [(axis, ring, faceted_round(axis, ring)) for axis, ring in rings(flats + curves)]
        found = [item for _, _, item in around if item]
        # Dos caras opuestas de un redondo de malla parecen los lados de un rectángulo.
        facets = {id(wall) for _, ring, item in around if item for wall in ring}
        others = [(axis, ring) for axis, ring, item in around if not item and not any(id(wall) in facets for wall in ring)]
        found += [item for item in (classify(*ring) for ring in others) if item]
    with_flat = [item["center"] for item in found if item["shape"] == "d"]
    found += [item for item in round_walls(curves)
              if all(math.dist(item["center"], center) > SAME for center in with_flat)]
    return found


class Body:
    def __init__(self, solid):
        box = solid.bounding_box()
        self.low, self.high = list(box.min), list(box.max)
        self.inside = BRepClass3d_SolidClassifier(solid.wrapped)

    def holds(self, point):
        if not all(low <= value <= high for low, value, high in zip(self.low, point, self.high)):
            return False
        self.inside.Perform(gp_Pnt(*point), SAME / 10)
        return self.inside.State() == TopAbs_IN


def is_covered(item, height, bodies):
    """Si hay material en la mayor parte del contorno, a esa altura desde el centro."""
    place = along(item["center"], item["axis"], height)
    covered = [any(body.holds([a + b for a, b in zip(place, aside)]) for body in bodies)
               for aside in item["reach"]]
    return sum(covered) >= len(covered) / 2


def open_ends(item, bodies):
    """Si cada extremo, el de abajo del eje y el de arriba, queda sin nada que lo tape."""
    beyond = item["depth_mm"] / 2 + BEYOND
    return [not is_covered(item, side * beyond, bodies) for side in (-1, 1)]


def rounded(value):
    if isinstance(value, float):
        return round(value, 4) + 0.0
    if isinstance(value, list):
        return [rounded(item) for item in value]
    return value


def main(source, target):
    solids = xbf.read(source).solids()
    bodies = [Body(solid) for solid in solids]
    found = []
    for solid, body in zip(solids, bodies):
        for item in features_of(solid):
            item["through"] = all(open_ends(item, [body]))
            item["open"] = open_ends(item, bodies)
            # También estorba lo que solo ocupa un trozo del fondo o de la boca.
            item["filled"] = item["hole"] and any(
                is_covered(item, share * item["depth_mm"], bodies) for share in (-0.4, 0, 0.4))
            del item["reach"]
            found.append({key: rounded(value) for key, value in item.items()})
    with open(target, "w", encoding="ascii") as out:
        json.dump({"features": found}, out)


if __name__ == "__main__":
    main(*sys.argv[1:3])
