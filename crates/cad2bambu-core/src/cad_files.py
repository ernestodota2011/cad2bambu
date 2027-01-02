"""Abre los archivos de la persona: un logo o un dibujo sale en piezas, una por color, y una pieza que ya
existe sale como sólido. cad2bambu lo deja donde Python busca sus módulos, así que un script lo usa con
`from cad2bambu import logo, load_part`.

Uso para revisar un logo antes de modelar: cad2bambu.py <pedido.json> <salida.json>
"""

import functools
import json
import os
import re
import sys
import zipfile
from xml.etree import ElementTree

import numpy as np

# Dos líneas de la boquilla de 0.4 mm: más fino no sale o sale roto.
DETAIL_MM = 0.8
STEP_MM = 0.05
# En pasos de la rejilla: lo que se promedia a lo largo de un borde y lo que se puede apartar al quitar puntos.
SMOOTH_STEPS = 3
SMOOTH_SLACK = 0.25
MOST_STEPS = 1600
# Con más píxeles que estos por lado, el archivo se reduce al abrirlo.
MOST_PIXELS = 4096
MOST_COLORS = 8
# Un trozo fino que se pierde se cuenta desde aquí; menos es solo la punta redondeada de una esquina.
NOTICED_MM2 = 0.5
# Diferencia de color, en Lab, por debajo de la cual dos tonos son el mismo.
SAME_TONE = 18.0
# Dos puntos de una malla más cerca que esto son el mismo.
WELD_MM = 1e-4
MOST_TRIANGLES = 60_000
UNITS_MM = {"mm": 1.0, "cm": 10.0, "m": 1000.0, "in": 25.4}


def _lab(rgb):
    value = np.asarray(rgb, float) / 255
    value = np.where(value > 0.04045, ((value + 0.055) / 1.055) ** 2.4, value / 12.92)
    xyz = value @ np.array([[0.4124, 0.2126, 0.0193], [0.3576, 0.7152, 0.1192], [0.1805, 0.0722, 0.9505]])
    xyz = xyz / [0.9505, 1.0, 1.089]
    xyz = np.where(xyz > 0.008856, np.cbrt(xyz), 7.787 * xyz + 16 / 116)
    x, y, z = xyz[..., 0], xyz[..., 1], xyz[..., 2]
    return np.stack([116 * y - 16, 500 * (x - y), 200 * (y - z)], axis=-1)


class CannotUse(ValueError):
    """Un archivo del que no sale nada. `reason` es lo que cad2bambu traduce."""

    def __init__(self, reason, message):
        super().__init__(message)
        self.reason = reason


def announced(function):
    """Anota el motivo junto a lo que anota la vigilancia: así la persona lo lee en su idioma y no en un error
    de Python. No usa `sitecustomize`, que en el trabajador de `cad` ya no está entre los módulos."""
    @functools.wraps(function)
    def run(path, *args, **options):
        path = os.fspath(path)
        try:
            return function(path, *args, **options)
        except CannotUse as error:
            log = os.path.join(os.path.dirname(os.path.abspath(__file__)), f"{os.getpid()}.files.jsonl")
            with open(log, "a", encoding="ascii") as target:
                target.write(json.dumps({"event": "unusable", "reason": error.reason, "file": path}) + "\n")
            raise
    return run


def _hex(rgb):
    return "#%02X%02X%02X" % tuple(int(round(value)) for value in rgb)


def _rgb(color):
    text = str(color).lstrip("#")
    if len(text) != 6 or set(text.upper()) - set("0123456789ABCDEF"):
        raise ValueError(f"{color!r} is not a #RRGGBB color")
    return [int(text[at:at + 2], 16) for at in (0, 2, 4)]


