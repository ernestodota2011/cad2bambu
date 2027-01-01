fn main() {
    println!("cargo::rerun-if-changed=icons/icon.ico");
    let version = env!("CARGO_PKG_VERSION");
    let numbers = version.replace('.', ",");
    embed_resource::compile(
        "panel.rc",
        [
            format!("VERSION=\"{version}\""),
            format!("NUMBERS={numbers},0"),
        ],
    )
    .manifest_required()
    .expect("Windows necesita el icono y la versión");
}
