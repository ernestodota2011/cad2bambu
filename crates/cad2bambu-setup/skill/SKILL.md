---
name: cad2bambu
description: Design 3D models and printable parts for the Bambu Lab P2S with the cad2bambu tools. Use for a 3D model, toy, spinner, bearing seat, box, bracket, holder, sign, replacement part, part that must fit another object, or multicolor print. Also use for P2S .3mf and .gcode.3mf files, wrong measurements, missing colors or parts, or a broken solid.
---

# Parts for the Bambu Lab P2S with cad2bambu

You write a build123d script. cad2bambu runs it on the person's PC, checks the result, renders four views and slices it. Tools: `build_parametric_model` to iterate, `design_and_convert_p2s` for the final files, `convert_to_bambu_p2s` for a .3mf that already exists, `inspect_logo` for a logo or drawing, `inspect_part` for a part that already exists, `make_fit_test` and `save_fit_result` to find the allowance of a fit.

## 1. Before any code, write down what was asked

Decide `expected_size_mm`, `expected_bodies` and `expected_fits` from the request before writing any code, never from the output of the script. Pass all three on every build. They are how a model that silently lost a piece, or has a hole of the wrong size, gets caught.

- `expected_size_mm` is the finished size as [x, y, z] in millimetres. If only noncritical dimensions are missing, choose them as design decisions and tell the person.
- `expected_bodies` is the number of separate solids in the finished model. A figure in one color is 1; each zone of another color adds 1. Separate pieces count one by one, and so does each raised letter that touches nothing.
- `expected_fits` lists every hole that another part goes into and every peg that goes into another part, one entry each. For a 22 mm bearing with 0.2 mm of allowance and 7 mm deep: `{"diameter_mm": 22.2, "depth_mm": 7}`. The diameter includes the agreed allowance. The depth is that of the straight wall, without chamfers. A seat that crosses several colors is one hole with its whole depth. Use `[]` only when nothing has to fit. cad2bambu measures them on the finished model and rejects the part if one does not match.
  - Other outlines go in `shape`: `hexagon` with `width_mm` across flats, for a nut; `slot` and `rectangle` with `width_mm` and `length_mm`; `d` with `diameter_mm` and `width_mm` from the flat to the opposite side, for a motor shaft.
  - `"peg": true` is for a peg or shaft of this part. Its allowance is subtracted, not added.
- `expected_distances` gives the agreed distances between their centers, by their place in `expected_fits`, starting at 1. Four screws 31 mm apart in a square: `[{"from": 1, "to": 2, "mm": 31}, {"from": 2, "to": 3, "mm": 31}, {"from": 3, "to": 4, "mm": 31}, {"from": 4, "to": 1, "mm": 31}, {"from": 1, "to": 3, "mm": 43.84}]`. Without the diagonal, a diamond would pass too.
- List the parts asked for: ears, sunken eyes, screw holes, text.

**Parts that must fit.** Ask for missing fit-critical dimensions before building. Ask for measured dimensions in millimetres or a dimensioned drawing of the mating part and the intended fit (press, sliding, or free rotation). For a spinner with a bearing, ask for its outside diameter and width, and for the shaft diameter if the design fits the inner race. Confirm the seat diameter and depth, and record any allowance as diametral or per side. Do not guess a fit-critical dimension.

**Which allowance.** Before choosing an allowance, call `check_environment`: it says which ones the person already tested. Use the one for the same material, a similar size and the fit they want, and tell them which one you used. If it knows none for that material, offer `make_fit_test`. Say what it is for: a small plate with five numbered holes, or pegs, to print before the whole part. Give it the real sizes of the object, without any allowance, and the material, layer height and strength of the finished part.

- When the person says which number went in, and how, call `save_fit_result` once for each answer. Never save a guess. If they come back in another chat, `check_environment` lists the tests that wait for an answer.
- If the object went into none of them, make another test with `first_allowance_mm` 0.5. If it was loose in all of them, use -0.5.
- For a hole, add the allowance to the real size; for a peg, subtract it. It is the total, not per side.
- If the person prefers to skip the test, choose a starting value and say that it is not tested.

