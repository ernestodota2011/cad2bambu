**English** · [Español](manual.es.md) · [Back to start](../README.md)

# cad2bambu manual

cad2bambu is a local tool for Windows. It connects Claude, ChatGPT/Codex and Google Antigravity to a 3D design engine (`cad` 0.11.30). It turns a parametric part into a Bambu Lab P2S project (`.3mf`) and a sliced file (`.gcode.3mf`). It does not connect to the printer, does not ask for its IP or access code, and does not use Bambu Cloud.

![Rust 1.101.0](https://img.shields.io/badge/Rust-1.101.0-orange?logo=rust)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11_x64-0078D6?logo=windows)
![License MIT](https://img.shields.io/badge/License-MIT-green)

![A blue box and its orange lid on the P2S plate](assets/box-with-lid.png)

## Contents

- [What it does](#what-it-does)
- [Requirements](#requirements)
- [Install](#install)
- [Language](#language)
- [The cad2bambu window](#the-cad2bambu-window)
- [Using it](#using-it)
- [How to print](#how-to-print)
- [Fit test](#fit-test)
- [Protection against incomplete parts](#protection-against-incomplete-parts)
- [Views with sizes and letters](#views-with-sizes-and-letters)
- [Output folder for each job](#output-folder-for-each-job)
- [manifest.json](#manifestjson)
- [Bambu project file: filament maps](#bambu-project-file-filament-maps)
- [Windows notifications](#windows-notifications)
- [Environment variables](#environment-variables)
- [Known limits](#known-limits)
- [For developers](#for-developers)
- [Licenses](#licenses)

## What it does

1. Runs `cad` on a Python script that builds the part. Checks that every mesh is closed and that the part fits the P2S bed (256 × 256 × 256 mm).
2. Packs the model into a P2S project with the flattened Bambu Lab P2S profile: 0.4 mm nozzle, Textured PEI Plate, `0.20mm Standard @BBL P2S` process and the filament of the material you choose, Bambu PLA Basic if you do not name one.
3. Slices it with Bambu Studio, without opening its window, and adds supports only where they are needed. With 2 or more colors, it places the whole design on the bed with a purge tower. The result is ready to print.
4. Offers the same work as a CLI and as a stdio MCP server with eight tools.
5. Has a window to connect your AI apps, see your latest parts, check this PC and change the settings.

```mermaid
flowchart LR
    U["Claude, ChatGPT/Codex or Antigravity"] -->|"MCP stdio"| M["cad2bambu mcp"]
    C["cad2bambu CLI"] --> CORE["cad2bambu-core"]
    M --> CORE
    CORE -->|"build"| CAD["cad 0.11.30"]
    CAD -->|"<name>.cad.3mf + PNG views"| CORE
    CORE -->|"Bambu Studio CLI"| BS["<name>.3mf + <name>.gcode.3mf"]
```

## Requirements

Windows 10 or 11 x64, with at least 2.5 GiB free on the drive where cad2bambu is installed. `cad2bambu doctor` checks these six items:

1. Windows 10/11 x64 and free disk space.
2. Microsoft Visual C++ 2015–2022 Redistributable (x64).
3. At least one supported AI app or CLI: Claude Desktop, Claude Code CLI, ChatGPT Desktop, Codex CLI, Antigravity App or the `agy` CLI.
4. Bambu Studio installed, with the P2S machine profile (`Bambu Lab P2S 0.4 nozzle.json`).
5. Bambu Studio's first-run guide finished.
6. The tools it uses present in the install folder: uv 0.14.0 comes with the installer; `cad2bambu setup` downloads cad 0.11.30.

`cad2bambu doctor` also asks cad whether it has downloaded its components, and checks that cad2bambu is connected to your AI apps. It ends with code 0 when everything is ready and 1 otherwise.

## Install

Download `cad2bambu-setup-0.7.0-x64.exe` from the [latest release](https://github.com/ernestodota2011/cad2bambu/releases/latest).

The installer does not have the signature Windows looks for, so SmartScreen may warn you. First compare the file with the SHA-256 published on the release page. In PowerShell, from the folder where you saved it:

```powershell
Get-FileHash .\cad2bambu-setup-0.7.0-x64.exe
```

If the two values match, choose **More info** and then **Run anyway**. If they do not match, do not run the file.

### What the installer contains

- `cad2bambu.exe` and `cad2bambu-panel.exe`, the window, with a shortcut in the Start menu.
- uv 0.14.0, in `bin\uv.exe`.
- `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` (license texts of uv and of the Rust libraries in both programs).

It does not contain Bambu Studio or the AI apps. The installer asks for the language, can make cad2bambu available from a terminal (it adds it to your user PATH), and offers the AI apps (unchecked by default). If you check any app, a console window opens during the installation, runs `cad2bambu setup` and installs those apps there. If you check none, the last screen offers **Check requirements, install what is missing and connect your AI apps**, which runs `cad2bambu setup`, and **Open cad2bambu**, which opens the window. Both are checked by default.

The installer runs without administrator rights.

### What setup does on your PC

`cad2bambu setup` (also `cad2bambu install`):

- Checks the six requirements. Missing items are installed after you confirm, with winget or the official install scripts. By confirming, you accept the license agreements of those programs and of winget; the installer does the same for the AI apps you check. When something must be done by hand, it prints the steps and the official link. With `--clients`, setup also installs the AI apps you name if they are missing. Without it, if no AI app is found, it offers to install Claude Desktop.
- Installs cad 0.11.30 in `tools\cad\` with uv. uv downloads a managed Python 3.14 into that folder. The `cad.exe` launcher goes in `tools\cad\.bin\`. This step also asks for confirmation.
- Turns off cad's telemetry and automatic updates (`cad telemetry off`, `cad update auto off`).
- Sets three variables for your Windows user: `CAD_TELEMETRY=0`, `CAD_UPDATE_CHECK=0` and `DO_NOT_TRACK=1`, each one only if it does not exist yet. The installer writes the same three with the same rule, so uninstalling does not delete a value you already had.
- Registers the MCP server (`cad2bambu mcp`) in the config files of the detected AI apps. Existing servers and comments in those files are kept. It also installs the `cad2bambu` skill in `~/.claude/skills`, `~/.agents/skills` or `~/.gemini/config/skills`, depending on the apps it detects. A folder you created or changed is left alone. When cad2bambu is updated, the installer brings that skill up to date wherever it already was; close and reopen the AI app so it reads it.

Setup ends with code 0 if everything is ready, 1 if something failed and 2 if something is still pending.

### Internet and first use

Installing needs internet, because uv downloads Python 3.14 and cad's dependencies. Right after cad is installed, setup downloads cad's environment, about 240 MB. It asks first, unless you pass `--yes`. If you do not confirm, or the download fails, cad downloads it the first time you ask for a model. That first request is slower; cad2bambu waits up to 30 minutes for it.

### Silent installation

The installer also runs without windows, with `/VERYSILENT /NORESTART`. Add `/LANG=es` or `/LANG=en` for the language, and `/TASKS=` with the options you want, separated by commas: `add_to_path`, `client_claude_desktop`, `client_claude_cli`, `client_openai_desktop`, `client_codex_cli`, `client_antigravity_desktop` and `client_agy_cli`.

In this mode the installer installs cad2bambu and the AI apps you chose (with `cad2bambu install-clients`), but it never runs setup: run `cad2bambu setup` afterwards.

| Installer exit code | Meaning |
|---|---|
| 0 | The installation finished. |
| 1 | It stopped before changing anything, for example because cad2bambu was open or a job was running. |
| 20 | It installed cad2bambu, but a chosen AI app could not be installed. |

The reason is written in the installer's log, in your temporary folder.

### Update

**From the window.** When there is a new version, the window says so at the bottom. Press **Update** to download it and then **Install now**. The window closes and opens again when it is done. If the update is canceled or fails, the version you had is put back. If it is cut off, for example because the PC turned off, open cad2bambu and press **Finish installing**, or open the installer again.

- **What it asks.** Which is the latest version, at `api.github.com`. If you press **Update**, it downloads the installer from `github.com`.
- **When.** When you open the window, at most once every 24 hours, and when you press **Check for updates**. Nothing is downloaded or installed until you press the button.
- **What it sends.** Nothing about you, your PC or your parts. As with any website, GitHub sees your IP address.
- **What it checks.** That the installer has AetherLogik's signature for that same version, and the size and SHA-256 that GitHub publishes. The signing key is not on GitHub: with access to that page alone, nobody can pass off a fake installer as ours. If the signature is missing or does not match, it is not opened and the window tells you. This signature is not the one Windows looks for when you open a program.
- **What it closes.** The AI apps that are using cad2bambu, and only if you press **Close and update**: the window tells you which ones. It opens them again when it is done, also if the update fails or is canceled. If one only hides next to the Windows clock, it is ended; if it asks you something, it is not forced. Terminal or editor sessions are not closed, but you have to open them again to use cad2bambu in them.

**By hand.** Download the installer from the [releases page](https://github.com/ernestodota2011/cad2bambu/releases) and, before opening it, compare its SHA-256 as explained in [Install](#install). Run it over the old version; you do not need to uninstall first. This way the signature is not checked for you, so updating from the window is better. Nothing is closed for you this way: before you start, close your AI apps completely, also the icon next to the Windows clock. If something is still open, the installer says so before changing anything.

Your settings stay either way. If a job is running, nothing is closed or changed: wait for it to finish.

### Uninstall

The uninstaller removes the program folder, `tools\cad\`, the PATH entry and the three variables that the installer created. It also removes the `cad2bambu` entries and the skill. It leaves a skill you changed, and any file it could not read, and tells you which. If a job is running or cad2bambu is open, it first asks you to wait or to close it.

It does not remove your parts. It does remove your settings, the allowances you tested and the list of latest parts that the window shows. It leaves `~/.cache/cad`, cad's download folder (up to about 1 GB), because another cad installation may use it; if you do not use cad for anything else, you can delete it.

### Get help

Open an issue at [github.com/ernestodota2011/cad2bambu/issues](https://github.com/ernestodota2011/cad2bambu/issues) with the output of `cad2bambu doctor`. Read it first and remove personal data: it shows folder paths, which include your Windows user name.

## Language

The installer asks for English or Spanish and saves the choice in `%USERPROFILE%\.local\state\cad2bambu\config.json`, the settings file that the window and all your AI apps share. To change it later, use the settings in the window or run `cad2bambu language es` or `cad2bambu language en`. Without a value, `cad2bambu language` shows the active language and where it comes from. The variable `CAD2BAMBU_LANG=es` or `CAD2BAMBU_LANG=en` takes priority over the saved choice. If there is no choice, cad2bambu uses Spanish when Windows is set to Spanish and English otherwise. After changing the language, restart your AI app so that the MCP server picks it up.

## The cad2bambu window

Open it from the Start menu with **cad2bambu**. It has four parts:

- **Connections.** Connects, repairs or disconnects Claude, ChatGPT/Codex and Antigravity. **Copy connection details** copies what another MCP app needs. There is no key or password: your AI app runs cad2bambu on this PC. After a change, close the AI app completely and open it again.
- **Parts.** Shows the latest parts, with their size, colors, time and weight, and buttons to open each one in Bambu Studio, open its folder or look closer. Drag along the layer ruler to see the cut at any height. Only parts created since version 0.2.0 are listed.
- **Status.** Checks what cad2bambu needs on this PC and offers **Repair** on anything missing.
- **Settings.** Filaments you can load, language, appearance (light, dark or same as Windows) and Windows notifications.

Your AI apps and the commands work the same with the window closed. The window draws with the graphics card through DirectX 11, and also works without one.

## Using it

### Connect your AI app

| Family | App or CLI | Where cad2bambu registers the server |
|---|---|---|
| Claude | Claude Desktop | `%USERPROFILE%\.claude.json` and `claude_desktop_config.json` (standard and MSIX) |
| Claude | Claude Code CLI | `%USERPROFILE%\.claude.json` |
| OpenAI | ChatGPT Desktop and Codex Desktop | `%USERPROFILE%\.codex\config.toml` |
| OpenAI | Codex CLI | `%USERPROFILE%\.codex\config.toml` |
| Google | Antigravity App and `agy` CLI | `%USERPROFILE%\.gemini\config\mcp_config.json` |

After you install a new AI app, open the cad2bambu window and press **Connect** under **Connections**. From a terminal you can also run `cad2bambu setup` or `cad2bambu register-mcp`, which only connects cad2bambu to the apps it finds.

### Commands

| Command | What it does |
|---|---|
| `cad2bambu doctor [--json]` | Checks the six requirements, cad's components, the connected AI apps and the tools. Ends with code 0 if everything is ready and 1 otherwise. |
| `cad2bambu install [--yes] [--clients <apps>] [--no-notify]` | Checks, installs what is missing and registers the MCP server. `--yes` skips the confirmation. |
| `cad2bambu setup [--yes] [--clients <apps>] [--no-notify]` | Same as `install`. The installer runs it. |
| `cad2bambu install-clients <apps>` | Only installs the listed AI apps that are missing, without asking. It does not connect them. The silent installer uses it; `help` does not list it. |
| `cad2bambu register-mcp [--exe <path>]` | Registers the MCP server in the AI apps it detects. |
| `cad2bambu build --script <file.py> --out <dir> [--name <name>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--expected-fit <D,P>]... [--expected-distance <N,N,mm>]... [--json]` | Runs a build123d/cad script, writes the PNG views and checks the bed. With the size in millimeters and the number of separate bodies you want, it also rejects a part that came out different. `--expected-fit 22.2,7` asks for a hole 22.2 mm in diameter and 7 mm deep that another part goes into; repeat it for each hole. Put the shape in front for others: `hexagon:5.5,2.5` (across flats, depth), `slot:12,4,3` and `rectangle:20,10,5` (length, width, depth) and `d:6,5,10` (diameter, width to the flat, depth). `peg:` in front asks for a peg. `--expected-distance 1,2,31` asks for 31 mm between the center of the first fit and that of the second. It writes the result to `validation.json`. |
| `cad2bambu convert --input <file.3mf> --out <dir> --colors <#RRGGBB,...> [--name <name>] [--layer-height <mm>] [--material <name>] [--strength <normal|strong>] [--json] [--no-notify]` | Packs the `.3mf` as a P2S project and slices it. It refuses a model whose `validation.json` says it did not pass. |
| `cad2bambu filaments [N]` | Shows how many filaments you can load, or saves it (1 to 20) as `filament_slots` in `config.json`; 8 by default. A conversion that asks for more colors is delivered with a warning, and one with more than 20 is rejected. |
| `cad2bambu mcp [--no-notify]` | Starts the stdio MCP server. |
| `cad2bambu language [es\|en]` | Shows the active language and where it comes from. With `es` or `en`, saves that language in `config.json`. |
| `cad2bambu help`, `cad2bambu version` | Shows the help or the version. |

`<apps>` is a comma-separated list of: `claude-desktop`, `claude-cli`, `chatgpt-desktop`, `codex-cli`, `antigravity-desktop`, `agy-cli`. For example, `cad2bambu setup --clients claude-desktop,codex-cli`.

Colors are written as `#RRGGBB`, one per filament. Use one color for a single-color part and two or more for a multicolor part. Give each color only once: a repeated color is rejected. The first color is filament 1, the second is filament 2, and so on.

`--layer-height` goes from 0.08 to 0.28 mm. Without it, the layer is 0.20 mm.

`--material` slices with the Bambu Studio profile of that material: Bambu PLA Basic, Bambu PLA Matte, Bambu PLA Silk+, Bambu PLA Tough+, Bambu PETG Basic, Bambu PETG HF, Bambu ABS, Bambu ASA, Bambu TPU for AMS, Bambu TPU 95A HF, Generic PLA, Generic PLA Silk, Generic PETG, Generic ABS, Generic ASA or Generic TPU. The whole part uses the same one. For another brand, use the one that starts with `Generic`. Without that option, it uses Bambu PLA Basic. Bambu TPU 95A HF and Generic TPU do not go through the AMS, so they only take one color.

`--strength strong` reinforces a part that takes weight, knocks or screws: 6 walls and 25 % infill, the values of Bambu Studio's "Strength" profile. It takes longer and uses more filament. Without that option, the part has 2 walls and 15 % infill. From an AI app, say what the part is for.

With a single AMS of 4 slots, run `cad2bambu filaments 4`. From an AI app you do not need to: before your first part in several colors it asks how many AMS units you have and saves the answer.

### MCP tools

When an AI app connects, it sees eight tools:

- `check_environment`: checks Windows, Bambu Studio and the P2S profile.
- `build_parametric_model`: builds the model with cad, checks the bed and returns the four views as images, so the AI can see the part.
- `convert_to_bambu_p2s`: packs an existing `.3mf` as the P2S project and slices it.
- `design_and_convert_p2s`: builds and validates the script and, only if it passes and fits the 256 × 256 × 256 mm build volume, produces the project and the sliced file. If validation fails, it returns the findings without slicing. Both cases include the four views. The model and its `validation.json` are saved before slicing, so they are not lost if the slicing fails or the app stops waiting.
- `inspect_logo`: reads the PNG, JPG, WebP or SVG file of a logo or drawing and returns its height for the width you choose, its colors, how many bodies each one makes and what is lost for being thinner than 0.8 mm.
- `inspect_part`: opens a part that already exists, as an STL, 3MF or STEP, and returns its size, its bodies, its holes with their sizes and the four views. With that, the app can widen a hole, cut the part, add something to it or scale it.
- `make_fit_test`: makes a small plate with five numbered holes, or pegs, for a real object such as a bearing, a magnet or a shaft. Each number is 0.1 mm looser than the one before.
- `save_fit_result`: saves which number the person says fits, and how it goes in. `check_environment` remembers it for the next parts.

The tools that build a model do not replace a part that is ready to print: a correction goes under another name, such as `box-v2`, and the earlier one stays as it was. `convert_to_bambu_p2s` does not either if you give it another file; with the model of that same part, it slices it again. The `build` and `convert` commands do replace it.

The views are part of the answer to your AI app, so they go to its AI service like the rest of the chat. If they are too large for one answer, or a file cannot be read, the answer gives the path of each missing view.

## How to print

1. Open `<name>.gcode.3mf` in Bambu Studio, or press **Open in Bambu Studio** in the cad2bambu window. If someone else prints for you, give them that file.
2. Check the printer (Bambu Lab P2S, 0.4 mm nozzle), the plate (Textured PEI Plate) and that the material is the one you will use.
3. Press **Print plate**. It is already sliced.

Bambu Studio puts supports under whatever cannot hold itself up. If the part has them, a warning says so: remove them carefully when the print is done.

A long part tends to lift at the corners as it cools. If it rests on more than 200 mm diagonally (100 mm in ABS or ASA), cad2bambu adds a one-layer brim around it that holds it to the plate, and a warning says so: peel it off by hand once it cools down. TPU does not get one. If the brim does not fit on the plate, the part is sliced without it and a warning says so.

The summary also says what to prepare for each material: close the door and the lid with ABS or ASA, dry PETG or TPU if the spool has been open for a while, and use the external holder with the TPU that does not go through the AMS.

To change something, such as the infill or the position, open the `<name>.3mf` project, make the change and press **Slice plate**. To print with another material, ask for the part to be sliced with that one.

Filaments are numbered in the order of your colors, and the summary says which AMS slot to load each one in. If you have them in other slots, choose those in Bambu Studio when you send the print.

## Fit test

A magnet, a bearing or a shaft goes in or does not by one or two tenths of a millimeter, and that depends on your filament and your printer. A test tells you before you print the whole part.

1. Ask your AI app for it: "make me a fit test for a 22 mm bearing in PETG". Measure the real object with a caliper.
2. Print the plate. It has five holes with their number engraved, each 0.1 mm looser than the one before. If your part is the one that goes into the object, it has five pegs.
3. Put the object in from the side with the numbers, from 5 to 1 and without forcing it. It comes out by pushing from below.
4. Tell the app which one goes in and how: "2 with force and 3 by hand".

cad2bambu saves that allowance with its material. Your app uses it in the next parts and tells you, also in a new chat. If the object goes into none, or is loose in all of them, ask for another test that is looser or tighter.

- Use the same filament, layer height and strength that the part will have.
- It works for objects from 1 to about 75 mm: round, hexagonal, rectangular, slots or D shapes. It does not work for threads.
- The hole is tested standing up, as it comes out on the plate. One lying on its side in the part may come out different.
- The allowances are saved in `%USERPROFILE%\.local\state\cad2bambu\fits.json`, so that all your AI apps see them. Updating keeps them and uninstalling deletes them. They do not leave your PC, except in the answer to your AI app.

## Protection against incomplete parts

cad2bambu checks a part in three ways while it builds it.

First, it watches every union and cut of the build123d script (the `+` and `-` operations). If an operation leaves an impossible volume, for example material that disappeared, a broken surface, or was not done, cad2bambu repeats it in another way. If that does not work either, the build stops. The error gives the line of the script that made the operation.

Second, it compares the mesh with the size and the number of bodies you asked for. The size is in millimeters. In the CLI, use `--expected-size` and `--expected-bodies` with `build`; they are optional there. In the MCP tools `build_parametric_model` and `design_and_convert_p2s`, they are required. The size tolerance is set for each side: 0.5 mm plus 0.5 % of the average side, and never more than 20 % of that side. Each expected side must be above 0 and at most 1000 mm.

Third, it measures the holes that another part goes into, such as the seat of a bearing, a magnet or a nut, and the pegs that go into another part. They can be round, hexagonal, rectangular, slots or D-shaped. It compares their sizes with the ones you asked for and rejects the part if one is off by more than 0.02 mm. The depth is that of the straight wall, without chamfers. It also compares the distances from center to center that you ask for between them, within 0.05 mm. In the CLI, use `--expected-fit` and `--expected-distance`. In the MCP tools `expected_fits` is required, with an empty list if there are no fits, and `expected_distances` is optional.

When the file is converted, cad2bambu also checks this:

- **Parts in the air.** A loose part that neither rests on the bed nor touches a part that does, directly or through others, would be printed with nothing under it. The conversion fails and names it. The check compares the boxes around the parts.
- **The recorded result.** `convert` reads the `validation.json` next to the `.3mf`. If it says that this same file did not pass, it does not slice it. If it passed, its findings are added to the warnings. A `.3mf` without that record is converted too, with a warning. If the record is damaged, the file is converted and a warning says so.

- **Missing colors.** If nothing is printed in one of the colors you asked for, nothing is delivered: the error says which one is missing.
- **Holes with a fit.** In a part with measured fits, the `.3mf` project has Bambu Studio's automatic circle compensation turned on, which corrects round vertical holes up to 50 mm. The `.gcode.3mf` already comes with it.
- **Magnets and nuts inside.** If a requested fit is closed on every side, the printer stops by itself right before covering it, so that you put in the magnet or the nut and press Resume on its screen. The result says at what height it stops. That hole is printed without supports, which could not be taken out from inside. A closed hole that lies on its side is rejected, because nothing can be put in it. cad2bambu checks that the pause is in the `.gcode.3mf`; the allowance your magnet needs depends on your printer, so try a small piece first.

Limits:

- Intersections, cuts by plane (split) and direct use of OCP are covered only by the size and body comparison.
- Bodies that only touch may be counted as one.
- Threads, curved or conical seats and angles are not measured. In a part with more than 1500 flat faces only round holes are measured.
- The model is measured, not the printed part. The real fit also depends on the material and the printer.
- A script that saves its own `.3mf` leaves no exact geometry: with requested fits, the part is rejected. It does not get the fine 0.02 mm mesh that the rest is exported with either.
- `convert` does not repeat the comparison of size, bodies and fits. That happens when the model is built.
- Always look at the views.

## Views with sizes and letters

The front, right and top views carry the size of the part and a letter on each hole and peg, with its real sizes. Equal ones share the letter and are numbered: A1, A2, A3. The result repeats the list with the center of each one.

With that you can correct by talking: "make B 2 mm wider" or "move A2 5 mm to the left". Letters are given again on every build, so always use those of the last view.

There are up to 12 letters per part, and of more than 12 equal holes only one is marked. The tilted view, the one the window shows, has no sizes.

## Output folder for each job

Each job writes into its own folder, `<output>/<name>/`. The name must be a simple name:

- Up to 80 characters.
- No `< > : " / \ | ? *`, no control characters, no `..`.
- Not starting with `-`, not starting or ending with a space, not ending with a dot.
- Not a Windows reserved name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$`, `CONOUT$`).

The full path of that folder can have up to 221 characters, or fewer if the name is longer than 5. Only one job at a time can use it: a second one fails right away.

Files in the folder:

| File | What it is for |
|---|---|
| `<name>.cad.3mf` | The generic 3MF that cad produces: the model source. It is kept apart from the project so the project never overwrites its source. `build` writes it. `convert` copies it when the input is outside the folder. |
| `validation.json` | The result of checking the model: whether it passed, and the findings. `build` writes it. `convert` copies it with the model when the input comes from another folder that has it. |
| `<name>.py` | The script, when your AI app sent the code as text. |
| `<name>.png` | Preview. An isometric view from `build`, or a plate preview taken from the project when there is none. |
| `<name>.front.png`, `<name>.right.png`, `<name>.top.png` | Extra views from `build`, with sizes and letters. They exist only when `build` made them. |
| `<name>.3mf` | The editable project for Bambu Studio: the P2S profile, the plate, the filaments and the supports it allows. |
| `<name>.gcode.3mf` | The file that is ready to print, with time and filament use. It does not hold the editable model, so that Bambu Studio opens it ready; to edit the part, open the `.3mf`. |
| `manifest.json` | Description of the job. See the next section. |

The script runs in a temporary preparation folder inside the job folder, which is removed at the end. Other files that the script writes there are delivered too, unless they use the name of a job file.

A job delivers its files together at the end. If the build or the conversion stops with an error, or you cancel, nothing new is saved and the previous files stay complete. There is one exception: in `design_and_convert_p2s`, when the model was built and only the slicing fails, the new model is saved with its `validation.json`.

A new model replaces the previous one: the old project, sliced file, manifest and views are removed. This also happens when the new model does not pass the check, because it is saved anyway, with its views and `validation.json`.

The manifest is the last file to arrive. A folder without `manifest.json` has no finished conversion. The folder can be moved or uploaded as it is, because every file is named relative to it.

## manifest.json

This is a real example with two colors (a job named `f-02`, with two small parts). The warnings come in the language you chose.

```json
{
  "schema_version": 1,
  "job_id": "0939a563-d2c6-4afa-bc42-e7d609f269f2",
  "job_name": "f-02",
  "printer": {
    "model_name": "Bambu Lab P2S",
    "nozzle_mm": 0.4,
    "plate_name": "Textured PEI Plate",
    "process_profile_name": "0.20mm Standard @BBL P2S"
  },
  "filament_colors": ["#E6194B", "#3CB44B"],
  "is_multicolor": true,
  "object_names": ["c00", "c01"],
  "bounds_mm": [28.0, 10.0, 2.6],
  "summary": {
    "estimated_seconds": 1871,
    "total_weight_grams": 8.02,
    "filament_changes": 13,
    "filaments": [
      {
        "filament_id": 1,
        "filament_type": "PLA",
        "hex_color": "#E6194B",
        "used_grams": 3.3,
        "used_meters": 1.09
      },
      {
        "filament_id": 2,
        "filament_type": "PLA",
        "hex_color": "#3CB44B",
        "used_grams": 4.72,
        "used_meters": 1.56
      }
    ],
    "warnings": [
      "2 colors and 13 filament changes: when you send the print, check that each color comes from the AMS slot where you loaded it. Of the 8.0 g, 7.5 g are spent on changing colors. Each layer with two colors is one change: if a color goes deeper than what can be seen, make it 1 mm deep and you will use less plastic and time.",
      "Sliced for Bambu PLA Basic. To print with another material, ask for it to be sliced with that one."
    ],
    "printer_model_id": "N7",
    "filament_maps": "1 1"
  },
  "files": {
    "source_3mf": "f-02.cad.3mf",
    "project_3mf": "f-02.3mf",
    "sliced_gcode_3mf": "f-02.gcode.3mf",
    "preview_png": "f-02.png",
    "extra_views": ["f-02.front.png", "f-02.right.png", "f-02.top.png"]
  }
}
```

- `job_id` identifies the job. The CLI and the MCP tools do not take one, so each conversion gets a new UUID v4.
- `files` names the files relative to the job folder. The manifest contains no absolute paths.
- `summary.filaments` gives the grams and meters used for each filament.
- `summary.warnings` holds Bambu Studio's warnings and cad2bambu's own.
- `printer_model_id` is the code of the printer: `N7` for the P2S.
- `filament_maps` has one entry per filament: the nozzle it uses. The P2S has one nozzle, so every entry is `1`.
- `schema_version` is `1`.

## Bambu project file: filament maps

In a multicolor project, `filament_map` and `filament_map_2` are written as text lists, for example `["1","2"]`, not as numbers. Bambu Studio closes when those keys hold JSON numbers, so cad2bambu writes them as text.

## Windows notifications

cad2bambu shows native Windows notifications (toasts) only in these cases:

- **Piece ready.** After a successful `convert`, `convert_to_bambu_p2s` or `design_and_convert_p2s`. Its title is "Your part is ready" in English or "Tu pieza está lista" in Spanish, and its text names the job. `build` does not notify.
- **Installation.** If a step fails, the notice names the component, or says that the installation did not finish. If requirements are still unmet when setup ends, the notice lists them.

The notice comes from "Windows PowerShell", because cad2bambu uses the system PowerShell to show it. The notice is local: a short hidden PowerShell process displays it, and cad2bambu sends no telemetry. If the notice cannot be shown, the error goes to stderr and the result of the job does not change.

To turn notifications off:

- Clear **Notifications** in the settings of the window: it turns off the one for a finished part.
- Add `--no-notify` to `install`, `setup`, `convert` or `mcp`.
- Set `CAD2BAMBU_NO_NOTIFY=1` (only the value `1` counts) for every command.

The MCP entry that `register-mcp` writes runs `cad2bambu mcp` without flags. To silence the MCP server, use the settings in the window or set `CAD2BAMBU_NO_NOTIFY=1` in the environment of the AI app.

## Environment variables

| Variable | Use |
|---|---|
| `CAD2BAMBU_CAD_EXE` | Full path to `cad.exe`, which must be version 0.11.30. If it is set and the file does not exist, or is another version, cad2bambu fails; it does not fall back to the detected copy. |
| `CAD2BAMBU_BAMBU_EXE` | Full path to Bambu Studio's executable. By default it looks in `Program Files\Bambu Studio` and in `%LOCALAPPDATA%\Programs\Bambu Studio`. |
| `CAD2BAMBU_BAMBU_PROFILES_DIR` | The `profiles\BBL` folder with the P2S profiles. By default it is `resources\profiles\BBL` next to Bambu Studio's executable. |
| `UV_INSTALL_DIR`, `UV_PYTHON_INSTALL_DIR`, `UV_TOOL_DIR`, `UV_CACHE_DIR`, `UV_TOOL_BIN_DIR` | uv's folders. cad2bambu passes them to `cad`. If they are not set, it uses the `.uv-tools`, `.uv-cache`, `.uv-python` and `.bin` folders next to `cad.exe`. `UV_INSTALL_DIR` defaults to the `bin` folder that holds `uv.exe`. |
| `CAD2BAMBU_NO_NOTIFY=1` | Turns off Windows notifications. |
| `CAD2BAMBU_LANG=es` or `en` | Sets the language. It takes priority over the saved choice. |

The installer and setup also set `CAD_TELEMETRY`, `CAD_UPDATE_CHECK` and `DO_NOT_TRACK` for cad, if they do not exist yet; see [What setup does on your PC](#what-setup-does-on-your-pc).

## Known limits

- **Logos in flat colors.** Each tone of the logo goes to the closest filament. A photo or a gradient is reduced to a few flat colors. A flat background is not printed unless you ask for it. In an SVG, text has to be turned into outlines; if it is not, save it as a PNG. Pasting the picture in the chat is not enough: give the path of the file.
- **Someone else's parts.** A STEP is changed as if the part were yours. An STL or 3MF only has triangles: it can be cut, drilled, joined and scaled, and its round holes are measured, but the radius of a curve cannot be changed. It takes up to 60,000 triangles, and a part near the limit takes about three minutes. Its colors are not kept: tell the app which ones you want. If the mesh is broken or too heavy, the error explains how to fix it in Bambu Studio.
- **Scripts run with your Windows permissions.** The protection against incomplete parts catches mistakes; it does not contain a malicious script. Only run scripts you trust. The two tools that run a script say so, and your AI app may ask for your permission each time it uses them. Codex does, depending on how its permissions are set.
- **No network paths.** The tools of the AI app reject paths that start with `\\server`: just by opening one, Windows sends that server a proof of your password. Copy the file to your PC. A network drive with a letter, such as `Z:`, is fine. The terminal commands do not check this, and a script can open any path it wants.
- **One extruder per piece.** Each piece takes one filament, the one that matches its color. There are no colors per face. If you ask for 2 or more colors, a piece with a color you did not ask for, or that the script gave no color to, is rejected. Only in a `.3mf` from elsewhere that stores no colors are they given out by order, with a warning.
- **One plate only.** The pieces keep the position they have in the design, relative to each other. If the whole set starts above the bed, it is lowered to rest on it. So the whole design must fit on one P2S plate (256 × 256 × 256 mm). With 2 or more colors, the purge tower needs room too. If something does not fit, `build` rejects it and `convert` does not slice it. A `.3mf` from another source, without `validation.json`, is arranged by the slicer: it may turn it or lower it to the bed, and a warning says so.
- **Color changes use plastic.** Each layer with two colors is one change, and the result says how many grams they take. A color only as deep as what can be seen uses less. On a 60 × 40 × 10 mm plate, a stripe that goes all the way through takes the sliced file to 40 g and 1 h 49 min; at 0.6 mm deep it stays at 13 g and 27 min.
- **No printer connection.** cad2bambu does not send anything to the printer. It does not use LAN, MQTT, FTP, Bambu Cloud or MakerWorld. Sending the files to the printer is up to you.
- **Only the P2S.** The profile is the Bambu Lab P2S with a 0.4 mm nozzle. Only Windows 10/11 x64 is supported.
- **One material per part.** All the colors of a part use the same material.
- **No physical tests.** This repository has no tests against a real P2S.
- **Uninstall leaves some things.** It keeps `~/.cache/cad`, any skill you changed and any file it could not read. See [Uninstall](#uninstall).

## For developers

Requirements: the Rust toolchain pinned in `rust-toolchain.toml`, and for the installer, Inno Setup 7 and Bambu Studio installed.

- `cargo xtask check`: checks the repository rules (required files, dependency versions and comments), then runs `cargo fmt --check`, `cargo clippy --workspace --all-targets` and `cargo test --workspace`.
- `cargo xtask dist`: runs `check`, then builds the release `cad2bambu.exe` and `cad2bambu-panel.exe` with the static C runtime into `dist\`, replacing local paths with fixed names, and writes `dist\THIRD_PARTY_LICENSES.txt`. It fails if a binary still needs `VCRUNTIME140.dll`, if it holds your user folder, user name or repository path, or if a linked crate ships no license text.
- `cargo xtask installer`: runs `dist`, then the tests with the real `cad` and Bambu Studio, then the install, update and uninstall tests in temporary folders. Only if they pass does it compile `installer\cad2bambu.iss` with Inno Setup 7 into `dist\installer\cad2bambu-setup-0.7.0-x64.exe`. `cargo xtask installer --fast` uses faster compression.
- `cargo xtask sign`: signs that installer with [minisign](https://jedisct1.github.io/minisign/) 2 and writes `cad2bambu-setup-0.7.0-x64.exe.minisig` next to it. It fails if the signature does not belong to `installer\cad2bambu.pub`, the key the window carries. Both files are published together: without the second one, the window does not install that version. It needs `CAD2BAMBU_MINISIGN_EXE` and `CAD2BAMBU_SIGNING_KEY`, the paths of `minisign.exe` and of the private key, which is never stored in the repository.

`cargo xtask installer` needs these variables:

- `CAD2BAMBU_UV_EXE`: path to `uv.exe` 0.14.0. The task checks its version with `uv --version`.
- `CAD2BAMBU_CAD_EXE`: path to `cad.exe` 0.11.30, for the real tests. The task checks its version.
- `CAD2BAMBU_ISCC`: optional path to `ISCC.exe`. Without it, the task looks in `%LOCALAPPDATA%\Programs\Inno Setup 7`, `Program Files` and `Program Files (x86)`.

Build output goes to cargo's usual `target/` folder. Set `CARGO_TARGET_DIR` to use another one.

## Licenses

- **cad2bambu:** MIT. See [LICENSE](../LICENSE).
- **text-to-cad (`cad` 0.11.30):** MIT, by Thompson Labs LLC. It runs as an external command-line program.
- **uv 0.14.0:** MIT or Apache-2.0, by Astral Software Inc. and OpenAI. It is included unmodified in `bin\`.
- **Rust libraries:** linked into `cad2bambu.exe` and `cad2bambu-panel.exe`. Their license texts are in `THIRD_PARTY_LICENSES.txt`, next to them.
- **Bambu Studio:** not included. Install it yourself, or let setup install it with winget after you confirm.

See [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md) for the full notices.

cad2bambu is an independent project. It is not affiliated with, endorsed by or sponsored by Bambu Lab, Anthropic, OpenAI or Google.
