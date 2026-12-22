//! A pending plan is private to an unregistered directory. A subsequent
//! confirmation may reuse complete files, never configuration or commands.
use super::*;
use std::path::PathBuf;

const MARKER: &str = ".omega-transfer-pending.json";

pub(super) struct Pending {
    _lock: fs::File,
    stage: PathBuf,
    previous: Vec<PathBuf>,
    reused: Vec<(PathBuf, Release)>,
    resumed: Vec<(PathBuf, PathBuf)>,
}

impl Pending {
    pub fn begin(data: &Path, stage: &Path, plan: &Plan, stop: &AtomicBool) -> Result<Self> {
        let lock = operation_lock(data)?;
        let known = db::load_instances(&db::init_db(data)?)?;
        let payload = serde_json::to_vec(plan).map_err(err)?;
        let mut previous = Vec::new();
        for entry in fs::read_dir(data.join("instances")).map_err(err)? {
            check(stop)?;
            let entry = entry.map_err(err)?;
            let id = entry.file_name();
            let Some(id) = id.to_str() else { continue };
            let Some(suffix) = id.strip_prefix("inst_transfer_") else {
                continue;
            };
            if suffix.len() != 24
                || !suffix.bytes().all(|c| c.is_ascii_alphanumeric())
                || known.iter().any(|i| i.id == id)
                || entry.path() == stage
                || !entry.file_type().map_err(err)?.is_dir()
            {
                continue;
            }
            let marker = entry.path().join(MARKER);
            if marker
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() == payload.len() as u64)
                && fs::read(marker).is_ok_and(|bytes| bytes == payload)
            {
                previous.push(entry.path());
            }
        }
        use std::io::Write;
        let mut marker = fs::File::create_new(stage.join(MARKER)).map_err(err)?;
        marker.write_all(&payload).map_err(err)?;
        marker.sync_all().map_err(err)?;
        Ok(Self {
            _lock: lock,
            stage: stage.to_owned(),
            previous,
            reused: vec![],
            resumed: vec![],
        })
    }

    pub fn source(&mut self, row: &Row, stop: &AtomicBool) -> Result<Option<PathBuf>> {
        let Some(release) = &row.release else {
            return Ok(None);
        };
        let destination = row.destination().ok_or("Invalid release")?;
        for root in &self.previous {
            check(stop)?;
            let game = root.join("minecraft");
            let file = game.join(&destination);
            if !directory(root).unwrap_or(false)
                || !directory(&game).unwrap_or(false)
                || !directory(file.parent().unwrap()).unwrap_or(false)
                || !file
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() == release.size)
            {
                continue;
            }
            if install::verified(&file, release, stop).unwrap_or(false) {
                self.reused.push((file.clone(), release.clone()));
                return Ok(Some(file));
            }
        }
        check(stop)?;
        Ok(None)
    }

    pub fn complete(self) {
        let _ = fs::remove_file(self.stage.join(MARKER));
        // Leave unknown, modified and partial files alone, including user saves.
        let stop = AtomicBool::new(false);
        for (path, release) in self.reused {
            let parent = path.parent().unwrap();
            if parent
                .ancestors()
                .nth(2)
                .is_some_and(|root| directory(root).unwrap_or(false))
                && directory(parent.parent().unwrap()).unwrap_or(false)
                && directory(parent).unwrap_or(false)
                && path.symlink_metadata().is_ok_and(|m| m.is_file())
                && install::verified(&path, &release, &stop).unwrap_or(false)
            {
                let _ = fs::remove_file(&path);
                let _ = fs::remove_dir(parent);
            }
        }
        for (part, tag) in self.resumed {
            let Some(parent) = part.parent() else {
                continue;
            };
            if !parent
                .ancestors()
                .take(3)
                .all(|dir| directory(dir).unwrap_or(false))
            {
                continue;
            }
            let _ = fs::remove_file(&part);
            let _ = fs::remove_file(tag);
            let _ = fs::remove_dir(parent);
        }
        for root in self.previous {
            if !directory(&root).unwrap_or(false) {
                continue;
            }
            let _ = fs::remove_dir(root.join("minecraft"));
            let _ = fs::remove_file(root.join(MARKER));
            let _ = fs::remove_dir(root);
        }
    }
}

#[derive(Debug)]
pub(super) struct Prefix {
    pub path: PathBuf,
    pub tag: reqwest::header::HeaderValue,
}

// The identity of partial bytes must not depend on network-supplied file names.
pub(super) fn checkpoint(dest: &Path, release: &Release) -> (PathBuf, PathBuf) {
    let key = Sha512::digest(format!(
        "{}\n{}\n{}",
        release.project, release.id, release.hash
    ));
    let name = format!(".omega-{}", hex::encode(&key[..16]));
    (
        dest.with_file_name(format!("{name}.part")),
        dest.with_file_name(format!("{name}.etag")),
    )
}

impl Pending {
    pub fn prefix(&mut self, row: &Row) -> Option<Prefix> {
        let r = row.release.as_ref()?;
        let rel = row.destination()?;
        self.previous.iter().find_map(|root| {
            let game = root.join("minecraft");
            let dest = game.join(&rel);
            if !directory(root).ok()?
                || !directory(&game).ok()?
                || !directory(dest.parent()?).ok()?
            {
                return None;
            }
            let (path, tag) = checkpoint(&dest, r);
            let part = path.symlink_metadata().ok()?;
            let meta = tag.symlink_metadata().ok()?;
            if !part.is_file()
                || part.len() == 0
                || part.len() > r.size
                || !meta.is_file()
                || meta.len() > 1024
            {
                return None;
            }
            let tag_path = tag;
            let tag = fs::read(&tag_path).ok()?;
            if tag.len() < 2 || !tag.starts_with(b"\"") || !tag.ends_with(b"\"") {
                return None;
            }
            let tag = reqwest::header::HeaderValue::from_bytes(&tag).ok()?;
            self.resumed.push((path.clone(), tag_path));
            Some(Prefix { path, tag })
        })
    }
}