**Magnets and nuts inside.** A magnet or nut that stays inside goes in a hole closed on every side: the printer stops by itself to put it in. List the hole in `expected_fits`, with its outline seen from above. You do not add the pause, and the hole gets no supports. Ask for the measured size of the magnet. Unless the person already knows what works on their printer, make the hole 0.2 mm wider and 0.3 mm deeper than the magnet, leave at least 0.8 mm of plastic under and over it, and tell them it is a starting value, not one tested with their magnet. `make_fit_test` gives the right width. A thinner wall between two magnets holds more. Say which way each magnet faces when the parts must attract each other, and repeat the note of the result that says at what height the printer stops. A hole left open on one end needs no pause: the magnet is glued in afterwards.

**Material.** Ask which material the person will print with and pass it in `material`. If they already said it, do not ask again. The box and the spool say the brand and the type. For Bambu Lab filament use its name, such as `Bambu PETG HF`; for any other brand use the one that starts with `Generic`. If they do not know, use `Bambu PLA Basic` and tell them. The whole part is printed in one material. Ask this together with your other questions, in one message.

**Strength.** Ask what the part is for if it is not clear. Pass `strength: "strong"` when it takes weight, knocks or screws: 6 walls and 25 % infill, more time and filament. Leave `normal` for everything else, decorations included.

**Colors.** For a multicolor request, confirm which color belongs to each region if that is unclear. Write down the agreed region-to-color mapping and use the same `#RRGGBB` values for the bodies and filaments.

**How many filaments fit.** For two or more colors, call `check_environment` before asking anything: it says how many filaments the person can load. If it says that nobody has asked yet, ask how many AMS units they have together with your other questions, and pass the answer in `loadable_filaments`: 4 for each AMS or AMS 2 Pro, 1 for each AMS HT, 1 with no AMS. It is saved, so do not ask again for the next part.

## 2. Shape of the script

Single color. Expected: [30, 30, 48], 1 body, no fits.

```python
import build123d as bd
from cad import model


@model
def cat():
    part = bd.Pos(0, 0, 10.5) * bd.Sphere(15)  # body
    part += bd.Pos(0, 0, 31) * bd.Sphere(13)  # head, overlaps the body
    part += bd.Pos(-6.5, 0, 42.5) * bd.Cone(4.8, 0.8, 11)  # left ear
    part += bd.Pos(6.5, 0, 42.5) * bd.Cone(4.8, 0.8, 11)  # right ear
    part -= bd.Pos(0, 0, -10) * bd.Box(40, 40, 20)  # flat base at z = 0
    part -= bd.Pos(-5, -12, 32) * bd.Sphere(2)  # left sunken eye
    part -= bd.Pos(5, -12, 32) * bd.Sphere(2)  # right sunken eye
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
    dot = bd.Pos(0, 0, 2.5) * bd.Cylinder(10, 1)  # only as deep as needed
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
- Each layer with two colors costs one filament change, in plastic and time. A color seen only from above or below, such as a logo or a text, is 1 mm deep, never the whole height of the part: the same 10 mm plate took 40 g and 1 h 49 min with a full-height stripe, and 13 g and 27 min with a 0.6 mm one. Colors stacked by height cost one change each. The result says how many grams the changes take.

**Logos and drawings.** Do not redraw a logo by hand. For a logo or drawing in a file, call `inspect_logo` first, with its full path and the width it will have; a picture pasted in the chat has no path, so ask for the file. It returns the colors, the bodies to add to `expected_bodies` and what is too thin to print. Agree with the person on the filament of each color, and on any detail that is lost. Then use the same path, width and colors in the script:

```python
from cad2bambu import logo

