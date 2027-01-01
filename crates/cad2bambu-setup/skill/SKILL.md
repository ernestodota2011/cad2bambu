---
name: cad2bambu
description: Design 3D models and printable parts for the Bambu Lab P2S with the cad2bambu tools. Use for a 3D model, toy, spinner, bearing seat, box, bracket, holder, sign, replacement part, part that must fit another object, or multicolor print. Also use for P2S .3mf and .gcode.3mf files, wrong measurements, missing colors or parts, or a broken solid.
---

# Parts for the Bambu Lab P2S with cad2bambu

You write a build123d script. cad2bambu runs it on the person's PC, checks the result, renders four views and slices it. Tools: `build_parametric_model` to iterate, `design_and_convert_p2s` for the final files, `convert_to_bambu_p2s` for a .3mf that already exists.

## 1. Before any code, write down what was asked

Decide `expected_size_mm`, `expected_bodies` and `expected_fits` from the request before writing any code, never from the output of the script. Pass all three on every build. They are how a model that silently lost a piece, or has a hole of the wrong size, gets caught.

- `expected_size_mm` is the finished size as [x, y, z] in millimetres. If only noncritical dimensions are missing, choose them as design decisions and tell the person.
- `expected_bodies` is the number of separate solids in the finished model. A figure in one color is 1; each zone of another color adds 1. Separate pieces count one by one, and so does each raised letter that touches nothing.
- `expected_fits` lists every round hole that another part goes into, one entry per hole. For a 22 mm bearing with 0.2 mm of allowance and 7 mm deep: `{"diameter_mm": 22.2, "depth_mm": 7}`. The diameter includes the agreed allowance. The depth is that of the straight wall, without chamfers. A seat that crosses several colors is one hole with its whole depth. Use `[]` only when nothing has to fit. cad2bambu measures them on the finished model and rejects the part if one does not match.
- List the parts asked for: ears, sunken eyes, screw holes, text.

**Parts that must fit.** Ask for missing fit-critical dimensions before building. Ask for measured dimensions in millimetres or a dimensioned drawing of the mating part and the intended fit (press, sliding, or free rotation). For a spinner with a bearing, ask for its outside diameter and width, and for the shaft diameter if the design fits the inner race. Confirm the seat diameter and depth, and record any allowance as diametral or per side. Do not guess a fit-critical dimension.

**Material.** Ask which material the person will print with and pass it in `material`. If they already said it, do not ask again. The box and the spool say the brand and the type. For Bambu Lab filament use its name, such as `Bambu PETG HF`; for any other brand use the one that starts with `Generic`. If they do not know, use `Bambu PLA Basic` and tell them. The whole part is printed in one material. Ask this together with your other questions, in one message.

**Strength.** Ask what the part is for if it is not clear. Pass `strength: "strong"` when it takes weight, knocks or screws: 6 walls and 25 % infill, more time and filament. Leave `normal` for everything else, decorations included.

**Colors.** For a multicolor request, confirm which color belongs to each region if that is unclear. Write down the agreed region-to-color mapping and use the same `#RRGGBB` values for the bodies and filaments.

**How many filaments fit.** For two or more colors, call `check_environment` before asking anything: it says how many filaments the person can load. If it says that nobody has asked yet, ask how many AMS units they have together with your other questions, and pass the answer in `loadable_filaments`: 4 for each AMS or AMS 2 Pro, 1 for each AMS HT, 1 with no AMS. It is saved, so do not ask again for the next part.

## 2. Shape of the script

Single color. Expected: [30, 30, 48], 1 body, no fits.

```python
import build123d as bd
from cad import model


def aimed(point, outward):
    """Put a tool at point with its axis along outward."""
    return bd.Plane(origin=point, z_dir=outward).location


@model
def cat():
    part = bd.Pos(0, 0, 10.5) * bd.Sphere(15)  # body
    part += bd.Pos(0, 0, 31) * bd.Sphere(13)  # head, overlaps the body
    part += bd.Pos(-6.5, 0, 42.5) * bd.Cone(4.8, 0.8, 11)  # left ear
    part += bd.Pos(6.5, 0, 42.5) * bd.Cone(4.8, 0.8, 11)  # right ear
    part -= bd.Pos(0, 0, -10) * bd.Box(40, 40, 20)  # flat base at z = 0
    part -= aimed((-5, -12, 32), (-5, -12, 1)) * bd.Sphere(2)  # left sunken eye
    part -= aimed((5, -12, 32), (5, -12, 1)) * bd.Sphere(2)  # right sunken eye
    return part


if __name__ == "__main__":
    cat()
```

Two colors. Expected: [60, 40, 3], 2 bodies, no fits.

```python
import build123d as bd
from cad import model


@model
def tag():
    dot = bd.Pos(0, 0, 2) * bd.Cylinder(10, 2)
    plate = bd.Pos(0, 0, 1.5) * bd.Box(60, 40, 3)
    plate -= dot  # the pocket has exactly the shape of the insert
    plate.label, plate.color = "plate", bd.Color("#1F4E79")
    dot.label, dot.color = "dot", bd.Color("#FFFFFF")
    return bd.Compound(children=[plate, dot])


if __name__ == "__main__":
    tag()
```

