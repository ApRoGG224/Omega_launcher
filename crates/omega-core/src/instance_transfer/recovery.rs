//! A pending plan is private to an unregistered directory. A subsequent
//! confirmation may reuse verified files and validated HTTP download prefixes.
use super::*;
use reqwest::header::HeaderValue;
use std::path::PathBuf;

const MARKER: &str = ".omega-transfer-pending.json";
const CHECKPOINTS: &str = ".omega-transfer-downloads";
pub(super) const PART_PREFIX: &str = "omega-release-";

#[derive(Deserialize, Serialize)]
struct DownloadRecord {
    part: String,
    etag: String,
}

pub(super) struct SavedPartial {
    pub path: PathBuf,
    pub etag: HeaderValue,
}

pub(super) struct Checkpoint {
    path: PathBuf,
    pub previous: Option<SavedPartial>,
}

pub(super) fn strong_etag(tag: &HeaderValue) -> bool {
    tag.to_str().is_ok_and(|value| {
        value.len() >= 2 && value.starts_with('"') && value.ends_with('"')
    })
}

impl Checkpoint {
    pub fn record(&self, part: &Path, etag: Option<&HeaderValue>) -> Result<()> {
        let Some(etag) = etag else {
            self.clear();
            return Ok(());
        };
        let record = DownloadRecord {
            part: part.file_name().and_then(|name| name.to_str()).ok_or("Invalid temporary file")?.into(),
            etag: etag.to_str().map_err(err)?.into(),
        };
        let mut temp = tempfile::NamedTempFile::new_in(self.path.parent().ok_or("Invalid checkpoint")?)
            .map_err(err)?;
        serde_json::to_writer(&mut temp, &record).map_err(err)?;
        temp.as_file().sync_all().map_err(err)?;
        temp.persist(&self.path).map_err(err)?;
        Ok(())
    }

    pub fn clear(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn load_partial(root: &Path, index: usize, destination: &Path, size: u64) -> Option<SavedPartial> {
    let records = root.join(CHECKPOINTS);
    let game = root.join("minecraft");
    let files = game.join(destination.parent()?);
    if [root, records.as_path(), game.as_path(), files.as_path()]
        .into_iter()
        .any(|path| !directory(path).unwrap_or(false))
    {
        return None;
    }
    let record = records.join(index.to_string());
    let metadata = record.symlink_metadata().ok()?;
    if !metadata.is_file() || metadata.len() > 4096 {
        return None;
    }
    let record: DownloadRecord = serde_json::from_reader(fs::File::open(record).ok()?.take(4097)).ok()?;
    let suffix = record.part.strip_prefix(PART_PREFIX)?.strip_suffix(".part")?;
    if suffix.is_empty() || !suffix.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return None;
    }
    let etag = HeaderValue::from_str(&record.etag).ok()?;
    let path = files.join(record.part);
    let metadata = path.symlink_metadata().ok()?;
    if !strong_etag(&etag) || !metadata.is_file() || metadata.len() == 0 || metadata.len() >= size {
        return None;
    }
    Some(SavedPartial { path, etag })
}

pub(super) struct Pending {
    _lock: fs::File,
    stage: PathBuf,
    previous: Vec<PathBuf>,
    reused: Vec<(PathBuf, Release)>,
}

impl Pending {
    pub fn begin(data: &Path, stage: &Path, plan: &Plan, stop: &AtomicBool) -> Result<Self> {
        let lock = fs::File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(data.join("transfer.lock"))
            .map_err(err)?;
        lock.try_lock().map_err(|_| "Another transfer is running")?;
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
        fs::create_dir(stage.join(CHECKPOINTS)).map_err(err)?;
        Ok(Self {
            _lock: lock,
            stage: stage.to_owned(),
            previous,
            reused: vec![],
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

    pub fn checkpoint(&self, index: usize, row: &Row) -> Result<Checkpoint> {
        let size = row.release.as_ref().ok_or("Invalid release")?.size;
        let destination = row.destination().ok_or("Invalid release")?;
        let previous = self.previous.iter().find_map(|root| {
            load_partial(root, index, Path::new(&destination), size)
        });
        Ok(Checkpoint {
            path: self.stage.join(CHECKPOINTS).join(index.to_string()),
            previous,
        })
    }

    pub fn complete(self) {
        let _ = fs::remove_dir(self.stage.join(CHECKPOINTS));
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
