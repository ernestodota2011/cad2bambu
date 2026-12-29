[English](README.md) · [Español](README.es.md)

# cad2bambu

cad2bambu is a local tool for Windows. It connects Claude, ChatGPT/Codex and Google Antigravity to [text-to-cad](https://github.com/earthtojake/text-to-cad) (`cad` 0.11.30). It turns a parametric part into a Bambu Lab P2S project (`.3mf`) and a sliced file (`.gcode.3mf`). It does not connect to the printer, does not ask for its IP or access code, and does not use Bambu Cloud.

![Rust 1.101.0](https://img.shields.io/badge/Rust-1.101.0-orange?logo=rust)
![Windows 10/11 x64](https://img.shields.io/badge/Windows-10%2F11_x64-0078D6?logo=windows)
![License MIT](https://img.shields.io/badge/License-MIT-green)

![Bambu Studio with a two-color part prepared for the Bambu Lab P2S](docs/assets/bambu-studio-p2s-two-color.png)

*Bambu Studio with a two-color part prepared for the Bambu Lab P2S (0.4 mm nozzle, Textured PEI Plate).*

## Contents

- [What it does](#what-it-does)
- [Requirements](#requirements)
- [Install](#install)
- [Language](#language)
- [Using it](#using-it)
- [Protection against incomplete parts](#protection-against-incomplete-parts)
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
2. Packs the model into a P2S project with the flattened Bambu Lab P2S profile: 0.4 mm nozzle, Textured PEI Plate, `0.20mm Standard @BBL P2S` process and `Bambu PLA Basic @BBL P2S` filament.
3. Slices it. With 1 color, Bambu Studio's command-line slicer makes the file. With 2 or more colors, Bambu Studio places the whole design on the bed with a purge tower and OrcaSlicer 2.5.5 slices it headless.
4. Offers the same work as a CLI and as a stdio MCP server with four tools.

```mermaid
flowchart LR
    U["Claude, ChatGPT/Codex or Antigravity"] -->|"MCP stdio"| M["cad2bambu mcp"]
    C["cad2bambu CLI"] --> CORE["cad2bambu-core"]
    M --> CORE
    CORE -->|"build"| CAD["cad 0.11.30"]
    CAD -->|"<name>.cad.3mf + PNG views"| CORE
    CORE -->|"1 color: Bambu Studio CLI"| BS["<name>.3mf + <name>.gcode.3mf"]
    CORE -->|"2+ colors: Bambu Studio CLI, then OrcaSlicer 2.5.5"| ORCA["<name>.3mf + <name>.gcode.3mf"]
```

## Requirements

Windows 10 or 11 x64, with at least 2.5 GiB free on the drive where cad2bambu is installed. `cad2bambu doctor` checks these six items:

1. Windows 10/11 x64 and free disk space.
2. Microsoft Visual C++ 2015–2022 Redistributable (x64).
3. At least one supported AI app or CLI: Claude Desktop, Claude Code CLI, ChatGPT Desktop, Codex CLI, Antigravity App or the `agy` CLI.
4. Bambu Studio installed, with the P2S machine profile (`Bambu Lab P2S 0.4 nozzle.json`).
5. Bambu Studio's first-run guide finished.
6. The tools it uses present in the install folder: OrcaSlicer 2.5.5 and uv 0.14.0 come with the installer; `cad2bambu setup` downloads cad 0.11.30.

## Install

### What the installer contains

- `cad2bambu.exe`.
- OrcaSlicer 2.5.5 portable, in `orca-slicer\`, unmodified, with its `LICENSE.txt` (AGPLv3).
- uv 0.14.0, in `bin\uv.exe`.
- `LICENSE`, `THIRD_PARTY_NOTICES.md` and `THIRD_PARTY_LICENSES.txt` (license texts of uv and of the Rust libraries in `cad2bambu.exe`).

It does not contain Bambu Studio or the AI apps. The installer asks for the language, can add cad2bambu to your user PATH, and offers the AI apps (unchecked by default). At the end it offers to run `cad2bambu setup` in a console window, checked by default, so you can see the remaining steps.

The installer runs without administrator rights.

### What setup does on your PC

`cad2bambu setup` (also `cad2bambu install`):

- Checks the six requirements. Missing items are installed after you confirm, with winget or the official install scripts. By confirming, you accept the license agreements of those programs and of winget; the installer does the same for the AI apps you check. When something must be done by hand, it prints the steps and the official link.
- Installs cad 0.11.30 in `tools\cad\` with uv. uv downloads a managed Python 3.14 into that folder. The `cad.exe` launcher goes in `tools\cad\.bin\`. This step also asks for confirmation.
- Turns off cad's telemetry and automatic updates (`cad telemetry off`, `cad update auto off`).
- Sets three variables for your Windows user: `CAD_TELEMETRY=0`, `CAD_UPDATE_CHECK=0` and `DO_NOT_TRACK=1`. The installer writes the same three values; it writes `DO_NOT_TRACK` only when it was not already set, so the uninstaller does not delete a value that another program needs.
- Registers the MCP server (`cad2bambu mcp`) in the config files of the detected AI apps. Existing servers and comments in those files are kept. It also installs the `cad2bambu` skill in `~/.claude/skills`, `~/.agents/skills` or `~/.gemini/config/skills`, depending on the apps it detects. A folder you created or changed is left alone.

### Internet and first use

Installing needs internet, because uv downloads Python 3.14 and cad's dependencies. Right after cad is installed, setup downloads cad's environment, about 240 MB. It asks first, unless you pass `--yes`. If you do not confirm, or the download fails, cad downloads it the first time you ask for a model. That first request is slower; cad2bambu waits up to 30 minutes for it.

### Uninstall

The uninstaller removes the program folder, `tools\cad\`, the PATH entry and the three variables that the installer created. It also removes the `cad2bambu` entries and the skill. It leaves a skill you changed, and any file it could not read, and tells you which.

It does not remove `~/.cache/cad`, cad's cache folder. The uninstaller leaves it because another cad installation may use it.

## Language

The installer asks for English or Spanish and saves the choice in `config.json`, next to `cad2bambu.exe`. To change it later, run `cad2bambu language es` or `cad2bambu language en`. Without a value, `cad2bambu language` shows the active language and where it comes from. The variable `CAD2BAMBU_LANG=es` or `CAD2BAMBU_LANG=en` takes priority over the saved choice. If there is no choice, cad2bambu uses Spanish when Windows is set to Spanish and English otherwise. After changing the language, restart your AI app so that the MCP server picks it up.

## Using it

### Connect your AI app

| Family | App or CLI | Where cad2bambu registers the server |
|---|---|---|
| Claude | Claude Desktop | `%USERPROFILE%\.claude.json` and `claude_desktop_config.json` (standard and MSIX) |
| Claude | Claude Code CLI | `%USERPROFILE%\.claude.json` |
| OpenAI | ChatGPT Desktop and Codex Desktop | `%USERPROFILE%\.codex\config.toml` |
| OpenAI | Codex CLI | `%USERPROFILE%\.codex\config.toml` |
| Google | Antigravity App and `agy` CLI | `%USERPROFILE%\.gemini\config\mcp_config.json` |

Run `cad2bambu register-mcp` after installing a new AI app.

### Commands

| Command | What it does |
|---|---|
| `cad2bambu doctor [--json]` | Checks the six requirements and the toolchain. |
| `cad2bambu install [--yes] [--no-notify]` | Checks, installs what is missing and registers the MCP server. `--yes` skips the confirmation. |
| `cad2bambu setup [--yes] [--no-notify]` | Same as `install`. The installer runs it at the end. |
| `cad2bambu register-mcp [--exe <path>]` | Registers the MCP server in the AI apps it detects. |
| `cad2bambu build --script <file.py> --out <dir> [--name <name>] [--expected-size <X,Y,Z>] [--expected-bodies <N>] [--json]` | Runs a build123d/cad script, writes the PNG views and checks the bed. With the size in millimeters and the number of separate bodies you want, it also rejects a part that came out different. |
| `cad2bambu convert --input <file.3mf> --out <dir> --colors <#RRGGBB,...> [--name <name>] [--layer-height <mm>] [--json] [--no-notify]` | Packs the `.3mf` as a P2S project and slices it. |
| `cad2bambu filaments [N]` | Shows how many filaments you can load, or saves it (1 to 20) as `filament_slots` in `config.json`; 8 by default. A conversion that asks for more colors is delivered with a warning, and one with more than 20 is rejected. |
| `cad2bambu mcp [--no-notify]` | Starts the stdio MCP server. |
| `cad2bambu language [es\|en]` | Shows the active language and where it comes from. With `es` or `en`, saves that language in `config.json`. |
| `cad2bambu help`, `cad2bambu version` | Shows the help or the version. |

Colors are written as `#RRGGBB`, one per filament. Use one color for a single-color part and two or more for a multicolor part.

With a single AMS of 4 slots, run `cad2bambu filaments 4`.

### MCP tools

When an AI app connects, it sees four tools:

- `check_environment`: checks Windows, the slicers and the P2S profile.
- `build_parametric_model`: builds the model with cad, checks the bed and returns the four views as images, so the AI can see the part.
- `convert_to_bambu_p2s`: packs an existing `.3mf` as the P2S project and slices it.
- `design_and_convert_p2s`: builds and validates the script and, only if it passes and fits the 256 × 256 mm bed, produces the project and the sliced file. If validation fails, it returns the findings without slicing. Both cases include the four views.

The views are part of the answer to your AI app, so they go to its AI service like the rest of the chat. If they are too large for one answer, or a file cannot be read, the answer gives the path of each missing view.

## Protection against incomplete parts

cad2bambu checks a part in two ways while it builds it.

First, it watches every union and cut of the build123d script (the `+` and `-` operations). If an operation leaves an impossible volume, for example material that disappeared, or a broken surface, the build stops. The error gives the line of the script that made the operation.

Second, it compares the mesh with the size and the number of bodies you asked for. The size is in millimeters. In the CLI, use `--expected-size` and `--expected-bodies` with `build`; they are optional there. In the MCP tools `build_parametric_model` and `design_and_convert_p2s`, they are required. The size tolerance is 0.5 mm plus 0.5 % of the average side.

Limits:

- Intersections, cuts by plane (split) and direct use of OCP are covered only by the size and body comparison.
- Bodies that only touch may be counted as one.
- `convert` does not validate the design again. It slices the `.3mf` it receives, so do not convert a model that was rejected.
- Always look at the views.

## Output folder for each job

Each job writes into its own folder, `<output>/<name>/`. The name must be a simple name:

- Up to 80 characters.
- No `< > : " / \ | ? *`, no control characters, no `..`.
- Not starting with `-`, not starting or ending with a space, not ending with a dot.
- Not a Windows reserved name (`CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9`, `LPT1`–`LPT9`, `CONIN$`, `CONOUT$`).

Files in the folder:

| File | What it is for |
|---|---|
| `<name>.cad.3mf` | The generic 3MF that cad produces: the model source. It is kept apart from the project so the project never overwrites its source. `build` writes it. `convert` copies it when the input is outside the folder. |
| `<name>.png` | Preview. An isometric view from `build`, or a plate preview taken from the project when there is none. |
| `<name>.front.png`, `<name>.right.png`, `<name>.top.png` | Extra views from `build`. They exist only when `build` made them. |
| `<name>.3mf` | The P2S project for Bambu Studio: the P2S profile, the plate and the filaments. |
| `<name>.gcode.3mf` | The sliced file, with time, filament use and warnings. With 2 or more colors OrcaSlicer makes it, and Bambu Studio can warn about replaced values and customized presets when it opens the file. To review or edit the part, open the `.3mf`. |
| `manifest.json` | Description of the job. See the next section. |

The manifest is written last. A folder without `manifest.json` is incomplete. The folder can be moved or uploaded as it is, because every file is named relative to it.

## manifest.json

This is an abbreviated real example (`dos_colores`, two colors). The real file has more filaments and warnings.

```json
{
  "schema_version": 1,
  "job_id": "f09ac4c5-12af-4d6d-b17f-46dffe7130e7",
  "job_name": "dos_colores",
  "printer": {
    "model_name": "Bambu Lab P2S",
    "nozzle_mm": 0.4,
    "plate_name": "Textured PEI Plate",
    "process_profile_name": "0.20mm Standard @BBL P2S"
  },
  "filament_colors": ["#4A6FA5", "#D9822B"],
  "is_multicolor": true,
  "object_names": ["caja", "tapa"],
  "bounds_mm": [114.0, 35.0, 15.0],
  "summary": {
    "estimated_seconds": 5098,
    "total_weight_grams": 23.24,
    "filament_changes": 40,
    "filaments": [
      {
        "filament_id": 1,
        "filament_type": "PLA",
        "hex_color": "#4A6FA5",
        "used_grams": 12.82,
        "used_meters": 4.23
      }
    ],
    "warnings": [
      "printer_model_id is empty in slice_info.config: Bambu Studio and OrcaSlicer do not fill it in from the command line. Check that the selected printer is the Bambu Lab P2S."
    ],
    "printer_model_id": "",
    "filament_maps": "1"
  },
  "files": {
    "source_3mf": "dos_colores.cad.3mf",
    "project_3mf": "dos_colores.3mf",
    "sliced_gcode_3mf": "dos_colores.gcode.3mf",
    "preview_png": "dos_colores.png",
    "extra_views": [
      "dos_colores.front.png",
      "dos_colores.right.png",
      "dos_colores.top.png"
    ]
  }
}
```

- `job_id` identifies the job. The CLI and the MCP tools do not take one, so each conversion gets a new UUID v4.
- `files` names the files relative to the job folder. The manifest contains no absolute paths.
- `summary.filaments` gives the grams and meters used for each filament.
- `summary.warnings` holds the slicers' warnings and cad2bambu's own.
- `printer_model_id` can be empty. The command-line slicers do not fill it in, and cad2bambu warns about it.
- `schema_version` is `1`.

## Bambu project file: filament maps

In a multicolor project, `filament_map` and `filament_map_2` are written as text lists, for example `["1","2"]`, not as numbers. Bambu Studio closes when those keys hold JSON numbers, so cad2bambu writes them as text.

## Windows notifications

cad2bambu shows native Windows notifications (toasts) only in these cases:

- **Piece ready.** After a successful `convert`, `convert_to_bambu_p2s` or `design_and_convert_p2s`. Its title is "Your part is ready" in English or "Tu pieza está lista" in Spanish, and its text names the job. `build` does not notify.
- **Installation.** If a step fails, the notice names the component, or says that the installation did not finish. If requirements are still unmet when setup ends, the notice lists them.

The notice comes from "Windows PowerShell", because cad2bambu uses the system PowerShell to show it. The notice is local: a short hidden PowerShell process displays it, and cad2bambu sends no telemetry. If the notice cannot be shown, the error goes to stderr and the result of the job does not change.

To turn notifications off:

- Add `--no-notify` to `install`, `setup`, `convert` or `mcp`.
- Or set `CAD2BAMBU_NO_NOTIFY=1` (only the value `1` counts) for every command.

The MCP entry that `register-mcp` writes runs `cad2bambu mcp` without flags. To silence the MCP server, set `CAD2BAMBU_NO_NOTIFY=1` in the environment of the AI app.

## Environment variables

| Variable | Use |
|---|---|
| `CAD2BAMBU_CAD_EXE` | Full path to `cad.exe`. If it is set and the file does not exist, cad2bambu fails; it does not fall back to the detected copy. |
| `CAD2BAMBU_BAMBU_EXE` | Full path to Bambu Studio's executable. By default it looks in `Program Files\Bambu Studio` and in `%LOCALAPPDATA%\Programs\Bambu Studio`. |
| `CAD2BAMBU_BAMBU_PROFILES_DIR` | The `profiles\BBL` folder with the P2S profiles. By default it is `resources\profiles\BBL` next to Bambu Studio's executable. |
| `CAD2BAMBU_ORCA_EXE` | Full path to `orca-slicer.exe`. By default it is in `<install>\orca-slicer\`. |
| `UV_INSTALL_DIR`, `UV_PYTHON_INSTALL_DIR`, `UV_TOOL_DIR`, `UV_CACHE_DIR`, `UV_TOOL_BIN_DIR` | uv's folders. cad2bambu passes them to `cad`. If they are not set, it uses the `.uv-tools`, `.uv-cache`, `.uv-python` and `.bin` folders next to `cad.exe`. `UV_INSTALL_DIR` defaults to the `bin` folder that holds `uv.exe`. |
| `CAD2BAMBU_NO_NOTIFY=1` | Turns off Windows notifications. |
| `CAD2BAMBU_LANG=es` or `en` | Sets the language. It takes priority over the saved choice. |

The installer also sets `CAD_TELEMETRY`, `CAD_UPDATE_CHECK` and `DO_NOT_TRACK` for cad; see [What setup does on your PC](#what-setup-does-on-your-pc).

## Known limits

- **Scripts run with your Windows permissions.** The protection against incomplete parts catches mistakes; it does not contain a malicious script. Only run scripts you trust.
- **One extruder per piece.** Each piece takes one filament, the one that matches its color. There are no colors per face. A piece without a matching color gets one by order, and cad2bambu warns about it.
- **One plate only.** The pieces are printed where the design puts them, height included, so the whole design must fit on one P2S plate (256 × 256 × 256 mm). With 2 or more colors, the purge tower needs room too. If something does not fit, the conversion fails.
- **No printer connection.** cad2bambu does not send anything to the printer. It does not use LAN, MQTT, FTP, Bambu Cloud or MakerWorld. Sending the files to the printer is up to you.
- **Only the P2S.** The profile is the Bambu Lab P2S with a 0.4 mm nozzle. Only Windows 10/11 x64 is supported.
- **Multicolor weight.** OrcaSlicer 2.5.5 estimates the multicolor file, and its purge estimate can differ from Bambu Studio's. Check the estimate in Bambu Studio before printing.
- **No physical tests.** This repository has no tests against a real P2S.
- **Uninstall leaves some things.** It keeps `~/.cache/cad`, any skill you changed and any file it could not read. See [Uninstall](#uninstall).

## For developers

Requirements: the Rust toolchain pinned in `rust-toolchain.toml`, and for the installer, Inno Setup 7.

- `cargo xtask check`: checks the repository rules (required files, dependency versions and comments), then runs `cargo fmt --check`, `cargo clippy --workspace --all-targets` and `cargo test --workspace`.
- `cargo xtask dist`: runs `check`, then builds the release `cad2bambu.exe` with the static C runtime into `dist\cad2bambu.exe`, replacing local paths with fixed names, and writes `dist\THIRD_PARTY_LICENSES.txt`. It fails if the binary still needs `VCRUNTIME140.dll`, if it holds your user folder, user name or repository path, or if a linked crate ships no license text.
- `cargo xtask installer`: runs `dist`, then compiles `installer\cad2bambu.iss` with Inno Setup 7 into `dist\installer\cad2bambu-setup-0.1.0-x64.exe`. `cargo xtask installer --fast` uses faster compression.

`cargo xtask installer` needs these variables:

- `CAD2BAMBU_ORCA_DIR`: folder with OrcaSlicer 2.5.5 portable. It must contain `orca-slicer.exe`, `vcruntime140.dll` and `LICENSE.txt`.
- `CAD2BAMBU_UV_EXE`: path to `uv.exe` 0.14.0. The task checks its version with `uv --version`.
- `CAD2BAMBU_ISCC`: optional path to `ISCC.exe`. Without it, the task looks in `%LOCALAPPDATA%\Programs\Inno Setup 7`, `Program Files` and `Program Files (x86)`.

Build output goes to cargo's usual `target/` folder. Set `CARGO_TARGET_DIR` to use another one.

## Licenses

- **cad2bambu:** MIT. See [LICENSE](LICENSE).
- **text-to-cad (`cad` 0.11.30):** MIT, by Thompson Labs LLC. It runs as an external command-line program.
- **OrcaSlicer 2.5.5:** AGPLv3. It is included unmodified in its own folder, with its `LICENSE.txt`. It runs as an external program. Source code: [OrcaSlicer 2.5.5](https://github.com/OrcaSlicer/OrcaSlicer/tree/v2.5.5).
- **uv 0.14.0:** MIT or Apache-2.0, by Astral Software Inc. and OpenAI. It is included unmodified in `bin\`.
- **Rust libraries:** linked into `cad2bambu.exe`. Their license texts are in `THIRD_PARTY_LICENSES.txt`, next to it.
- **Bambu Studio:** not included. Install it yourself, or let setup install it with winget after you confirm.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for the full notices.

cad2bambu is an independent project. It is not affiliated with, endorsed by or sponsored by Bambu Lab, Anthropic, OpenAI or Google.