def _picture(path):
    """La imagen y el color de su fondo, si las cuatro esquinas lo comparten."""
    from PIL import Image, ImageOps

    try:
        with Image.open(path) as image:
            image = ImageOps.exif_transpose(image).convert("RGBA")
    except FileNotFoundError:
        raise
    except (OSError, ValueError, SyntaxError, Image.DecompressionBombError) as error:
        raise CannotUse("logo_unreadable", f"{path} is not an image that can be read: {error}") from error
    if max(image.size) > MOST_PIXELS:
        image = image.reduce(-(-max(image.size) // MOST_PIXELS))
    pixels = np.asarray(image)
    if (pixels[..., 3] > 250).all():
        corners = pixels[[0, 0, -1, -1], [0, -1, 0, -1], :3]
        apart = np.linalg.norm(_lab(corners) - _lab(corners[0]), axis=-1)
        if apart.max() < SAME_TONE:
            return image, np.median(corners, axis=0)
    return image, None


def _from_picture(path, width, keep_background, about):
    from PIL import Image

    image, background = _picture(path)
    pixels = np.asarray(image).astype(np.float32)
    solid = pixels[..., 3] >= 128
    if background is not None and not keep_background:
        solid &= np.linalg.norm(_lab(pixels[..., :3]) - _lab(background), axis=-1) >= SAME_TONE
    if not solid.any():
        raise CannotUse("logo_empty", f"{path} has nothing to print: it is empty or of a single color")
    rows, columns = np.flatnonzero(solid.any(1)), np.flatnonzero(solid.any(0))
    box = columns[0], rows[0], columns[-1] + 1, rows[-1] + 1
    size = _grid(width, (box[2] - box[0]) / (box[3] - box[1]))
    pixels[..., :3] *= pixels[..., 3:] / 255
    layers = [Image.fromarray(pixels[..., at]).resize(size, Image.LANCZOS, box=box) for at in range(4)]
    alpha = np.clip(np.asarray(layers[3]), 1, 255)
    colors = np.stack([np.clip(np.asarray(layer) * 255 / alpha, 0, 255) for layer in layers[:3]], axis=-1)
    about["pixels_per_mm"] = float(box[2] - box[0]) / width
    return colors, alpha >= 128, None if keep_background else background


def _grid(width, aspect):
    longest = max(width, width / aspect)
    steps = min(longest / STEP_MM, MOST_STEPS)
    return max(1, round(steps * width / longest)), max(1, round(steps * width / aspect / longest))


def _from_svg(path, width, keep_background, about):
    import shapely
    import svgelements as svg
    from PIL import Image, ImageDraw

    shapes, skipped = [], about["skipped"]
    try:
        elements = list(svg.SVG.parse(path, reify=True).elements())
    except FileNotFoundError:
        raise
    except Exception as error:
        raise CannotUse("logo_unreadable", f"{path} is not an SVG that can be read: {error}") from error
    for element in elements:
        values = getattr(element, "values", {})
        if values.get("visibility") == "hidden" or values.get("display") == "none":
            continue
        if isinstance(element, (svg.Text, svg.Image)):
            skipped.add("text" if isinstance(element, svg.Text) else "pictures")
        if not isinstance(element, svg.Shape):
            continue
        rings = []
        for sub in svg.Path(element).as_subpaths():
            points = []
            for segment in svg.Path(sub):
                if isinstance(segment, svg.Move) or segment.end is None:
                    continue
                steps = [1] if isinstance(segment, (svg.Line, svg.Close)) else np.linspace(0, 1, 25)[1:]
                points += [segment.start] if not points else []
                points += [segment.point(float(step)) for step in steps]
            if len(points) > 1:
                rings.append(np.array([[point.x, point.y] for point in points]))
        if not rings:
            continue
        paints = [str(values.get(name) or "") for name in ("fill", "stroke")]
        if any(paint.startswith("url") for paint in paints):
            skipped.add("gradients")
        fill = svg.Color("black") if not paints[0] else element.fill
        if fill is not None and fill.value is not None and fill.alpha >= 128 and not paints[0].startswith("url"):
            shapes.append((rings, values.get("fill-rule") == "evenodd", [fill.red, fill.green, fill.blue]))
        stroke, thickness = element.stroke, element.stroke_width or 0
        if stroke is not None and stroke.value is not None and stroke.alpha >= 128 and thickness > 0:
            lines = shapely.union_all([shapely.LineString(ring).buffer(thickness / 2) for ring in rings])
            outline = [np.array(ring.coords) for part in shapely.get_parts(lines)
                       for ring in (part.exterior, *part.interiors)]
            shapes.append((outline, True, [stroke.red, stroke.green, stroke.blue]))
    if not shapes:
        raise CannotUse("logo_empty", f"{path} has no filled shapes or lines to print")
    points = np.concatenate([ring for rings, _, _ in shapes for ring in rings])
    low, high = points.min(0), points.max(0)
    extent = np.maximum(high - low, 1e-9)
    size = _grid(width, extent[0] / extent[1])
    colors, solid = np.zeros((size[1], size[0], 3)), np.zeros((size[1], size[0]), bool)
    for rings, evenodd, color in shapes:
        turns = np.zeros(solid.shape, np.int16)
        for ring in rings:
            place = (ring - low) / extent * size
            left, top = np.maximum(np.floor(place.min(0)).astype(int), 0)
            right, bottom = np.minimum(np.ceil(place.max(0)).astype(int) + 1, size)
            if right <= left or bottom <= top:
                continue
            mask = Image.new("1", (int(right - left), int(bottom - top)))
            ImageDraw.Draw(mask).polygon([tuple(point) for point in place - [left + 0.5, top + 0.5]], fill=1)
            x, y = place[:, 0], place[:, 1]
            turn = 1 if evenodd or np.sum(x * np.roll(y, -1) - np.roll(x, -1) * y) > 0 else -1
            turns[top:bottom, left:right] += np.asarray(mask) * np.int16(turn)
        inside = turns % 2 != 0 if evenodd else turns != 0
        colors[inside], solid[inside] = color, True
    return colors, solid, None


def _tones(colors, solid):
    """Los colores del dibujo, del que más ocupa al que menos."""
    from PIL import Image

    # El borde entre dos colores es una mezcla de los dos, no otro tono.
    rough = np.ptp(np.stack([np.roll(colors, by, (0, 1)) for by in ((0, 0), (3, 0), (-3, 0), (0, 3), (0, -3))]), axis=0).max(-1)
    even = solid & (rough < 24)
    flat = colors[even if even.sum() * 5 > solid.sum() else solid].astype(np.uint8)
    flat = flat[::max(1, len(flat) // 200_000)]
    table = Image.fromarray(flat[None]).quantize(24, method=Image.Quantize.MEDIANCUT, dither=Image.Dither.NONE)
    index = np.asarray(table)[0]
    counts = np.bincount(index, minlength=24)
    groups = []
    for at in np.argsort(-counts):
        if counts[at] == 0:
            continue
        color = np.median(flat[index == at], axis=0)
        near = next((group for group in groups if np.linalg.norm(_lab(group[0]) - _lab(color)) < SAME_TONE), None)
        if near:
            near[1] += counts[at]
        else:
            groups.append([color, counts[at]])
    groups.sort(key=lambda group: -group[1])
    return [color for color, count in groups if count / len(flat) >= 0.005]


def _without_thin(labels, step):
    """Lo más fino de lo que se puede imprimir pasa a ser de lo que tiene al lado."""
    from scipy import ndimage as nd

    reach = DETAIL_MM / 2 / step
    padded = np.pad(labels, int(reach) + 2)
    kept = np.full(padded.shape, -1, np.int16)
    for label in np.unique(padded):
        mask = padded == label
        core = nd.distance_transform_edt(mask) >= reach
        if core.any():
            # Medio radio más: una esquina viva no es un detalle fino.
            kept[mask & (nd.distance_transform_edt(~core) <= 1.5 * reach)] = label
    nearest = nd.distance_transform_edt(kept < 0, return_distances=False, return_indices=True)
    clean = kept[tuple(nearest)]
    edge = int(reach) + 2
    lost = (kept < 0) & (padded != clean)
    return clean[edge:-edge, edge:-edge], lost[edge:-edge, edge:-edge]


def _without_pinches(labels):
    """Una zona que se toca a sí misma solo por una esquina no forma un sólido: ahí se rellena un paso."""
    from scipy import ndimage as nd

    labels = np.pad(labels, 1)
    while True:
        pieces = np.zeros(labels.shape, np.int32)
        for label in np.unique(labels[labels > 0]):
            found, _ = nd.label(labels == label)
            pieces[found > 0] = found[found > 0] + pieces.max()
        filled = False
        for side in (1, -1):
            at = pieces[:, ::side]
            a, b, c, d = at[:-1, :-1], at[:-1, 1:], at[1:, :-1], at[1:, 1:]
            rows, columns = np.nonzero((a > 0) & (a == d) & (a != b) & (a != c))
            if len(rows):
                flipped = labels[:, ::side]
                flipped[rows, columns + 1] = flipped[rows, columns]
                filled = True
                break
        if not filled:
            return labels[1:-1, 1:-1]


def _smooth(line):
    """Quita los escalones de la rejilla a un borde entre dos cruces, que no se mueven."""
    import shapely
    from scipy import ndimage as nd

    points = shapely.get_coordinates(shapely.segmentize(line, 1))
    reach = 4 * SMOOTH_STEPS
    if shapely.is_closed(line):
        points = nd.gaussian_filter1d(points[:-1], SMOOTH_STEPS, axis=0, mode="wrap")
        points = np.vstack([points, points[:1]])
    elif len(points) > 2:
        before = 2 * points[0] - points[1:reach + 1][::-1]
        after = 2 * points[-1] - points[-reach - 1:-1][::-1]
        whole = nd.gaussian_filter1d(np.vstack([before, points, after]), SMOOTH_STEPS, axis=0)
        points = np.vstack([points[:1], whole[len(before) + 1:len(before) + len(points) - 1], points[-1:]])
    return shapely.simplify(shapely.LineString(points), SMOOTH_SLACK)


def _outlines(labels, count, step):
    """Las piezas de cada zona. Dos zonas que se tocan comparten el mismo borde, punto por punto."""
    import shapely

    areas = []
    for label in range(1, count + 1):
        mask = np.pad(labels == label, ((0, 0), (1, 1))).astype(np.int8)
        rows, starts = np.nonzero(np.diff(mask, axis=1) == 1)
        _, ends = np.nonzero(np.diff(mask, axis=1) == -1)
        areas.append(shapely.union_all(shapely.box(starts, rows, ends, rows + 1)))
    borders = shapely.union_all([area.boundary for area in areas if not area.is_empty])
    arcs = [_smooth(arc) for arc in shapely.get_parts(shapely.line_merge(borders))]
    faces = shapely.get_parts(shapely.polygonize([shapely.union_all(arcs, grid_size=1 / 64)]))
    places = shapely.get_coordinates(shapely.point_on_surface(faces)).astype(int)
    owner = labels[places[:, 1], places[:, 0]]
    height, width = labels.shape
    place = lambda at: np.column_stack([(at[:, 0] - width / 2) * step, (height / 2 - at[:, 1]) * step])
    faces = shapely.transform(faces, place)
    return [[face for face in faces[owner == label] if face.area > DETAIL_MM ** 2]
            for label in range(1, count + 1)]


@announced
def read_logo(path, width, colors=None, keep_background=False):
    """Las zonas de cada color, en mm y centradas en el origen, y lo que conviene saber del archivo."""
    from scipy import ndimage

    if not 0 < width < float("inf"):
        raise ValueError("width must be a positive number of millimetres")
    palette = [_rgb(color) for color in colors or []]
    about = {"skipped": set(), "pixels_per_mm": None}
    read = _from_svg if path.lower().endswith(".svg") else _from_picture
    pixels, solid, background = read(path, width, keep_background, about)
    step = width / solid.shape[1]
    tones = [tone for tone in _tones(pixels, solid)
             if background is None or np.linalg.norm(_lab(tone) - _lab(background)) >= SAME_TONE]
    palette = palette or tones[:MOST_COLORS]
    if not palette:
        raise CannotUse("logo_empty", f"{path} has nothing to print: it is empty or of a single color")
    # El fondo compite como un color más: los restos de él que quedan dentro del dibujo son huecos.
    rivals = palette + ([] if background is None else [background])
    apart = np.stack([np.linalg.norm(_lab(pixels) - _lab(color), axis=-1) for color in rivals])
    labels = np.where(solid, (apart.argmin(0) + 1) % (len(palette) + 1), 0).astype(np.int16)
    clean, lost = _without_thin(labels, step)
    clean = _without_pinches(clean)
    pieces, _ = ndimage.label(lost)
    sizes = np.bincount(pieces.ravel())[1:] * step * step
    return {
        "size_mm": [width, solid.shape[0] * step],
        "background": None if background is None else _hex(background),
        "tones": [_hex(tone) for tone in tones],
        "zones": [(_hex(color), areas) for color, areas in zip(palette, _outlines(clean, len(palette), step))],
        "lost_mm2": float(sizes[sizes >= NOTICED_MM2].sum()),
        "pixels_per_mm": about["pixels_per_mm"],
        "skipped": sorted(about["skipped"]),
    }


def logo(path, width, colors=None, depth=1.0, keep_background=False):
    """{color: part}: one part per color, centered on the origin, from z = 0 to z = depth, with its label and
    color. A color with several loose pieces is one part with several solids."""
    import build123d as bd

    parts = {}
    for color, areas in read_logo(path, width, colors, keep_background)["zones"]:
        if not areas:
            continue
        faces = [bd.Face(bd.Wire.make_polygon(area.exterior.coords[:-1]),
                         [bd.Wire.make_polygon(ring.coords[:-1]) for ring in area.interiors]) for area in areas]
        part = bd.Compound([bd.Solid.extrude(face, bd.Vector(0, 0, depth)) for face in faces])
        part.label, part.color = f"logo {color}", bd.Color(color)
        parts[color] = part
    return parts


def _stl(path):
    with open(path, "rb") as file:
        data = file.read()
    count = int.from_bytes(data[80:84], "little")
    if count and len(data) >= 84 + 50 * count:
        layout = np.dtype([("normal", "<f4", 3), ("corners", "<f4", (3, 3)), ("extra", "<u2")])
        return np.frombuffer(data, layout, count, 84)["corners"].astype(float)
    numbers = re.findall(rb"vertex\s+(\S+)\s+(\S+)\s+(\S+)", data)
    return np.array(numbers, dtype=float).reshape(-1, 3, 3)


def _filaments(package):
    """El color de cada filamento de un proyecto de Bambu Studio, por su número. Lo que no se entiende se queda sin
    color: la pieza se puede abrir igual."""
    try:
        colors = json.loads(package.read("Metadata/project_settings.config"))["filament_colour"]
        return {str(at): color[:7] for at, color in enumerate(colors, 1) if re.match("#[0-9A-Fa-f]{6}", color)}
    except (KeyError, TypeError, ValueError):
        return {}


def _3mf(path):
    """Los triángulos de cada malla de un .3mf en mm, en su sitio, y su color. No cuenta lo que Bambu Studio no
    imprime tal cual: los modificadores, las piezas negativas y los bloqueadores de soporte."""
    import lib3mf

    model = lib3mf.Wrapper().CreateModel()
    model.QueryReader("3mf").ReadFromFile(path)
    with zipfile.ZipFile(path) as package:
        settings = "Metadata/model_settings.config"
        text = package.read(settings) if settings in package.namelist() else b"<config/>"
        filaments = _filaments(package)
    objects = list(ElementTree.fromstring(text).iter("object"))
    printed = {item.get("id"): [part.get("subtype", "normal_part") == "normal_part" for part in item.iter("part")]
               for item in objects}

    def filament(node, inherited=None):
        """El color del filamento que Bambu Studio le pone; una parte sin el suyo usa el de su objeto."""
        number = next((data.get("value") for data in node.findall("metadata") if data.get("key") == "extruder"), None)
        return filaments.get(number, inherited)

    used = {}
    for item in objects:
        own = filament(item)
        used[item.get("id")] = own, [filament(part, own) for part in item.iter("part")]
    found = []

    def drawn(item):
        """El color que el propio 3MF le da a una malla."""
        group, at, has_one = item.GetObjectLevelProperty()
        kind = model.GetPropertyTypeByID(group) if has_one else None
        if kind == lib3mf.PropertyType.BaseMaterial:
            color = model.GetBaseMaterialGroupByID(group).GetDisplayColor(at)
        elif kind == lib3mf.PropertyType.Colors:
            color = model.GetColorGroupByID(group).GetColor(at)
        else:
            return None
        return _hex((color.Red, color.Green, color.Blue))

    def place(points, transform):
        fields = np.array([list(row) for row in transform.Fields])
        return points @ fields[:3] + fields[3]

    def read(item, moves, color=None):
        own, colors = used.get(str(item.GetModelResourceID()), (None, []))
        color = color or own
        if item.IsMeshObject():
            points = np.array([list(vertex.Coordinates) for vertex in item.GetVertices()], float).reshape(-1, 3)
            for move in moves:
                points = place(points, move)
            faces = np.array([list(face.Indices) for face in item.GetTriangleIndices()], int).reshape(-1, 3)
            found.append((points[faces], color or drawn(item)))
            return
        count = item.GetComponentCount()
        kept = printed.get(str(item.GetModelResourceID()), [])
        for at, keep in enumerate(kept if len(kept) == count else [True] * count):
            if keep:
                component = item.GetComponent(at)
                move = [component.GetTransform()] if component.HasTransform() else []
                read(component.GetObjectResource(), move + moves, colors[at] if len(colors) == count else color)

    items = model.GetBuildItems()
    while items.MoveNext():
        item = items.GetCurrent()
        read(item.GetObjectResource(), [item.GetObjectTransform()] if item.HasObjectTransform() else [])
    scale = {"MicroMeter": 0.001, "CentiMeter": 10, "Inch": 25.4, "Foot": 304.8, "Meter": 1000}
    return [(mesh * scale.get(model.GetUnit().name, 1), color) for mesh, color in found]


def _step(path):
    import build123d as bd

    content = bd.import_step(path)
    solids = list(content.solids())
    colors = [leaf.color for leaf in content.leaves for _ in leaf.solids()]
    return list(zip(solids, colors if len(colors) == len(solids) else [None] * len(solids)))


def _pieces(corners):
    """Puntos y triángulos de cada superficie cerrada."""
    from scipy.sparse import coo_matrix
    from scipy.sparse.csgraph import connected_components
    from scipy.spatial import cKDTree

    distinct, index = np.unique(corners.reshape(-1, 3), axis=0, return_inverse=True)
    near = cKDTree(distinct).query_pairs(WELD_MM, output_type="ndarray")
    links = coo_matrix((np.ones(len(near)), near.T), shape=(len(distinct),) * 2)
    _, welded = connected_components(links, directed=False)
    _, first = np.unique(welded, return_index=True)
    points, faces = distinct[first], welded[index].reshape(-1, 3)
    faces = faces[(faces[:, 0] != faces[:, 1]) & (faces[:, 1] != faces[:, 2]) & (faces[:, 0] != faces[:, 2])]
    if not len(faces):
        return points, []
    # Cada lado de un triángulo tiene que ser, en sentido contrario, el de otro y solo de otro.
    start, end = faces[:, [0, 1, 2]].T.ravel(), faces[:, [1, 2, 0]].T.ravel()
    ways, back = start * len(points) + end, end * len(points) + start
    order = np.argsort(ways)
    spot = np.minimum(np.searchsorted(ways[order], back), len(ways) - 1)
    if (ways[order][1:] == ways[order][:-1]).any() or (ways[order][spot] != back).any():
        raise CannotUse("part_open", "the mesh is not a closed solid")
    owner = np.tile(np.arange(len(faces)), 3)
    joined = coo_matrix((np.ones(len(ways)), (owner, owner[order][spot])), shape=(len(faces),) * 2)
    _, names = connected_components(joined, directed=False)
    return points, [faces[names == name] for name in range(names.max() + 1)]


def _volume(points, faces):
    a, b, c = (points[faces[:, at]] for at in range(3))
    return float(np.einsum("ij,ij->i", a, np.cross(b, c)).sum() / 6)


def _surrounds(points, faces, piece):
    """Si la superficie cerrada `faces` rodea a `piece`, mire hacia dentro o hacia fuera."""
    around, inside = points[faces].reshape(-1, 3), points[piece].reshape(-1, 3)
    if (around.min(axis=0) > inside.min(axis=0)).any() or (around.max(axis=0) < inside.max(axis=0)).any():
        return False
    # El ángulo sólido de la superficie vista desde un punto de `piece`: todo alrededor si la rodea, la mitad
    # si el punto está en ella y nada si queda fuera.
    a, b, c = (points[faces[:, at]] - points[piece[0]].mean(axis=0) for at in range(3))
    far_a, far_b, far_c = (np.linalg.norm(side, axis=1) for side in (a, b, c))
    volume = np.einsum("ij,ij->i", a, np.cross(b, c))
    spread = (far_a * far_b * far_c + np.einsum("ij,ij->i", a, b) * far_c + np.einsum("ij,ij->i", b, c) * far_a
              + np.einsum("ij,ij->i", c, a) * far_b)
    return abs(np.arctan2(volume, spread).sum()) > 1.98 * np.pi


def _outward(points, pieces):
    """Cada superficie con su volumen, de mayor a menor y negativo solo si es la pared de un hueco. Hay programas
    que guardan un cuerpo, o la pieza entera, con las caras hacia dentro: la de fuera dice cómo van las demás."""
    sized = sorted(((_volume(points, piece), piece) for piece in pieces), key=lambda pair: -abs(pair[0]))
    sized = [(volume, piece) for volume, piece in sized if abs(volume) >= 1e-6]
    if all(volume > 0 for volume, _ in sized):
        return sized
    outer, turned = [], []
    for volume, piece in sized:
        around = next((found for found in outer if _surrounds(points, found[0], piece)), None)
        if around is None:
            around = piece, volume < 0
            outer.append(around)
        turned.append((-volume, piece[:, ::-1]) if around[1] else (volume, piece))
    return turned


def _shell(points, faces):
    from OCP.BRep import BRep_Builder
    from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeShapeOnMesh
    from OCP.gp import gp_Pnt
    from OCP.Poly import Poly_Triangle, Poly_Triangulation
    from OCP.ShapeUpgrade import ShapeUpgrade_UnifySameDomain
    from OCP.TopAbs import TopAbs_FACE
    from OCP.TopExp import TopExp_Explorer
    from OCP.TopoDS import TopoDS_Shell

    used, index = np.unique(faces, return_inverse=True)
    mesh = Poly_Triangulation(len(used), len(faces), False)
    for at, point in enumerate(points[used].tolist(), 1):
        mesh.SetNode(at, gp_Pnt(*point))
    for at, corners in enumerate((index.reshape(-1, 3) + 1).tolist(), 1):
        mesh.SetTriangle(at, Poly_Triangle(*corners))
    made = BRepBuilderAPI_MakeShapeOnMesh(mesh)
    made.Build()
    builder, shell = BRep_Builder(), TopoDS_Shell()
    builder.MakeShell(shell)
    explorer = TopExp_Explorer(made.Shape(), TopAbs_FACE)
    while explorer.More():
        builder.Add(shell, explorer.Current())
        explorer.Next()
    shell.Closed(True)
    # Une los triángulos que están en el mismo plano: cortar cuesta según las caras que haya.
    flat = ShapeUpgrade_UnifySameDomain(shell, True, True, False)
    flat.Build()
    return flat.Shape()


def _solids(corners):
    import build123d as bd
    from OCP.BRep import BRep_Builder
    from OCP.TopoDS import TopoDS_Solid

    points, pieces = _pieces(corners)
    builder, bodies = BRep_Builder(), []
    # De mayor a menor, el último cuerpo que rodea un hueco es el suyo.
    for volume, piece in _outward(points, pieces):
        shell = _shell(points, piece)
        if volume > 0:
            solid = TopoDS_Solid()
            builder.MakeSolid(solid)
            bodies.append((solid, piece))
        else:
            solid = next(solid for solid, faces in reversed(bodies) if _surrounds(points, faces, piece))
        builder.Add(solid, shell)
    solids = [bd.Solid(solid) for solid, _ in bodies]
    if not all(solid.is_valid for solid in solids):
        raise CannotUse("part_open", "the mesh is not a closed solid")
    return solids


def _bodies(path, unit):
    """Cada cuerpo del archivo, ya en su sitio, y su color o `None`."""
    import build123d as bd

    if unit not in UNITS_MM:
        raise ValueError(f"unit must be one of {', '.join(UNITS_MM)}")
    kind = os.path.splitext(path)[1].lower()
    if not os.path.isfile(path):
        raise FileNotFoundError(path)
    read = {".stl": _stl, ".3mf": _3mf, ".step": _step, ".stp": _step}.get(kind)
    if read is None:
        raise CannotUse("part_unreadable", f"{path} is not an STL, 3MF or STEP file")
    try:
        content = read(path)
    except Exception as error:
        raise CannotUse("part_unreadable", f"{path} is not a part that can be read: {error}") from error
    if kind in (".step", ".stp"):
        bodies = content
        if not bodies:
            raise CannotUse("part_empty", f"{path} has no solids")
    else:
        meshes = [(content * UNITS_MM[unit], None)] if kind == ".stl" else content
        triangles = sum(len(mesh) for mesh, _ in meshes)
        if triangles > MOST_TRIANGLES:
            raise CannotUse("part_heavy", f"{path} has {triangles} triangles, more than {MOST_TRIANGLES}")
        # Malla por malla: dos colores que se tocan comparten bordes, y juntos parecerían una malla rota.
        bodies = [(solid, color) for mesh, color in meshes for solid in _solids(mesh)]
        if not bodies:
            raise CannotUse("part_empty", f"{path} has nothing solid")
    box = bd.Compound([solid for solid, _ in bodies]).bounding_box()
    center = bd.Location((-box.center().X, -box.center().Y, -box.min.Z))
    return [(solid.moved(center), color) for solid, color in bodies]


def _together(solids):
    import build123d as bd

    # Como hijos, cada cuerpo sale de `cad` en su propia malla: los que se tocan, en una sola, contarían como uno.
    return solids[0] if len(solids) == 1 else bd.Compound(children=solids)


@announced
def load_part(path, unit="mm"):
    """The solid in an STL, 3MF or STEP file, resting on z = 0 and centered on the Z axis; a Compound if it has
    several. An STL does not say its unit: pass "in", "cm" or "m" if it is not in millimeters."""
    return _together([solid for solid, _ in _bodies(path, unit)])


@announced
def colored_part(path, unit="mm"):
    """Lo mismo que `load_part`, con los colores del archivo: así la revisión distingue dos colores que se tocan de
    dos cuerpos que saldrían pegados. Un script no la usa, porque esos colores pueden no ser los que pide la persona."""
    import build123d as bd

    bodies = _bodies(path, unit)
    if all(color for _, color in bodies):
        for solid, color in bodies:
            solid.color = bd.Color(color) if isinstance(color, str) else color
    return _together([solid for solid, _ in bodies])


def _inspect(request):
    try:
        found = read_logo(**request)
    except CannotUse as error:
        return {"unusable": error.reason}
    found["zones"] = [{"color": color, "bodies": len(areas), "area_mm2": sum(area.area for area in areas)}
                      for color, areas in found["zones"]]
    return found


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as asked:
        answer = _inspect(json.load(asked))
    with open(sys.argv[2], "w", encoding="utf-8") as target:
        json.dump(answer, target)
