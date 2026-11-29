use std::fs;
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;

use super::{CircuitLayout, CircuitLayoutQuery, MAX_BYTES};

const MAX_FILES: usize = 64;

pub(super) fn directory() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    let root = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    #[cfg(not(target_os = "windows"))]
    let root = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")));
    root.map(|root| root.join("pit-wall").join("circuit-layouts-v1"))
}

#[derive(Serialize, Deserialize)]
struct Stored {
    query: CircuitLayoutQuery,
    layout: CircuitLayout,
}

fn filename(query: &CircuitLayoutQuery) -> String {
    format!("layout-{}-{}.json", query.year, query.circuit_key)
}

pub(super) fn load(dir: &Path, query: &CircuitLayoutQuery) -> Option<(CircuitLayout, Duration)> {
    let file = fs::File::open(dir.join(filename(query))).ok()?;
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
        return None;
    }
    let cached: Stored = serde_json::from_reader(BufReader::new(file)).ok()?;
    if &cached.query != query
        || cached.layout.circuit_key != query.circuit_key
        || !(2018..=query.year).contains(&cached.layout.source_year)
        || cached
            .layout
            .layout_year
            .is_some_and(|year| year > query.year)
    {
        return None;
    }
    Some((
        cached.layout,
        meta.modified().ok()?.elapsed().unwrap_or(Duration::MAX),
    ))
}

pub(super) fn save(dir: &Path, query: CircuitLayoutQuery, layout: CircuitLayout) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(filename(&query));
    let mut temp = NamedTempFile::new_in(dir)?;
    serde_json::to_writer(temp.as_file_mut(), &Stored { query, layout })?;
    temp.as_file_mut().flush()?;
    temp.persist(path)?;
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let ours = name
            .strip_prefix("layout-")
            .and_then(|s| s.strip_suffix(".json"))
            .and_then(|s| s.split_once('-'))
            .is_some_and(|(y, k)| y.parse::<u32>().is_ok() && k.parse::<u32>().is_ok());
        if ours && entry.file_type()?.is_file() {
            files.push((
                entry
                    .metadata()?
                    .modified()
                    .unwrap_or(SystemTime::UNIX_EPOCH),
                entry.path(),
            ));
        }
    }
    files.sort_unstable();
    let surplus = files.len().saturating_sub(MAX_FILES);
    for (_, old) in files.into_iter().take(surplus) {
        fs::remove_file(old)?;
    }
    Ok(())
}
