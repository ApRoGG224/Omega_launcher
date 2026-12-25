mod loaders;
use super::{check, err, InstanceTemplate, Result};
use serde::Deserialize;
use std::{
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{Cursor, Read, Seek},
    path::PathBuf,
    sync::atomic::AtomicBool,
};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Manifest {
    #[serde(default)]
    schema_version: u32,
    id: String,
    version: String,
    #[serde(default)]
    environment: String,
    #[serde(default)]
    provides: Vec<String>,
    #[serde(default)]
    depends: BTreeMap<String, Range>,
    #[serde(default)]
    jars: Vec<NestedJar>,
    #[serde(skip)]
    optional: BTreeMap<String, Range>,
    #[serde(default)]
    breaks: BTreeMap<String, Range>,
}

#[derive(Deserialize)]
struct NestedJar {
    file: String,
}

#[derive(Clone, Deserialize)]
#[serde(untagged)]
enum Range {
    Single(String),
    AnyOf(Vec<String>),
}

impl Range {
    fn variants(&self) -> &[String] {
        match self {
            Self::Single(value) => std::slice::from_ref(value),
            Self::AnyOf(variants) => variants,
        }
    }

    fn matches(&self, version: &str) -> bool {
        self.variants().iter().any(|variant| {
            variant
                .split_ascii_whitespace()
                .all(|term| matches_term(version, term))
        })
    }
}

struct Semantic<'a> {
    numbers: Vec<u32>,
    prerelease: Option<&'a str>,
}

impl<'a> Semantic<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let text = text.split_once('+').map_or(text, |(version, _)| version);
        let (core, prerelease) = text
            .split_once('-')
            .map_or((text, None), |(core, suffix)| (core, Some(suffix)));
        if prerelease.is_some_and(|value| {
            !value.is_empty()
                && value.split('.').any(|part| {
                    part.is_empty()
                        || !part
                            .bytes()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-')
                })
        }) {
            return None;
        }
        let numbers = core
            .split('.')
            .map(|part| {
                if !part.bytes().all(|ch| ch.is_ascii_digit()) {
                    return None;
                }
                part.parse::<i32>().ok().map(|number| number as u32)
            })
            .collect::<Option<_>>()?;
        Some(Self {
            numbers,
            prerelease,
        })
    }

    fn at(&self, index: usize) -> u32 {
        self.numbers.get(index).copied().unwrap_or_default()
    }

    fn cmp(&self, other: &Self) -> Ordering {
        (0..self.numbers.len().max(other.numbers.len()))
            .map(|index| self.at(index).cmp(&other.at(index)))
            .find(|ordering| *ordering != Ordering::Equal)
            .unwrap_or_else(|| match (self.prerelease, other.prerelease) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(left), Some(right)) => prerelease_parts(left).cmp(prerelease_parts(right)),
            })
    }
}

fn prerelease_parts(text: &str) -> impl Iterator<Item = (bool, usize, &str)> {
    text.split('.').filter(|part| !part.is_empty()).map(|part| {
        let numeric = part.bytes().all(|ch| ch.is_ascii_digit())
            && (part.len() == 1 || !part.starts_with('0'));
        (!numeric, if numeric { part.len() } else { 0 }, part)
    })
}

