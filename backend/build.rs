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

fn collect_maps(root: &Path, public_only: bool) -> io::Result<Vec<String>> {
    let schedule = root.join("schedule.json");
    let mut assets = vec![format!(
        "    (\"/schedule.json\", include_bytes!({schedule:?})),"
    )];
    for entry in fs::read_dir(root)? {
        let dir = entry?;
        let name = dir.file_name();
        let year = name.to_string_lossy();
        if !dir.file_type()?.is_dir()
            || year.len() != 4
            || !year.bytes().all(|b| b.is_ascii_digit())
        {
            continue;
        }
        for entry in fs::read_dir(dir.path())? {
            let file = entry?;
            let path = file.path();
            if !file.file_type()?.is_file() || path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let map: serde_json::Value = serde_json::from_slice(&fs::read(&path)?)?;
            if public_only && map["publishable"].as_bool() != Some(true) {
                continue;
            }
            let url = format!("/{year}/{}", file.file_name().to_string_lossy());
            assets.push(format!("    ({url:?}, include_bytes!({path:?})),"));
        }
    }
    assets.sort_unstable();
    Ok(assets)
}

fn main() -> io::Result<()> {
    println!("cargo:rerun-if-changed=build.rs");
    let maps = Path::new(env!("CARGO_MANIFEST_DIR")).join("../data/maps");
    println!("cargo:rerun-if-changed={}", maps.display());
    let output = env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("missing OUT_DIR"))?;
    let map_assets = collect_maps(&maps, env::var_os("CARGO_FEATURE_PUBLIC_MAPS").is_some())?;
    fs::write(
        Path::new(&output).join("map_assets.rs"),
        format!("&[\n{}\n]\n", map_assets.join("\n")),
    )?;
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
    fs::write(
        Path::new(&output).join("web_assets.rs"),
        format!("&[\n{}\n]\n", assets.join("\n")),
    )
}
