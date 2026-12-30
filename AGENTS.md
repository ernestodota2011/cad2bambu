# cad2bambu — Guía para colaborar

## Qué es

Paquete local para Windows 10/11 x64 (servidor MCP por `stdio`, CLI e instalador todo en uno) que conecta las apps de escritorio y CLIs de Claude, OpenAI/Codex y Antigravity con `text-to-cad` (CLI aislado), valida la geometría y entrega para la **Bambu Lab P2S** el proyecto `.3mf` (1 y varios colores) y el archivo laminado `.gcode.3mf`. No se conecta a la impresora ni pide credenciales: Bambu Handy y la nube quedan como están.

## Reglas técnicas y de seguridad

- `unsafe` está prohibido (`unsafe_code = "forbid"`), y los avisos de rustc y de Clippy cuentan como errores.
- Cero credenciales de usuario o de impresora, y sin conexión con la impresora.
- No se instalan plugins de `text-to-cad` en los clientes de agentes, y `cad-skill` está prohibido.
- La telemetría y las actualizaciones automáticas de `cad` quedan apagadas.
- El enlace `view:` que imprime `cad` lleva el token de su servidor: no lo muestres ni lo guardes en registros.
- `install`, `setup` y `register-mcp` escriben en la configuración real de las apps de IA. En las pruebas usa carpetas temporales.
- Solo versiones estables: ninguna dependencia ni componente empaquetado puede ser `alpha`, `beta`, `rc` o `dev`.
- El ejecutable de release no puede llevar datos de la máquina que lo compila; `cargo xtask dist` lo comprueba.
- Escribe comentarios solo para explicar un motivo que no se deduzca del propio código.

## Compilar y verificar

- El toolchain está fijado en `rust-toolchain.toml`.
- Antes de integrar, `cargo xtask check` debe pasar.
- `cargo xtask dist` compila el ejecutable de release y `cargo xtask installer` genera el instalador; los requisitos están en el [manual](docs/manual.es.md#para-desarrolladores).
- La salida de compilación va a `target/`. Define `CARGO_TARGET_DIR` si quieres usar otra carpeta.

## Cómo proponer un cambio

Crea tu rama desde `dev` y abre el pull request contra `dev`. `main` solo recibe lo que ya está verificado en `dev`.