- Color belongs to a body, not to a face or a painted area. Make each zone of another color its own body, with a label and a color, and return `bd.Compound(children=[...])`.
- Bodies of different colors share faces and never overlap: subtract the insert from the part around it. A notice that two bodies pass through each other is a real overlap: cut one out of the other. A finding that compares expected and found bodies is a real failure.
- Pass every requested color in `filament_colors`. Give each filament color once; a repeated color is rejected. A body whose color is not in that list, or that has no color, is rejected too. The colors go to the filaments in the order you give them: tell the person which one is 1, 2 and so on.
- The P2S has one nozzle and prints up to 20 filaments; 21 or more are rejected. If the result warns that the design needs more filaments than the person has set, tell them; do not drop colors on your own.
- More colors in the same layer mean more filament changes and more purged material.

## 3. Joins and cuts that keep the solid whole

Do one join or cut per line, so an error points to one operation.

**Spheres.** Point the axis of every sphere out of the surface it joins or cuts. A `bd.Sphere` has its poles on its own Z axis. With that axis lying along the surface, the CAD kernel can lose most of the model without raising an error. Within 45 degrees of the true outward direction is enough. On a round host, outward is the point minus the center of the host. Write it as `bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(radius)`, which is what `aimed` does in the example.

Wrong, the eye of the cat with its axis left vertical:

```python
    part -= bd.Pos(-5, -12, 32) * bd.Sphere(2)  # left sunken eye
```

Right:

```python
    part -= aimed((-5, -12, 32), (-5, -12, 1)) * bd.Sphere(2)  # left sunken eye
```

Boxes, cylinders and cones did not need this in our tests.

**Rings.** Cut the flat base of a torus or closed ring before adding small details to it. A detail added to the uncut ring usually breaks it.

**Arcs.** A partial torus or cylinder is centered by its bounding box, not by its axis. Pass `align=None` to keep the axis at the origin; the cylinder then starts at z = 0.

**Contact.** Parts become one body when they overlap or share a face. Touching along an edge or at a point, or a gap of 0.001 mm, leaves separate bodies.

These rules make failures rare, not impossible. Always read the check.

## 4. When the check fails

A result with `passed: false`, or an error that names a line of the script and an operation, means the model is wrong even if a file exists. When a check fails, fix the operation it names:

1. Sphere: point its axis outward. If it already is, use a cylinder or a cone for that detail.
2. Ring: cut the flat base first.
3. Any other shape, such as a thread or a sweep: build that detail with another shape.
4. Wrong number of bodies: find the part that does not really touch the rest.
5. Wrong size: compare each part with your list; one is missing, misplaced or has the wrong dimension.
6. Wrong fit: correct the diameter or the depth of that hole in the script.

A model that is not ready to print yet is corrected under the same `job_name`. To correct a part that is already ready to print, use a new name, such as `box-v2`: the finished one is never replaced. To slice the same model again in another material or layer height, use `convert_to_bambu_p2s`.

Moving the tool 0.01 mm, changing its radius, reordering the steps, joining everything in one operation or calling `clean()` does not fix it.

Never convert or slice a model that did not pass the check. The folder keeps the verdict in `validation.json`, and `convert_to_bambu_p2s` rejects a model that failed; do not copy it elsewhere to get around that.

Never hide a failure with `try`/`except`, remove a requested part, or change the expected values to match the output. The expected values change only if the person changes the request.

## 5. Look before slicing

Before slicing, look at the four views in the result and find every part the person asked for. If a view did not arrive as an image, open its PNG file. If you cannot see images, ask the person to look at them. The front view looks from -Y, so faces and text go on the -Y side. If a part is missing, buried or floating, fix the script and build again.

Only the round holes in `expected_fits` are measured. Check the other critical dimensions on the finished geometry before slicing: pegs, slots, hexagonal seats and the distance between holes. The exterior size, the views and the script's parameter values do not measure them. If you cannot measure the geometry, say which dimensions still need checking and leave the model as a draft.

## 6. Verify the colors after slicing

A requested color that nothing is printed in is rejected; give it to its part and build again. Verify every requested color in the sliced filament usage before delivery. Compare the requested `#RRGGBB` values with the used filaments in the tool result or `manifest.json` (`summary.filaments`). Match the hex values regardless of letter case. Count a filament as used only when its grams or metres are positive. Missing or unreadable usage is unverified. If a color is missing, unused or unexpected, inspect the body colors and filament list. Correct mismatches at the source and slice again. If you cannot resolve the issue, say which colors are unverified and leave the files as drafts.

Check the intended regions in Bambu Studio's sliced Preview using the Filament color scheme. Usage alone can include purging and does not confirm where a color appears. If you cannot see the preview, say the placement still needs review. The result says which AMS slot to load each filament in: give the person that list with the name of each color.

Report the measured size, the verified filaments, and any remaining checks or warnings. A part with fits is sliced with Bambu Studio's automatic compensation for round vertical holes. To print, open the `.gcode.3mf` in Bambu Studio and press **Print plate**: it is already sliced. Give that same file to someone who prints for them. The `.3mf` project is only for changing something in Bambu Studio and slicing again there.

## 7. Printable shapes

- The build volume is 256 x 256 x 256 mm. Rest the part on a flat face at z = 0; cut round bottoms with a box.
- Every body is printed exactly where the script puts it. Lay loose parts side by side at z = 0 with a gap between them. A lid left above its box is rejected, because it would be printed in the air.
- Make walls at least 0.8 mm thick; thinner ones are rejected.
- Supports are added only where needed, but they leave marks: to avoid them, keep surfaces that face down at 45 degrees or more from horizontal, or split or turn the part. If the result says the part has supports, tell the person to remove them.
- A long part gets a brim around it on its own when its material tends to lift from the plate. Do not model one. If the result says the part has a brim, tell the person to peel it off.
- The result also says how to prepare the printer for the material: the door, the spool or drying. Pass that on.