zones = logo(r"C:\Users\ana\logo.png", 50, colors=["#1F4E79", "#D9822B"])  # {color: part}, 1 mm deep, centered
inlays = [bd.Pos(0, 0, 2) * zone for zone in zones.values()]  # flush with the top of a 3 mm plate
for inlay in inlays:
    plate -= inlay
return bd.Compound(children=[plate, *inlays])
```

- If a color of the logo is the one of the plate, remove it with `zones.pop("#1F4E79", None)` and do not count its bodies.
- For a raised logo, put it on top of the plate and subtract nothing. On a wall, turn the zones with the plane of that wall.

**Changing a part that exists.** If you wrote its script, change the script. To change a part that already exists only as a file (STL, 3MF or STEP), call `inspect_part` first. It gives its size, its bodies, its holes with their centers and the four views, in the same coordinates the script will have. Agree on the change with the person by those letters and sizes, and set the expected values from that result plus the change. Then open it in the script and cut, join or scale it:

```python
from cad2bambu import load_part

part = load_part(r"C:\Users\ana\bracket.stl")  # rests on z = 0, centered on the Z axis
part -= bd.Pos(10, 0, 4) * bd.Cylinder(4.1, 8)  # hole A, now 8.2 mm
```

- To make a hole smaller or move it, first fill it with a cylinder a little wider than the hole.
- An STL has no unit. If the size makes no sense, ask for the real one and pass `unit="in"`, `"cm"` or `"m"` in both places.
- An STL or 3MF is made of flat triangles: its round holes are measured, but its curved surfaces cannot be edited as such. Ask for the STEP if there is one. Its colors are not kept: give each body its color.
- If it has several colors, take its bodies apart first with `part.solids()`, change each one you need and return them in a `bd.Compound(children=[...])`. If you cut, join or scale the whole part, the bodies that touch come out as one, in one color.
- A file with a broken mesh or too many triangles is rejected, and the error says how the person can fix it in Bambu Studio.

## 3. Joins and cuts that keep the solid whole

Do one join or cut per line, so an error points to one operation.

**Spheres and rings.** cad2bambu repairs most cuts and joins that the CAD kernel gets wrong. If an error still names one with a sphere, point the axis of the sphere out of the surface: `bd.Plane(origin=point, z_dir=outward).location * bd.Sphere(radius)`. On a round host, outward is the point minus the center of the host. If it names a torus or closed ring, cut its flat base before adding small details to it.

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
6. Wrong fit or distance: correct the sizes or the place of that hole in the script.

A model that is not ready to print yet is corrected under the same `job_name`. To correct a part that is already ready to print, use a new name, such as `box-v2`: the finished one is never replaced. To slice the same model again in another material or layer height, use `convert_to_bambu_p2s`.

Moving the tool 0.01 mm, changing its radius, reordering the steps, joining everything in one operation or calling `clean()` does not fix it.

Never convert or slice a model that did not pass the check. The folder keeps the verdict in `validation.json`, and `convert_to_bambu_p2s` rejects a model that failed; do not copy it elsewhere to get around that.

Never hide a failure with `try`/`except`, remove a requested part, or change the expected values to match the output. The expected values change only if the person changes the request.

## 5. Look before slicing

Before slicing, look at the four views in the result and find every part the person asked for. If a view did not arrive as an image, open its PNG file. If you cannot see images, ask the person to look at them. The front view looks from -Y, so faces and text go on the -Y side. If a part is missing, buried or floating, fix the script and build again.

**Letters.** Each hole and peg has a letter in the front, right and top views and a line with its real sizes in the result, measured on the finished geometry and not copied from the script. Equal ones share the letter and are numbered: A1, A2. The note says when one is on the far side or closed inside.

Show the person those measures before slicing a part that must fit, and use the letters to agree on changes: "make B 2 mm wider", "move A2 5 mm to the left". Say it in plain words and give them the path of the view where it is. Letters are given again on every build, so read them from the last result. When a change is agreed, update the expected values with it and build again.

Anything else that must fit, such as a thread, a curved seat or an angle, is not measured: say which dimensions still need checking and leave the model as a draft.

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
