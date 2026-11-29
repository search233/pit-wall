use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use ring::digest;
use serde::Deserialize;
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::Write,
    path::Path,
};
use tempfile::NamedTempFile;

use super::model::{MapPackage, Schedule};

const MAX_BLOB: usize = 256 * 1024;
const MAX_ENTRIES: usize = 384;
const MAX_CATALOG: usize = 12 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Blob {
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Release {
    year: u16,
    circuit_key: u32,
    revision: String,
    effective_from: DateTime<Utc>,
    sha256: String,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
struct Hold {
    year: u16,
    circuit_key: u32,
    base_revision: String,
    effective_from: DateTime<Utc>,
    all_geometry: bool,
    flag_zones: Option<Vec<u16>>,
    source: String,
}

#[derive(Clone, Debug, Deserialize)]
struct Manifest {
    schema_version: u8,
    generated_at: DateTime<Utc>,
    schedule: Blob,
    maps: Vec<Release>,
    #[serde(default)]
    holds: Vec<Hold>,
}

impl Manifest {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let m: Self = serde_json::from_slice(bytes)?;
        ensure!(
            m.schema_version == 1 && m.maps.len() <= MAX_ENTRIES,
            "unsupported catalog"
        );
        let mut ids = HashSet::new();
        let mut times = HashSet::new();
        for r in &m.maps {
            ensure!(
                ids.insert((r.year, r.circuit_key, r.revision.as_str()))
                    && times.insert((r.year, r.circuit_key, r.effective_from)),
                "duplicate revision"
            );
        }
        ensure!(
            m.holds.len() <= MAX_ENTRIES
                && m.holds.iter().all(|h| h.circuit_key > 0
                    && !h.base_revision.is_empty()
                    && !h.source.is_empty()
                    && h.flag_zones
                        .as_ref()
                        .is_none_or(|zones| zones.len() <= 128 && zones.iter().all(|z| *z > 0))),
            "invalid map withdrawal"
        );
        for hash in m.hashes() {
            ensure!(
                hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
                "invalid blob digest"
            );
        }
        Ok(m)
    }

    fn hashes(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.schedule.sha256.as_str())
            .chain(self.maps.iter().map(|m| m.sha256.as_str()))
    }
}

#[derive(Clone)]
pub(super) struct Snapshot {
    pub schedule: Schedule,
    pub maps: Vec<MapPackage>,
    manifest: Option<Manifest>,
    pub source: &'static str,
}

impl Snapshot {
    pub fn bundled(assets: &[(&str, &[u8])]) -> Self {
        let mut schedule = Schedule {
            schema_version: 1,
            events: Vec::new(),
        };
        let mut maps = Vec::new();
        for &(name, bytes) in assets {
            if name == "/schedule.json" {
                match serde_json::from_slice::<Schedule>(bytes)
                    .map_err(anyhow::Error::from)
                    .and_then(|s| {
                        s.validate()?;
                        Ok(s)
                    }) {
                    Ok(valid) => schedule = valid,
                    Err(err) => tracing::error!(%err,"invalid bundled schedule"),
                }
            } else if name
                .split('/')
                .nth(1)
                .is_some_and(|p| p.len() == 4 && p.bytes().all(|b| b.is_ascii_digit()))
                && name.ends_with(".json")
            {
                match parse_map(bytes) {
                    Ok(map) => maps.push(map),
                    Err(err) => tracing::error!(name,%err,"invalid bundled map"),
                }
            }
        }
        maps.sort_by_key(|m| m.effective_from);
        Self {
            schedule,
            maps,
            manifest: None,
            source: "bundled",
        }
    }

    pub fn published_at(&self) -> Option<DateTime<Utc>> {
        self.manifest.as_ref().map(|m| m.generated_at)
    }

    pub fn layout(
        &self,
        year: u16,
        key: u32,
        at: DateTime<Utc>,
    ) -> (Option<MapPackage>, Option<DateTime<Utc>>) {
        let mut current = None;
        let mut next = None;
        for m in self
            .maps
            .iter()
            .filter(|m| m.year == year && m.circuit_key == key)
        {
            if m.effective_from <= at {
                current = Some(m.clone());
            } else {
                next = Some(m.effective_from);
                break;
            }
        }
        if let Some(map) = current.as_mut()
            && let Some(manifest) = &self.manifest
        {
            let mut latest = None;
            for hold in manifest.holds.iter().filter(|h| {
                h.year == year && h.circuit_key == key && h.base_revision == map.revision
            }) {
                if hold.effective_from > at {
                    next = Some(next.map_or(hold.effective_from, |t| t.min(hold.effective_from)));
                } else {
                    latest = Some(latest.map_or(hold.effective_from, |t: DateTime<Utc>| {
                        t.max(hold.effective_from)
                    }));
                    map.reference_only |= hold.all_geometry;
                    map.flag_zones.retain(|z| {
                        !map.reference_only
                            && hold
                                .flag_zones
                                .as_ref()
                                .is_some_and(|zones| !zones.contains(&z.number))
                    });
                }
            }
            if let Some(date) = latest {
                map.effective_from = map.effective_from.max(date);
                map.revision = format!("{}@{}", map.revision, date.timestamp());
            }
        }
        (current, next)
    }

