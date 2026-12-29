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

HERE = os.path.dirname(os.path.abspath(__file__))
TARGET = "build123d.topology.shape_core"
PARAMETERS = ["self", "args", "tools", "operation"]
# OCCT integra el volumen numéricamente: en piezas sanas el desvío medido llega a 7e-6 de la entrada
# (barridos por curvas) y la rotura más leve conocida pasa de 1e-3.
SLACK = 1e-4
Measured = namedtuple("Measured", "solid volume valid")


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
    from OCP.BRepCheck import BRepCheck_Analyzer
    from OCP.BRepGProp import BRepGProp
    from OCP.GProp import GProp_GProps
    from OCP.TopAbs import TopAbs_SOLID
    from OCP.TopExp import TopExp_Explorer

    kinds = {"fuse": BRepAlgoAPI_Fuse, "cut": BRepAlgoAPI_Cut}
    original = module.Shape._bool_op
    if list(inspect.signature(original).parameters) != PARAMETERS:
        raise TypeError(f"unexpected signature: _bool_op{inspect.signature(original)}")

    recent = deque(maxlen=512)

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
                    known = Measured(solid, properties.Mass(), topology.IsValid())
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

    def _bool_op(self, args, tools, operation):
        args, tools = list(args), list(tools)
        kind = next((kind for kind, api in kinds.items() if isinstance(operation, api)), None)
        if kind is None:
            return original(self, args, tools, operation)

        # Antes de operar: OCCT puede dañar las entradas en sitio, y medidas después darían por buena
        # una pérdida.
        base, added = measure(args), measure(tools)
        base_total, added_total = (sum(item.volume for item in items) for items in (base, added))
        if kind == "fuse":
            low, high = union_at_least(base + added), base_total + added_total
        else:
            low, high = max(union_at_least(base) - added_total, 0.0), base_total

        def broken(reason, after):
            file, line = script_line()
            record("broken", reason=reason, operation=kind, file=file, line=line, base=base_total,
                   tools=added_total, result=after, low=low, high=high)
            return RuntimeError(f"cad2bambu: this {kind} broke the solid ({file}, line {line})")

        if not base and not added:
            return original(self, args, tools, operation)
        try:
            result = original(self, args, tools, operation)
        except Exception as error:
            raise broken("error", 0.0) from error
        after = measure([result])
        after_total = sum(item.volume for item in after)
        slack = SLACK * (base_total + added_total)
        if not low - slack <= after_total <= high + slack:
            raise broken("volume", after_total)
        if not all(item.valid for item in after) and all(item.valid for item in base + added):
            raise broken("invalid", after_total)
        return result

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
