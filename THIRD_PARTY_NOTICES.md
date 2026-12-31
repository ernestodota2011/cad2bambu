# Third-Party Notices

`cad2bambu` is licensed under the [MIT License](LICENSE). It runs the tools in entries 1 to 4 as separate command-line processes, without modifying them or linking their code into `cad2bambu.exe` or `cad2bambu-panel.exe`. The libraries in entry 5 are linked into them.

1. **text-to-cad (`cad` `0.11.30`)**
   - **License:** MIT License
   - **Copyright:** Copyright (c) 2026 Thompson Labs LLC
   - **Source:** `https://github.com/earthtojake/text-to-cad`
   - **Integration:** Invoked solely as an isolated command-line executable (`cad.exe`) inside dedicated tool/cache directories (`UV_TOOL_DIR`, `UV_CACHE_DIR`, `UV_TOOL_BIN_DIR`) with telemetry and auto-update checks disabled (`cad telemetry off`, `cad update auto off`, `CAD_TELEMETRY=0`, `CAD_UPDATE_CHECK=0`, `DO_NOT_TRACK=1`). Agent plugins and the separate `cad-skill` package are explicitly excluded.

2. **OrcaSlicer (`v2.5.5` portable)**
   - **License:** GNU Affero General Public License v3.0 (`AGPL-3.0`)
   - **Source:** `https://github.com/OrcaSlicer/OrcaSlicer` (release `https://github.com/OrcaSlicer/OrcaSlicer/releases/tag/v2.5.5`)
   - **Corresponding source:** `https://github.com/OrcaSlicer/OrcaSlicer/archive/refs/tags/v2.5.5.zip`
   - **Integration:** The installer bundles the official Windows x64 portable package (`OrcaSlicer_Windows_V2.5.5_x64_portable.zip`, SHA-256 `19c4abb7d29fc779bdd40c5cd3c2e2ec4b9f02dec4ca3f14325f6677e58a4a3e`) without modification, in its own `orca-slicer\` directory together with its `LICENSE.txt`, and invokes it solely as a separate command-line process (`orca-slicer.exe`) for headless multi-color slicing.

3. **uv (`0.14.0`)**
   - **License:** MIT License or Apache License 2.0, at your option
   - **Copyright:** Copyright (c) 2025-2026 Astral Software Inc.; Copyright (c) 2026 OpenAI
   - **Source:** `https://github.com/astral-sh/uv` (release `https://github.com/astral-sh/uv/releases/tag/0.14.0`)
   - **Integration:** The installer bundles the official Windows x64 `uv.exe` without modification, in `bin\`; it installs and runs `cad`. Both license texts are in `THIRD_PARTY_LICENSES.txt`.

4. **Bambu Studio (`v02.09.02.65` or newer stable)**
   - **Developer:** Bambu Lab
   - **Source:** `https://github.com/bambulab/BambuStudio`
   - **Integration:** Not bundled inside `cad2bambu`; detected from the user's official Windows installation (or installed from Bambu Lab's official distribution channel only after explicit user confirmation).

5. **Rust libraries linked into `cad2bambu.exe` and `cad2bambu-panel.exe`**
   - The Rust standard library and the crates pinned in `Cargo.lock` that are compiled into the Windows x64 build are statically linked into the executables.
   - Their license and notice texts, together with uv's, are in `THIRD_PARTY_LICENSES.txt`. `cargo xtask dist` generates it and the installer places it next to them.
   - Direct and transitive Rust crate dependencies declared in `Cargo.toml` and pinned in `Cargo.lock` remain under their respective open-source licenses.
   - `sys-locale` `0.3.2` (reads the Windows display language): MIT License or Apache License 2.0, Copyright (c) 2021 1Password, `https://github.com/1Password/sys-locale`.

---

*Independent project: `cad2bambu` is not affiliated with, endorsed by, or sponsored by Bambu Lab, Anthropic, OpenAI, or Google.*
