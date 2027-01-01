"""Vigila las uniones y cortes de sólidos de build123d y deja un registro que lee cad2bambu.

Python carga este archivo solo, por llamarse `sitecustomize` y estar en PYTHONPATH, en cada proceso
que abre `cad run`. El registro se escribe antes de lanzar el error: así el veredicto sobrevive
aunque el script lo atrape con un `try`.
"""

import importlib.util
import inspect
import json
import os
import sys
from collections import deque, namedtuple
from importlib.abc import MetaPathFinder
from importlib.machinery import PathFinder
from itertools import product

HERE = os.path.dirname(os.path.abspath(__file__))
TARGET = "build123d.topology.shape_core"
PARAMETERS = ["self", "args", "tools", "operation"]
# OCCT integra el volumen numéricamente: en piezas sanas el desvío medido llega a 7e-6 de la entrada
# (barridos por curvas) y la rotura más leve conocida pasa de 1e-3.
SLACK = 1e-4
# Décimas de micra: no cambian la pieza y bastan para que OCCT encuentre la intersección.
NUDGES = ((1e-4, 0.7e-4, 0.3e-4), (-3e-4, 2e-4, -2e-4))
NUDGE_FUZZY = 1e-3
# Partes de la caja de la herramienta donde se mira si hay material.
PLACES = (-0.07, 0.13, 0.37, 0.61, 0.86, 1.08)
# Mirar un punto cuesta según las caras del cuerpo: en una malla densa bastan los ocho de dentro, que caen
# dentro de cualquier cilindro o esfera, y los de fuera.
FEW_PLACES = (0.31, 0.66, 1.08)
MANY_FACES = 2000
Measured = namedtuple("Measured", "solid volume valid faces")


def record(event, **data):
    with open(os.path.join(HERE, f"{os.getpid()}.jsonl"), "a", encoding="ascii") as log:
        log.write(json.dumps({"event": event, "worker": "CAD_ENGINE_WORKER" in os.environ, **data}) + "\n")


class WatchFinder(MetaPathFinder):
    def find_spec(self, name, path, target=None):
        if name != TARGET:
            return None
        others = (finder for finder in sys.meta_path if finder is not self)
        spec = next(filter(None, (finder.find_spec(name, path, target) for finder in others)), None)
        if spec is not None and spec.loader is not None:
            load = spec.loader.exec_module

            def exec_module(module):
                load(module)
                watch(module)
                record("armed")

            spec.loader.exec_module = exec_module
        return spec


def attested(function):
    """Un fallo de la propia vigilancia también se registra: nada pasa por vigilado sin estarlo."""
    def run(*args):
        try:
            return function(*args)
        except Exception as error:
            record("failed", reason=f"{type(error).__name__}: {error}")
            raise
    return run