    fn replace(&self, manifest: Manifest, blobs: &HashMap<String, Vec<u8>>) -> Result<Self> {
        let bytes = |hash: &str| blobs.get(hash).context("missing map blob");
        let schedule: Schedule = serde_json::from_slice(bytes(&manifest.schedule.sha256)?)?;
        schedule.validate()?;
        let mut maps = self.maps.clone();
        for r in &manifest.maps {
            let map = parse_map(bytes(&r.sha256)?)?;
            ensure!(
                map.year == r.year
                    && map.circuit_key == r.circuit_key
                    && map.revision == r.revision
                    && map.effective_from == r.effective_from,
                "release does not match blob"
            );
            if let Some(old) = maps.iter().find(|m| {
                m.year == map.year
                    && m.circuit_key == map.circuit_key
                    && (m.revision == map.revision || m.effective_from == map.effective_from)
            }) {
                ensure!(map == *old, "published revision changed");
            } else {
                maps.push(map);
            }
        }
        maps.sort_by_key(|m| m.effective_from);
        Ok(Self {
            schedule,
            maps,
            manifest: Some(manifest),
            source: "online",
        })
    }
}

fn parse_map(bytes: &[u8]) -> Result<MapPackage> {
    let map: MapPackage = serde_json::from_slice(bytes)?;
    map.validate()?;
    Ok(map)
}

fn verify(bytes: &[u8], hash: &str) -> Result<()> {
    ensure!(hash.len() == 64, "invalid digest length");
    let mut expected = [0_u8; 32];
    for (i, chunk) in hash.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        expected[i] = u8::from_str_radix(std::str::from_utf8(chunk)?, 16)?;
    }
    ensure!(
        digest::digest(&digest::SHA256, bytes).as_ref() == expected,
        "blob checksum mismatch"
    );
    Ok(())
}

fn read_bounded(path: &Path) -> Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((MAX_BLOB + 1) as u64)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= MAX_BLOB, "cached map data too large");
    Ok(bytes)
}

fn load_blob(dir: &Path, hash: &str) -> Result<Vec<u8>> {
    let bytes = read_bounded(&dir.join(hash))?;
    verify(&bytes, hash)?;
    Ok(bytes)
}

pub(super) fn restore(base: &Snapshot, dir: &Path) -> Option<Snapshot> {
    fn read(base: &Snapshot, dir: &Path) -> Result<Snapshot> {
        let manifest = Manifest::parse(&read_bounded(&dir.join("manifest.json"))?)?;
        let mut blobs = HashMap::new();
        let mut size = 0;
        for hash in manifest.hashes() {
            let bytes = load_blob(dir, hash)?;
            size += bytes.len();
            ensure!(size <= MAX_CATALOG, "cached catalog too large");
            blobs.insert(hash.to_owned(), bytes);
        }
        let mut cached = base.replace(manifest, &blobs)?;
        cached.source = "cache";
        Ok(cached)
    }
    read(base, dir).ok()
}

async fn fetch(client: &reqwest::Client, url: String) -> Result<Vec<u8>> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            chunk.len() <= MAX_BLOB - bytes.len(),
            "map download too large"
        );
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn store(dir: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(dir)?;
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.flush()?;
    tmp.persist(dir.join(name))?;
    Ok(())
}

pub(super) async fn refresh(
    base: &Snapshot,
    client: &reqwest::Client,
    origin: &str,
    dir: Option<&Path>,
) -> Result<Option<Snapshot>> {
    let index = fetch(client, format!("{origin}/manifest.json")).await?;
    let manifest = Manifest::parse(&index)?;
    if let Some(old) = &base.manifest {
        if old.generated_at >= manifest.generated_at {
            return Ok(None);
        }
        ensure!(
            old.maps.iter().all(|r| manifest.maps.contains(r)),
            "published map history missing"
        );
        ensure!(
            old.holds.iter().all(|h| manifest.holds.contains(h)),
            "published map withdrawal missing"
        );
        if old.schedule == manifest.schedule
            && old.maps == manifest.maps
            && old.holds == manifest.holds
        {
            return Ok(None);
        }
    }
    let mut blobs = HashMap::new();
    let mut downloaded = Vec::new();
    let mut size = 0;
    for hash in manifest.hashes() {
        if blobs.contains_key(hash) {
            continue;
        }
        let bytes = if let Some(bytes) = dir.and_then(|d| load_blob(d, hash).ok()) {
            bytes
        } else {
            let bytes = fetch(client, format!("{origin}/blobs/{hash}.json")).await?;
            verify(&bytes, hash)?;
            downloaded.push(hash.to_owned());
            bytes
        };
        size += bytes.len();
        ensure!(size <= MAX_CATALOG, "map catalog too large");
        blobs.insert(hash.to_owned(), bytes);
    }
    let next = base.replace(manifest, &blobs)?;
    if let Some(dir) = dir {
        let save = || -> Result<()> {
            for hash in downloaded {
                store(
                    dir,
                    &hash,
                    blobs.get(&hash).context("missing downloaded map blob")?,
                )?;
            }
            store(dir, "manifest.json", &index)
        };
        if let Err(err) = save() {
            tracing::warn!(%err,"could not persist map catalog");
        }
    }
    Ok(Some(next))
}