fn matches_term(version: &str, term: &str) -> bool {
    if term == "*" {
        return true;
    }
    let (operator, bound) = [">=", "<=", ">", "<", "=", "~", "^"]
        .into_iter()
        .find_map(|op| term.strip_prefix(op).map(|bound| (op, bound)))
        .unwrap_or(("=", term));
    let wildcard = |part: &str| matches!(part, "*" | "x" | "X");
    let core = bound.split_once('+').map_or(bound, |(core, _)| core);
    let parts: Vec<_> = core.split('.').collect();
    if let Some(index) = parts.iter().position(|part| wildcard(part)) {
        let (prefix, tail) = parts.split_at(index);
        return operator == "="
            && index > 0
            && tail.iter().all(|part| wildcard(part))
            && Semantic::parse(version).is_some_and(|actual| {
                prefix.iter().enumerate().all(|(index, part)| {
                    part.bytes().all(|ch| ch.is_ascii_digit())
                        && part.parse::<u32>().ok() == Some(actual.at(index))
                })
            });
    }
    let (Some(actual), Some(required)) = (Semantic::parse(version), Semantic::parse(bound)) else {
        return matches!(operator, "=" | ">=" | "<=" | "~" | "^") && version == bound;
    };
    let order = actual.cmp(&required);
    match operator {
        ">=" => order.is_ge(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        "<" => order.is_lt(),
        "^" => order.is_ge() && actual.at(0) == required.at(0),
        "~" => order.is_ge() && actual.at(0) == required.at(0) && actual.at(1) == required.at(1),
        _ => order.is_eq(),
    }
}

fn read_entry<R: Read + Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>> {
    let entry = match archive.by_name(name) {
        Ok(entry) => entry,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(error) => return Err(err(error)),
    };
    if entry.is_dir() || entry.is_symlink() || entry.size() > max_bytes {
        return Err(format!("Invalid or oversized ZIP entry · {name}"));
    }
    let mut bytes = Vec::new();
    entry
        .take(max_bytes + 1)
        .read_to_end(&mut bytes)
        .map_err(err)?;
    if bytes.len() as u64 > max_bytes {
        return Err(format!("Oversized ZIP entry · {name}"));
    }
    Ok(Some(bytes))
}

type Providers = BTreeMap<String, BTreeSet<String>>;

fn add_providers(providers: &mut Providers, manifest: &Manifest) {
    for id in std::iter::once(&manifest.id).chain(&manifest.provides) {
        providers
            .entry(id.clone())
            .or_default()
            .insert(manifest.version.clone());
    }
}

fn inspect<R: Read + Seek>(
    reader: R,
    depth: usize,
    budget: &mut u64,
    entries: &mut usize,
    providers: &mut Providers,
    stop: &AtomicBool,
) -> Result<Option<Manifest>> {
    check(stop)?;
    let mut archive = zip::ZipArchive::new(reader).map_err(err)?;
    let Some(bytes) = read_entry(&mut archive, "fabric.mod.json", 256 * 1024)? else {
        return Ok(None);
    };
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(err)?;
    if manifest.environment == "server" {
        return Ok(None);
    }
    if depth > 0 {
        add_providers(providers, &manifest);
    }
    for jar in &manifest.jars {
        check(stop)?;
        if depth >= 8 || *entries >= 1024 {
            return Err("Fabric nested JAR limit exceeded".into());
        }
        *entries += 1;
        let Some(bytes) = read_entry(&mut archive, &jar.file, *budget)? else {
            return Err(format!("Missing bundled Fabric JAR · {}", jar.file));
        };
        *budget -= bytes.len() as u64;
        inspect(
            Cursor::new(bytes),
            depth + 1,
            budget,
            entries,
            providers,
            stop,
        )?;
    }
    Ok(Some(manifest))
}

pub(crate) fn declared_mods(
    path: &std::path::Path,
    loader: &str,
) -> Result<Vec<(String, String)>> {
    let files = loaders::read(path, loader, &mut Providers::new(), &AtomicBool::new(false))?;
    Ok(files.into_iter().map(|m| (m.id, m.version)).collect())
}

pub(super) fn validate(
    target: &InstanceTemplate,
    platform: &str,
    paths: impl IntoIterator<Item = PathBuf>,
    stop: &AtomicBool,
) -> Result<()> {
    if target.loader == "Vanilla" {
        return Ok(());
    }
    match conflict(target, platform, paths, stop)? {
        Some(issue) => Err(issue.message),
        None => Ok(()),
    }
}

pub(super) struct Conflict {
    pub message: String,
    pub path: Option<PathBuf>,
    ranges: Vec<Range>,
}

impl Conflict {
    pub fn accepts(&self, version: &str) -> bool {
        self.ranges.iter().all(|range| range.matches(version))
    }
}

pub(super) fn conflict(
    target: &InstanceTemplate,
    platform: &str,
    paths: impl IntoIterator<Item = PathBuf>,
    stop: &AtomicBool,
) -> Result<Option<Conflict>> {
    let mut origins = BTreeMap::new();
    let mut bundled = Providers::new();
    let mut roots = Providers::new();
    let mut primary = BTreeMap::new();
    for path in paths {
        check(stop)?;
        let filename = path.file_name().unwrap_or_default().to_string_lossy();
        let files = loaders::read(&path, &target.loader, &mut bundled, stop)
            .map_err(|error| format!("{} manifest · {filename} · {error}", target.loader))?;
        for manifest in files {
            origins.insert(manifest.id.clone(), path.clone());
            add_providers(&mut roots, &manifest);
            if let Some(previous) = primary.insert(manifest.id.clone(), manifest) {
                return Err(format!(
                    "Duplicate enabled {} mod · {}",
                    target.loader, previous.id
                ));
            }
        }
    }
    roots.insert("minecraft".into(), BTreeSet::from([target.version.clone()]));
    let loader_id = match target.loader.as_str() {
        "Fabric" => "fabricloader",
        "Quilt" => "quilt_loader",
        "Forge" => "forge",
        "NeoForge" => "neoforge",
        _ => return Ok(None),
    };
    if let Some((loader, java)) = platform.split_once(" · Java ") {
        if let Some(version) = loader.strip_prefix(&format!("{} ", target.loader)) {
            roots.insert(loader_id.into(), BTreeSet::from([version.to_owned()]));
        }
        roots.insert("java".into(), BTreeSet::from([java.to_owned()]));
    }
    let mut requirements = BTreeMap::<&str, Vec<(&str, &Range)>>::new();
    for manifest in primary
        .values()
        .filter(|manifest| manifest.schema_version == 1)
    {
        for (id, range) in &manifest.breaks {
            if roots
                .get(id)
                .is_some_and(|versions| versions.iter().any(|v| range.matches(v)))
            {
                return Err(format!(
                    "{} · {} conflicts with {id}",
                    target.loader, manifest.id
                ));
            }
        }
        for (dependency, range) in manifest.depends.iter().chain(
            manifest
                .optional
                .iter()
                .filter(|(id, _)| roots.contains_key(*id)),
        ) {
            let unknown_platform = (dependency == "java" || dependency == loader_id)
                && !roots.contains_key(dependency);
            if !unknown_platform && !(target.loader == "Quilt" && dependency == "fabricloader") {
                requirements
                    .entry(dependency)
                    .or_default()
                    .push((&manifest.id, range));
            }
        }
    }
    for (dependency, consumers) in requirements {
        check(stop)?;
        let candidates = if let Some(root) = primary.get(dependency) {
            BTreeSet::from([root.version.as_str()])
        } else {
            roots
                .get(dependency)
                .into_iter()
                .chain(bundled.get(dependency))
                .flat_map(|versions| versions.iter().map(String::as_str))
                .collect()
        };
        if !candidates
            .iter()
            .any(|version| consumers.iter().all(|(_, range)| range.matches(version)))
        {
            let required = consumers
                .iter()
                .map(|(id, range)| format!("{id} requires {}", range.variants().join(" or ")))
                .collect::<Vec<_>>()
                .join("; ");
            let found = candidates.into_iter().collect::<Vec<_>>().join(", ");
            let found = if found.is_empty() {
                "none enabled"
            } else {
                &found
            };
            return Ok(Some(Conflict {
                message: format!(
                    "{} dependency · {dependency} · {required} · available: {found}",
                    target.loader
                ),
                path: origins.remove(dependency),
                ranges: consumers
                    .into_iter()
                    .map(|(_, range)| range.clone())
                    .collect(),
            }));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn follows_fabric_range_operators_and_alternatives() {
        let range = Range::AnyOf(vec![">=1.2.3-rc.2 <1.3".into(), "2.1.x".into()]);
        for accepted in ["1.2.3-rc.10", "1.2.3+build", "2.1.0-beta", "2.1.9.2"] {
            assert!(range.matches(accepted), "{accepted}");
        }
        for rejected in ["1.2.3-rc.1", "1.3", "2.2"] {
            assert!(!range.matches(rejected), "{rejected}");
        }
        assert!(matches_term("0.9", "^0.2"));
        assert!(!matches_term("0.9", "~0.2"));
        assert!(matches_term("26.1.0", "=26.1"));
        assert!(matches_term("snapshot-custom", "=snapshot-custom"));
    }

    fn jar(manifest: serde_json::Value, bundled: Option<(&str, &[u8])>) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("fabric.mod.json", options).unwrap();
        serde_json::to_writer(&mut zip, &manifest).unwrap();
        if let Some((path, bytes)) = bundled {
            zip.start_file(path, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    #[test]
    fn bundled_versions_and_aliases_satisfy_a_shared_range() {
        let temp = tempfile::tempdir().unwrap();
        let lib = jar(
            serde_json::json!({
                "schemaVersion":1, "id":"library", "version":"3.1", "provides":["coords"]
            }),
            None,
        );
        let host = jar(
            serde_json::json!({
                "schemaVersion":1, "id":"host", "version":"1", "jars":[{"file":"libs/lib.jar"}],
                "depends":{"coords":">=3 <4"}
            }),
            Some(("libs/lib.jar", &lib)),
        );
        let extra = jar(
            serde_json::json!({
                "schemaVersion":1, "id":"extra", "version":"1", "depends":{"coords":"<3.1"}
            }),
            None,
        );
        let host_path = temp.path().join("host.jar");
        let extra_path = temp.path().join("extra.jar");
        std::fs::write(&host_path, host).unwrap();
        std::fs::write(&extra_path, extra).unwrap();
        let target = InstanceTemplate {
            schema: 1,
            name: "Test pack".into(),
            loader: "Fabric".into(),
            icon: "diamond_sword".into(),
            version: "1.21.4".into(),
            ram_mb: 1024,
        };
        let stop = AtomicBool::new(false);
        validate(&target, "Fabric 0.16 · Java 21", [host_path.clone()], &stop).unwrap();
        let error = validate(
            &target,
            "Fabric 0.16 · Java 21",
            [host_path, extra_path],
            &stop,
        )
        .unwrap_err();
        assert!(error.contains("host requires >=3 <4") && error.contains("extra requires <3.1"));
    }
}