@attested
def watch(module):
    from OCP.Bnd import Bnd_Box
    from OCP.BRepAlgoAPI import BRepAlgoAPI_Cut, BRepAlgoAPI_Fuse
    from OCP.BRepBndLib import BRepBndLib
    from OCP.BRepBuilderAPI import BRepBuilderAPI_Copy, BRepBuilderAPI_Transform
    from OCP.BRepCheck import BRepCheck_Analyzer
    from OCP.BRepClass3d import BRepClass3d_SolidClassifier
    from OCP.BRepGProp import BRepGProp
    from OCP.gp import gp_Pnt, gp_Trsf, gp_Vec
    from OCP.GProp import GProp_GProps
    from OCP.ShapeUpgrade import ShapeUpgrade_ShapeDivideClosed
    from OCP.TopAbs import TopAbs_FACE, TopAbs_IN, TopAbs_ON, TopAbs_SOLID
    from OCP.TopExp import TopExp_Explorer

    kinds = {"fuse": BRepAlgoAPI_Fuse, "cut": BRepAlgoAPI_Cut}
    original = module.Shape._bool_op
    if list(inspect.signature(original).parameters) != PARAMETERS:
        raise TypeError(f"unexpected signature: _bool_op{inspect.signature(original)}")

    recent = deque(maxlen=512)

    def faces_of(solid):
        explorer, count = TopExp_Explorer(solid, TopAbs_FACE), 0
        while explorer.More():
            count += 1
            explorer.Next()
        return count

    @attested
    def measure(shapes):
        """Volumen y validez de cada sólido; lo ya medido se reconoce aunque se haya movido."""
        measured = []
        for shape in shapes:
            if shape._wrapped is None or shape._wrapped.IsNull():
                continue
            explorer = TopExp_Explorer(shape._wrapped, TopAbs_SOLID)
            while explorer.More():
                solid = explorer.Current()
                explorer.Next()
                known = next((item for item in recent if item.solid.IsPartner(solid)
                              and item.solid.Orientation() == solid.Orientation()), None)
                if known is None:
                    properties = GProp_GProps()
                    BRepGProp.VolumeProperties_s(solid, properties)
                    # Sin controles geométricos (`False`): acusan a cuerpos sanos que solo se tocan.
                    topology = BRepCheck_Analyzer(solid, False, True)
                    known = Measured(solid, properties.Mass(), topology.IsValid(), faces_of(solid))
                    recent.append(known)
                measured.append(known._replace(solid=solid))
        return measured

    @attested
    def union_at_least(measured):
        """Los sólidos de una entrada pueden solaparse: solo suman los que tienen cajas separadas."""
        total, boxes = 0.0, []
        for item in sorted(measured, key=lambda item: -item.volume):
            box = Bnd_Box()
            BRepBndLib.Add_s(item.solid, box, False)
            if all(box.IsOut(other) for other in boxes):
                boxes.append(box)
                total += item.volume
        return total

    def pristine(shapes):
        copies = []
        for shape in shapes:
            if shape._wrapped is not None and not shape._wrapped.IsNull():
                copies.append((shape, BRepBuilderAPI_Copy(shape._wrapped).Shape()))
        return copies

    def nudged(shape, by):
        """OCCT pierde la intersección de una esfera cuyo polo o costura cae justo sobre la superficie."""
        transform = gp_Trsf()
        transform.SetTranslation(gp_Vec(*by))
        return module.downcast(BRepBuilderAPI_Transform(shape, transform, True).Shape())

    def without_seams(shape):
        divider = ShapeUpgrade_ShapeDivideClosed(shape)
        divider.SetNbSplitPoints(1)
        divider.Perform()
        divided = divider.Result()
        return shape if divided is None or divided.IsNull() else module.downcast(divided)

    def again(self, args, tools, operation, saved, nudge):
        """Repite la operación sobre las entradas intactas y sin la limpieza final de build123d, que
        rompe sólidos sanos."""
        retry = type(operation)()
        retry.SetFuzzyValue(max(operation.FuzzyValue(), NUDGE_FUZZY if nudge else 0.0))
        retry.SetGlue(operation.Glue())
        for shape, copy in saved:
            is_tool = any(shape is tool for tool in tools)
            shape.wrapped = nudged(copy, nudge) if nudge and is_tool else BRepBuilderAPI_Copy(copy).Shape()
            if nudge == NUDGES[-1]:
                shape.wrapped = without_seams(shape.wrapped)
        cleans = module.SkipClean.clean
        module.SkipClean.clean = False
        try:
            return original(self, args, tools, retry)
        finally:
            module.SkipClean.clean = cleans
            for shape, copy in saved:
                shape.wrapped = BRepBuilderAPI_Copy(copy).Shape()

    @attested
    def is_left_undone(kind, base, added, after):
        """Si OCCT dio por hecha una operación que no hizo: el volumen es posible, pero alrededor de la
        herramienta hay material donde no debe o falta donde sí."""
        before, done = ([BRepClass3d_SolidClassifier(item.solid) for item in items] for items in (base, after))
        overlap, boxes = 0.0, [corners(item.solid) for item in base]
        places = FEW_PLACES if any(item.faces > MANY_FACES for item in (*base, *after)) else PLACES
        tools = [(BRepClass3d_SolidClassifier(item.solid), corners(item.solid)) for item in added]
        for item, (tool, box) in zip(added, tools):
            # Unas letras apoyadas en una placa solo la tocan: ahí no hay nada que comprobar.
            met = [common for common in (in_common(box, other) for other in boxes)
                   if all(end - start > NUDGE_FUZZY for start, end in zip(*common))]
            if not met:
                continue
            low, high = box
            if kind == "cut":
                # Un taladro puede ser mucho más largo que la pieza: se mira solo donde coinciden.
                low, high = ([pick(ends) for ends in zip(*side)] for pick, side in zip((min, max), zip(*met)))
            # La letra de al lado también cuenta: los puntos llegan un poco más allá de la caja de esta.
            reach = [(end - start) / 10 for start, end in zip(low, high)]
            near = [other for other, (bottom, top) in tools
                    if all(bottom[i] < high[i] + reach[i] and top[i] > low[i] - reach[i] for i in range(3))]
            hits, shared = 0, 0
            for point in points_between(low, high, places):
                in_tool, in_any, in_base, in_result = (holds(solids, point)
                                                       for solids in ([tool], near, before, done))
                if in_any is None or in_base is None:
                    continue
                hits += in_tool
                shared += in_tool and in_base
                # La superficie del resultado sale de las de entrada: un punto que solo cae en la suya
                # delata un sólido roto.
                if in_result != (in_base and not in_any if kind == "cut" else in_base or in_any):
                    return True
            overlap += item.volume * shared / hits if shared > 1 else 0.0
        # Sumar entero lo que se solapa es no haber unido nada.
        volumes = [sum(item.volume for item in items) for items in (base, added, after)]
        return kind == "fuse" and overlap > 0.0 and volumes[2] > volumes[0] + volumes[1] - overlap / 4

    def holds(solids, point):
        """`None` si el punto cae en una superficie."""
        states = set()
        for solid in solids:
            solid.Perform(point, NUDGE_FUZZY)
            states.add(solid.State())
        return None if TopAbs_ON in states else TopAbs_IN in states

    def in_common(one, other):
        return [[pick(ends) for ends in zip(*side)] for pick, side in zip((max, min), zip(one, other))]

    def corners(solid):
        box = Bnd_Box()
        BRepBndLib.Add_s(solid, box, False)
        return [[corner.X(), corner.Y(), corner.Z()] for corner in (box.CornerMin(), box.CornerMax())]

    def points_between(low, high, places):
        for place in product(places, repeat=3):
            yield gp_Pnt(*(start * (1 - at) + end * at for start, end, at in zip(low, high, place)))

    def _bool_op(self, args, tools, operation):
        args, tools = list(args), list(tools)
        kind = next((kind for kind, api in kinds.items() if isinstance(operation, api)), None)
        if kind is None:
            return original(self, args, tools, operation)

        # Antes de operar: OCCT puede dañar las entradas en sitio, y medidas después darían por buena
        # una pérdida.
        base, added = measure(args), measure(tools)
        if not base and not added:
            return original(self, args, tools, operation)
        base_total, added_total = (sum(item.volume for item in items) for items in (base, added))
        if kind == "fuse":
            low, high = union_at_least(base + added), base_total + added_total
        else:
            low, high = max(union_at_least(base) - added_total, 0.0), base_total
        slack = SLACK * (base_total + added_total)
        were_valid = all(item.valid for item in base + added)
        saved = pristine({id(shape): shape for shape in args + tools}.values())

        def problem(result):
            after = measure([result])
            after_total = sum(item.volume for item in after)
            if not low - slack <= after_total <= high + slack:
                return "volume", after_total
            if were_valid and not all(item.valid for item in after):
                return "invalid", after_total
            unchanged = min(abs(after_total - total) for total in
                            (base_total, base_total + added_total, base_total - added_total))
            if unchanged <= slack and is_left_undone(kind, base, added, after):
                return "undone", after_total
            return None

        first = cause = None
        for nudge in (None, (), *NUDGES):
            try:
                if nudge is None:
                    result = original(self, args, tools, operation)
                else:
                    result = again(self, args, tools, operation, saved, nudge)
                found = problem(result)
            except Exception as error:
                found, cause = ("error", 0.0), cause or error
            if found is None:
                return result
            first = first or found

        reason, after_total = first
        file, line = script_line()
        record("broken", reason=reason, operation=kind, file=file, line=line, base=base_total,
               tools=added_total, result=after_total, low=low, high=high)
        raise RuntimeError(f"cad2bambu: this {kind} broke the solid ({file}, line {line})") from cause

    module.Shape._bool_op = _bool_op


def script_line():
    """Archivo y línea del script de la persona que pidió la operación."""
    engine = tuple(os.path.normcase(folder) + os.sep for folder in (HERE, sys.prefix, sys.base_prefix))
    frame = sys._getframe(1)
    while frame is not None:
        file = frame.f_code.co_filename
        path = os.path.normcase(os.path.abspath(file))
        if not file.startswith("<") and "site-packages" not in path and not path.startswith(engine):
            return os.path.basename(file), frame.f_lineno
        frame = frame.f_back
    return None, None


def run_shadowed_sitecustomize():
    """Este archivo tapa cualquier otro `sitecustomize` que ya hubiera: también se ejecuta."""
    folders = [folder for folder in sys.path if os.path.normcase(os.path.abspath(folder)) != os.path.normcase(HERE)]
    spec = PathFinder.find_spec("sitecustomize", folders)
    if spec is not None and spec.loader is not None:
        spec.loader.exec_module(importlib.util.module_from_spec(spec))


sys.meta_path.insert(0, WatchFinder())
arguments = sys.orig_argv
record("started", module=arguments[arguments.index("-m") + 1] if "-m" in arguments[:-1] else None)
run_shadowed_sitecustomize()