#[derive(Clone, Debug)]
pub struct PendingTransfer {
    pub id: String,
    pub source: String,
    pub template: InstanceTemplate,
    pub folder: Option<String>,
    pub archives: bool,
}

fn read_marker(data: &Path, id: &str) -> Result<Plan> {
    let suffix = id.strip_prefix("inst_transfer_").ok_or("Unknown draft")?;
    if suffix.len() != 24 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("Invalid draft id".into());
    }
    let root = validate::instance_root_dir(data, id)?;
    if !directory(&data.join("instances"))? || !directory(&root)? {
        return Err("Missing draft".into());
    }
    let marker = root.join(MARKER);
    let meta = marker.symlink_metadata().map_err(err)?;
    if !meta.is_file() || meta.len() > 16 * 1024 * 1024 {
        return Err("Invalid draft marker".into());
    }
    let p: Plan = serde_json::from_slice(&fs::read(marker).map_err(err)?).map_err(err)?;
    p.target.validate_fields()?;
    validate::validate_instance_id(&p.source_id)?;
    if p.schema != 1 || p.snapshot.len() > p.rows.len() {
        return Err("Invalid draft format".into());
    }
    Ok(p)
}

pub fn pending_transfers(data: &Path) -> Result<Vec<PendingTransfer>> {
    let dir = data.join("instances");
    if !directory(&dir)? {
        return Ok(vec![]);
    }
    let known = db::load_instances(&db::init_db(data)?)?;
    let mut drafts = vec![];
    for entry in fs::read_dir(&dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let Some(id) = entry.file_name().to_str().map(String::from) else {
            continue;
        };
        if !id.starts_with("inst_transfer_") || known.iter().any(|inst| inst.id == id) {
            continue;
        }
        if let Ok(p) = read_marker(data, &id) {
            drafts.push(PendingTransfer {
                id,
                source: p.source_id,
                template: p.target,
                folder: p.folder,
                archives: !p.worlds.is_empty(),
            });
        }
    }
    drafts.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(drafts)
}

pub fn discard_pending(data: &Path, id: &str) -> Result<()> {
    let _lock = operation_lock(data)?;
    if db::load_instances(&db::init_db(data)?)?
        .iter()
        .any(|inst| inst.id == id)
    {
        return Err("Instance already registered".into());
    }
    let plan = read_marker(data, id)?;
    let root = validate::instance_root_dir(data, id)?;
    let game = root.join("minecraft");
    if directory(&game)? {
        for row in &plan.rows {
            let Some(r) = &row.release else { continue };
            let Some(destination) = row.destination() else {
                continue;
            };
            let Some((kind, file)) = destination.split_once('/') else {
                continue;
            };
            if !matches!(kind, "mods" | "shaderpacks" | "resourcepacks")
                || validate::validate_world_name(file).is_err()
                || !directory(&game.join(kind))?
            {
                continue;
            }
            let path = game.join(&destination);
            let (part, tag) = checkpoint(&path, r);
            if tag
                .symlink_metadata()
                .is_ok_and(|m| m.is_file() && m.len() <= 1024)
                && part
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_file() && m.len() <= r.size)
            {
                fs::remove_file(part).map_err(err)?;
                fs::remove_file(tag).map_err(err)?;
            }
            if path.symlink_metadata().is_ok_and(|m| m.is_file())
                && install::verified(&path, r, &AtomicBool::new(false))?
            {
                fs::remove_file(path).map_err(err)?;
            }
            let _ = fs::remove_dir(game.join(kind));
        }
        let _ = fs::remove_dir(&game);
    }
    fs::remove_file(root.join(MARKER)).map_err(err)?;
    // A player might have edited the directory. Never recursively delete their files.
    let _ = fs::remove_dir(&root);
    Ok(())
}

impl Plan {
    pub async fn restore_choices(
        &mut self,
        data: &Path,
        id: &str,
        stop: &AtomicBool,
    ) -> Result<()> {
        let previous = read_marker(data, id)?;
        if self.source_id != previous.source_id
            || self.target != previous.target
            || self.snapshot != previous.snapshot
            || self.preferences_hash != previous.preferences_hash
        {
            return Err("Source changed. Start a new check.".into());
        }
        for (index, (key, version)) in previous.overrides {
            let list = self.alternatives(index, &key, true, true, stop).await?;
            let selected = list
                .releases()
                .iter()
                .position(|r| r.id == version)
                .ok_or("Pinned release unavailable")?;
            *self = self.choose(&list, selected, stop).await?;
        }
        for (index, row) in previous
            .rows
            .iter()
            .take(previous.snapshot.len())
            .enumerate()
        {
            if row.reason == Some(Reason::Excluded) {
                self.choices.excluded.insert(index);
            }
        }
        self.rebuild();
        for world in &mut self.worlds {
            world.selected = previous
                .worlds
                .iter()
                .any(|w| w.selected && w.name == world.name && w.size == world.size);
        }
        Ok(())
    }
}

fn operation_lock(data: &Path) -> Result<fs::File> {
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(data.join("transfer.lock"))
        .map_err(err)?;
    lock.try_lock().map_err(|_| "Another transfer is running")?;
    Ok(lock)
}
