//! Version transfers are planned against immutable source hashes. Only a
//! confirmed plan may populate a fresh directory or register a new instance.
mod catalog;
mod decisions;
pub(crate) mod manifests;
mod fingerprint;
mod history;
mod install;
mod packs;
mod recovery;
pub mod share;
mod worlds;
pub use decisions::Alternatives;
pub use recovery::{discard_pending, pending_transfers, PendingTransfer};
pub use worlds::World;

use crate::{db, instance_creation::InstanceTemplate, validate};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

type Result<T> = std::result::Result<T, String>;
type Projects = BTreeMap<String, std::result::Result<Release, Reason>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Unknown,
    Missing,
    NoVersion,
    Loader,
    Dependency,
    Conflict,
    Network,
    RateLimited,
    Restricted,
    Excluded,
    Unsupported,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Release {
    pub project: String,
    pub id: String,
    pub filename: String,
    #[serde(default)]
    pub channel: String,
    #[serde(default)]
    pub version_number: String,
    #[serde(default)]
    pub loaders: Vec<String>,
    pub size: u64,
    hash: String,
    #[serde(skip)]
    url: String,
    required: BTreeMap<String, Option<String>>,
    conflicts: BTreeSet<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
struct Source {
    path: String,
    sha512: String,
    sha1: String,
    size: u64,
    recorded: Option<String>,
    missing: bool,
    #[serde(default)]
    folder: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Row {
    pub path: String,
    pub release: Option<Release>,
    pub reason: Option<Reason>,
    pub dependency: bool,
    pub detail: String,
    pub reuse: bool,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Plan {
    schema: u8,
    source_id: String,
    preferences_hash: String,
    target: InstanceTemplate,
    folder: Option<String>,
    pub platform: String,
    rows: Vec<Row>,
    #[serde(default)]
    worlds: Vec<World>,
    #[serde(skip)]
    mode: Mode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fingerprints: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    overrides: BTreeMap<usize, (String, String)>,
    snapshot: Vec<Source>,
    #[serde(skip)]
    choices: Choices,
}

fn check(stop: &AtomicBool) -> Result<()> {
    if stop.load(Ordering::Acquire) {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn directory(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(m) if m.is_dir() => Ok(true),
        Ok(_) => Err("Unsafe directory or symbolic link".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(err(e)),
    }
}

fn hash_file(path: &Path, stop: &AtomicBool) -> Result<(String, String, u64)> {
    let mut file = fs::File::open(path).map_err(err)?;
    let (mut strong, mut legacy) = (Sha512::new(), sha1::Sha1::new());
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        check(stop)?;
        let n = file.read(&mut buf).map_err(err)?;
        if n == 0 {
            break;
        }
        strong.update(&buf[..n]);
        legacy.update(&buf[..n]);
        size += n as u64;
    }
    Ok((
        hex::encode(strong.finalize()),
        hex::encode(legacy.finalize()),
        size,
    ))
}

fn scan(data: &Path, id: &str, stop: &AtomicBool) -> Result<Vec<Source>> {
    let root = validate::instance_root_dir(data, id)?;
    let game = root.join("minecraft");
    let conn = db::init_db(data)?;
    if !db::load_instances(&conn)?.iter().any(|i| i.id == id) {
        return Err("Source instance no longer exists".into());
    }
    directory(&data.join("instances"))?;
    directory(&root)?;
    directory(&game)?;
    let mut records = db::list_installed_mods(&conn, id)?;
    let mut entries = vec![];
    for kind in ["mods", "resourcepacks", "shaderpacks", "texturepacks"] {
        let dir = game.join(kind);
        if !directory(&dir)? {
            continue;
        }
        for entry in fs::read_dir(dir).map_err(err)? {
            check(stop)?;
            let entry = entry.map_err(err)?;
            let ty = entry.file_type().map_err(err)?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| "Invalid file name")?;
            if !ty.is_file() && !ty.is_dir() {
                return Err(format!("Unsafe entry: {kind}/{name}"));
            }
            let base = name.strip_suffix(".disabled").unwrap_or(&name);
            let index = records
                .iter()
                .position(|r| r.filename == base || r.filename == name);
            let recorded = index.map(|i| records.remove(i).mod_id);
            let (sha512, sha1, size) = if ty.is_file() {
                hash_file(&entry.path(), stop)?
            } else if kind == "resourcepacks" {
                let inventory = worlds::inventory(&game.join(kind), &name, stop, None)?;
                (inventory.digest, String::new(), inventory.size)
            } else {
                Default::default()
            };
            entries.push(Source {
                path: format!("{kind}/{name}"),
                sha512,
                sha1,
                size,
                recorded,
                missing: false,
                folder: ty.is_dir(),
            });
        }
    }
    for r in records {
        let name = validate::validate_world_name(&r.filename)?;
        entries.push(Source {
            path: format!("missing/{name}"),
            sha512: String::new(),
            sha1: String::new(),
            size: 0,
            recorded: Some(r.mod_id),
            missing: true,
            folder: false,
        });
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path).then(a.recorded.cmp(&b.recorded)));
    Ok(entries)
}

impl Source {
    fn kind(&self) -> &str {
        self.path.split('/').next().unwrap()
    }
    fn disabled(&self) -> bool {
        self.path.ends_with(".disabled")
    }
    fn matches(&self, release: &Release) -> bool {
        self.size == release.size && (self.sha512 == release.hash || self.sha1 == release.hash)
    }
}

impl Row {
    fn enabled_mod_destination(&self) -> Option<String> {
        self.destination()
            .filter(|path| path.starts_with("mods/") && !path.ends_with(".disabled"))
    }

    fn destination(&self) -> Option<String> {
        let kind = self.path.split('/').next()?;
        let suffix = if self.path.ends_with(".disabled") {
            ".disabled"
        } else {
            ""
        };
        Some(format!(
            "{kind}/{}{suffix}",
            self.release.as_ref()?.filename
        ))
    }
}

// Resolve the complete set before installing anything. Propagate failed
// requirements to a fixed point, then discard unreachable helper libraries.
fn resolve(
    sources: &[Source],
    ids: &[std::result::Result<String, Reason>],
    mut projects: Projects,
) -> Vec<Row> {
    let mut roots = BTreeMap::new();
    let mut files = BTreeMap::new();
    for (src, id) in sources.iter().zip(ids) {
        if let Ok(id) = id {
            if roots.insert(id.clone(), src).is_some() {
                projects.insert(id.clone(), Err(Reason::Conflict));
            }
        }
    }
    // Drop libraries reachable only from removed choices before checking conflicts.
    let mut reachable = BTreeSet::new();
    let mut queue = roots.keys().cloned().collect::<Vec<_>>();
    while let Some(key) = queue.pop() {
        if !reachable.insert(key.clone()) || roots.get(&key).is_some_and(|s| s.disabled()) {
            continue;
        }
        if let Some(Ok(file)) = projects.get(&key) {
            queue.extend(file.required.keys().cloned());
        }
    }
    projects.retain(|id, _| reachable.contains(id));
    let mut details = BTreeMap::new();
    let mut failed = BTreeMap::new();
    for (id, release) in &projects {
        let Ok(r) = release else { continue };
        let kind = roots.get(id).map_or("mods", |s| s.kind());
        let dest = format!("{kind}/{}", r.filename.to_lowercase());
        if let Some(prior) = files.insert(dest, id.clone()) {
            failed.insert(prior, Reason::Conflict);
            failed.insert(id.clone(), Reason::Conflict);
        }
        if roots.get(id).is_some_and(|s| s.disabled()) {
            continue;
        }
        for other in &r.conflicts {
            if matches!(projects.get(other), Some(Ok(_)))
                && !roots.get(other).is_some_and(|s| s.disabled())
            {
                failed.insert(other.clone(), Reason::Conflict);
                failed.insert(id.clone(), Reason::Conflict);
                details.insert(id.clone(), other.clone());
            }
        }
    }
    loop {
        let before = failed.len();
        for (id, release) in &projects {
            let Ok(r) = release else { continue };
            if failed.contains_key(id) || roots.get(id).is_some_and(|s| s.disabled()) {
                continue;
            }
            for (dep, pin) in &r.required {
                if failed.contains_key(dep)
                    || roots.get(dep).is_some_and(|s| s.disabled())
                    || !matches!(projects.get(dep),Some(Ok(v)) if pin.as_ref().is_none_or(|p|p==&v.id))
                {
                    failed.insert(id.clone(), Reason::Dependency);
                    details.insert(id.clone(), dep.clone());
                    break;
                }
            }
        }
        if before == failed.len() {
            break;
        }
    }
    for (key, reason) in failed {
        projects.insert(key, Err(reason));
    }
    let mut needed = BTreeSet::new();
    let mut todo = Vec::new();
    let mut rows = vec![];
    for (src, id) in sources.iter().zip(ids) {
        let result = id.as_ref().map_err(|e| *e).and_then(|key| {
            projects
                .get(key)
                .ok_or(Reason::Unknown)?
                .as_ref()
                .map_err(|e| *e)
        });
        if let Ok(r) = result {
            if !src.disabled() {
                todo.extend(r.required.keys().cloned());
            }
        }
        rows.push(Row {
            path: src.path.clone(),
            dependency: false,
            release: result.ok().cloned(),
            reason: result.err(),
            reuse: result.is_ok_and(|r| src.matches(r)),
            detail: id
                .as_ref()
                .ok()
                .and_then(|id| details.get(id))
                .cloned()
                .unwrap_or_default(),
        });
    }
    while let Some(key) = todo.pop() {
        if roots.contains_key(&key) || !needed.insert(key.clone()) {
            continue;
        }
        if let Some(Ok(r)) = projects.get(&key) {
            todo.extend(r.required.keys().cloned());
            rows.push(Row {
                path: format!("mods/{}", r.filename),
                dependency: true,
                release: Some(r.clone()),
                reason: None,
                reuse: false,
                detail: String::new(),
            });
        }
    }
    rows
}

#[derive(Debug, Default, Clone)]
enum Mode {
    #[default]
    Untrusted,
    New,
    History(String, Vec<String>),
    Update {
        id: String,
        before: Vec<Source>,
        manual: bool,
    },
}

#[derive(Debug, Default, Clone)]
struct Choices {
    ids: Vec<std::result::Result<String, Reason>>,
    projects: Projects,
    excluded: BTreeSet<usize>,
    preview: Option<std::sync::Arc<PreviewFiles>>,
}

#[derive(Debug)]
struct PreviewFiles {
    folder: Option<tempfile::TempDir>,
    replacement: Option<String>,
}

impl Drop for PreviewFiles {
    fn drop(&mut self) {
        // The last plan reference can belong to the Slint thread.
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let folder = self.folder.take();
            runtime.spawn_blocking(move || drop(folder));
        }
    }
}

impl Plan {
    pub fn target_version(&self) -> &str {
        &self.target.version
    }

    pub fn rows(&self) -> &[Row] {
        &self.rows
    }
    pub fn worlds(&self) -> &[World] {
        &self.worlds
    }
    pub fn include_world_archives(&mut self, data: &Path, stop: &AtomicBool) -> Result<()> {
        if !matches!(self.mode, Mode::New) {
            return Err("Not a new transfer".into());
        }
        let game = validate::instance_minecraft_dir(data, &self.source_id)?;
        self.worlds = worlds::list(&game, stop)?;
        Ok(())
    }
    pub fn toggle(&mut self, index: usize) {
        if self.mode_is_history() || self.choices.ids.len() != self.snapshot.len() {
            return;
        }

        if index >= self.snapshot.len() {
            if let Some(world) = self.worlds.get_mut(index - self.snapshot.len()) {
                world.selected = !world.selected;
            }
            return;
        }
        if !self.choices.excluded.remove(&index) {
            self.choices.excluded.insert(index);
        }
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.choices.preview = None;
        let mut projects = self.choices.projects.clone();
        let mut ids = self.choices.ids.clone();
        for &i in &self.choices.excluded {
            if let Ok(id) = &ids[i] {
                if !self.choices.ids.iter().enumerate().any(|(j, other)| {
                    j != i && !self.choices.excluded.contains(&j) && other.as_ref().ok() == Some(id)
                }) {
                    projects.insert(id.clone(), Err(Reason::Excluded));
                }
            }
            ids[i] = Err(Reason::Excluded);
        }
        self.rows = resolve(&self.snapshot, &ids, projects);
    }

    pub fn bytes(&self, download_only: bool) -> u64 {
        let world_bytes = if download_only || self.mode_is_history() {
            0
        } else {
            self.worlds
                .iter()
                .filter(|w| w.selected)
                .map(|w| w.size)
                .sum::<u64>()
        };
        world_bytes
            + self
                .rows
                .iter()
                .filter(|r| !self.already_present(r))
                .filter(|r| {
                    !download_only
                        || !(r.reuse
                            || (self.jar_preview_ready()
                                && r.enabled_mod_destination().is_some()))
                })
                .filter_map(|r| r.release.as_ref())
                .map(|r| r.size)
                .sum::<u64>()
    }

    pub async fn analyze(
        data: &Path,
        source_id: String,
        target: InstanceTemplate,
        folder: Option<String>,
        stop: &AtomicBool,
    ) -> Result<Self> {
        let snapshot = scan(data, &source_id, stop)?;
        let client = catalog::client()?;
        let platform = catalog::platform(&client, &target).await?;
        let game = validate::instance_minecraft_dir(data, &source_id)?;
        let mut fingerprints = fingerprint::Fingerprints {
            root: Some(&game),
            ..Default::default()
        };
        let (mut ids, mut projects) =
            catalog::search(&client, &snapshot, &target, stop, &[], &mut fingerprints).await?;
        packs::local_packs(data, &game, &target, &snapshot, &mut ids, &mut projects);
        let rows = resolve(&snapshot, &ids, projects.clone());
        Ok(Self {
            choices: Choices {
                ids,
                projects,
                ..Default::default()
            },
            mode: Mode::New,
            worlds: vec![],
            schema: 1,
            preferences_hash: install::preferences_digest(data, &source_id)?,
            source_id,
            target,
            folder,
            platform,
            rows,
            overrides: Default::default(),
            fingerprints: fingerprints.values,
            snapshot,
        })
    }
}

#[cfg(test)]
mod tests;
