//! Checks that the runtime component, which the host embeds, is built.

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let wasm = "../../build/dcb-runtime.wasm";
    println!("cargo:rerun-if-changed={wasm}");
    if !std::path::Path::new(wasm).exists() {
        return Err("build/dcb-runtime.wasm is missing: run `npm install && npm run build` in the repository root first".into());
    }
    Ok(())
}
