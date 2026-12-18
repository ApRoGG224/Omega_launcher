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
