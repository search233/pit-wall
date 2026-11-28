use std::{env, fs, io, path::Path};

fn collect_assets(directory: &Path, root: &Path, assets: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let path = entry.path();
        if kind.is_dir() {
            collect_assets(&path, root, assets)?;
        } else if kind.is_file() {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?;
            let url = format!("/{}", relative.to_string_lossy().replace('\\', "/"));
            assets.push(format!("    ({url:?}, include_bytes!({path:?})),"));
        }
    }
    Ok(())
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var_os("CARGO_FEATURE_PORTABLE").is_none() {
        return Ok(());
    }
    let dist = Path::new(env!("CARGO_MANIFEST_DIR")).join("../frontend/dist");
    println!("cargo:rerun-if-changed={}", dist.display());
    if !dist.join("index.html").is_file() {
        return Err(io::Error::other(
            "build the frontend with npm run build before enabling the portable feature",
        ));
    }
    let mut assets = Vec::new();
    collect_assets(&dist, &dist, &mut assets)?;
    assets.sort_unstable();
    let output = env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?;
    fs::write(
        Path::new(&output).join("web_assets.rs"),
        format!("&[\n{}\n]\n", assets.join("\n")),
    )
}
