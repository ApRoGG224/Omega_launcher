use super::*;
use std::path::PathBuf;

fn key(id: &str) -> String {
    format!("instance_transfer_v1/{id}")
}

fn target_instance(
    conn: &rusqlite::Connection,
    id: &str,
    target: &InstanceTemplate,
) -> Result<db::DbInstance> {
    db::load_instances(conn)?
        .into_iter()
        .find(|i| i.id == id && i.mc_version == target.version && i.loader == target.loader)
        .ok_or_else(|| "Transfer target changed".into())
}

fn verify_installed(current: &[Source], rows: &[Row]) -> Result<()> {
    let mut changed = Vec::new();
    for row in rows {
        let Some(file) = &row.release else { continue };
        let expected = row.destination().ok_or("Invalid report")?;
        if !current
            .iter()
            .any(|item| item.path == expected && item.matches(file))
        {
            changed.push(expected);
        }
    }
    if !changed.is_empty() {
        return Err(format!("Files changed · {}", changed.join(", ")));
    }
    Ok(())
}

// A matching user-installed file needs no download or database replacement.
pub(super) fn reconcile(current: &[Source], rows: &mut [Row]) -> Result<bool> {
    let mut manual = false;
    let mut paths = BTreeSet::new();
    for row in rows {
        let Some(expected) = row.destination() else {
            continue;
        };
        let file = row.release.as_mut().ok_or("Invalid report")?;
        if !file.url.is_empty() {
            let mut matches = current.iter().filter(|src| {
                !src.missing
                    && !src.folder
                    && src.matches(file)
                    && expected.starts_with(&format!("{}/", src.kind()))
                    && src.disabled() == expected.ends_with(".disabled")
            });
            if let Some(src) = matches.next() {
                if matches.next().is_some() {
                    return Err(format!("Duplicate files · {expected}"));
                }
                let name = src.path.split_once('/').ok_or("Invalid file name")?.1;
                let name = name.strip_suffix(".disabled").unwrap_or(name);
                let extension = if src.kind() == "mods" { ".jar" } else { ".zip" };
                if !name.to_ascii_lowercase().ends_with(extension)
                    || validate::validate_world_name(name)? != name
                    || name.contains(':')
                    || name.contains(char::is_control)
                {
                    return Err(format!("Invalid file name · {name}"));
                }
                file.filename = name.to_owned();
                file.url.clear();
                row.detail = "manual".into();
                manual = true;
            }
        }
        if file.url.is_empty() {
            let actual = row.destination().ok_or("Invalid report")?;
            if !paths.insert(actual.clone()) {
                return Err(format!("Conflict · {actual}"));
            }
        }
    }
    let changes = current
        .iter()
        .filter(|src| !paths.contains(&src.path))
        .map(|src| src.path.as_str())
        .collect::<Vec<_>>();
    if !changes.is_empty() {
        return Err(format!("Manual change · {}", changes.join(", ")));
    }
    Ok(manual)
}

// Every file is added with no-clobber semantics. A failed transaction only
// removes new links whose contents are still identical to the staged bytes.
#[derive(Default)]
struct Additions(Vec<(String, PathBuf)>);

impl Additions {
    fn add(&mut self, stage: &Path, dest: &Path) -> Result<()> {
        let hash = hash_file(stage, &AtomicBool::new(false))?.0;
        fs::hard_link(stage, dest).map_err(err)?;
        self.0.push((hash, dest.into()));
        Ok(())
    }
}
impl Drop for Additions {
    fn drop(&mut self) {
        for (hash, dest) in self.0.iter().rev() {
            let stop = AtomicBool::new(false);
            if !dest.symlink_metadata().is_ok_and(|m| m.is_file()) {
                continue;
            }
            if let Ok((actual, _, _)) = hash_file(dest, &stop) {
                if &actual == hash {
                    let _ = fs::remove_file(dest);
                }
            }
        }
    }
}

impl Plan {
    pub(super) fn save_history(&self, tx: &rusqlite::Connection, id: &str) -> Result<()> {
        db::kv_set(tx, &key(id), &serde_json::to_string(self).map_err(err)?)
    }

    pub fn history(data: &Path, id: &str) -> Result<Self> {
        validate::validate_instance_id(id)?;
        let conn = db::init_db(data)?;
        let raw = db::kv_get(&conn, &key(id))?.ok_or("No transfer history")?;
        let mut p: Self = serde_json::from_str(&raw).map_err(err)?;
        if p.schema != 1
            || p.snapshot.len() > p.rows.len()
            || p.rows
                .iter()
                .any(|r| r.release.is_some() == r.reason.is_some())
        {
            return Err("Invalid transfer report".into());
        }
        let paths = read_undo(&conn, id)?.map(|u| u.paths).unwrap_or_default();
        p.mode = Mode::History(id.into(), paths);
        Ok(p)
    }

    pub fn mode_is_history(&self) -> bool {
        matches!(self.mode, Mode::History(..) | Mode::Update { .. })
    }

    pub fn already_present(&self, row: &Row) -> bool {
        matches!(self.mode, Mode::Update { .. })
            && row.release.as_ref().is_some_and(|r| r.url.is_empty())
    }

    pub fn has_manual_changes(&self) -> bool {
        matches!(self.mode, Mode::Update { manual: true, .. })
    }

    pub fn additions(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.release.is_some() && !self.already_present(r))
            .count()
    }

    pub async fn recheck(&self, data: &Path, stop: &AtomicBool) -> Result<Self> {
        let Mode::History(id, _) = &self.mode else {
            return Err("Open the latest report".into());
        };
        target_instance(&db::init_db(data)?, id, &self.target)?;
        let before = scan(data, id, stop)?;
        verify_installed(&before, &self.rows)?;
        if self
            .rows
            .iter()
            .all(|r| r.reason.is_none() || r.reason == Some(Reason::Excluded))
        {
            return self.update_plan(id, before, self.rows.clone());
        }
        let c = catalog::client()?;
        let mut fingerprints = fingerprint::Fingerprints {
            root: None,
            values: self.fingerprints.clone(),
        };
        let (ids, projects) = catalog::search(
            &c,
            &self.snapshot,
            &self.target,
            stop,
            &self.rows,
            &mut fingerprints,
        )
        .await?;
        let mut rows = resolve(&self.snapshot, &ids, projects);
        for row in &mut rows {
            row.reuse = false;
        }
        self.update_plan(id, before, rows)
    }

    fn update_plan(&self, id: &str, before: Vec<Source>, mut rows: Vec<Row>) -> Result<Self> {
        let manual = reconcile(&before, &mut rows)?;
        for old in self.rows.iter().filter_map(|r| r.release.as_ref()) {
            if !rows
                .iter()
                .filter_map(|r| r.release.as_ref())
                .any(|r| r.project == old.project && r.hash == old.hash)
            {
                return Err(format!("Conflict · {}", old.filename));
            }
        }
        Ok(Self {
            worlds: self.worlds.clone(),
            schema: self.schema,
            source_id: self.source_id.clone(),
            preferences_hash: self.preferences_hash.clone(),
            target: self.target.clone(),
            folder: self.folder.clone(),
            platform: self.platform.clone(),
            overrides: self.overrides.clone(),
            fingerprints: self.fingerprints.clone(),
            snapshot: self.snapshot.clone(),
            rows,
            mode: Mode::Update {
                id: id.into(),
                before,
                manual,
            },
            choices: Choices::default(),
        })
    }

    pub(super) async fn apply_update(
        &self,
        data: &Path,
        id: &str,
        before: &[Source],
        stop: &AtomicBool,
    ) -> Result<db::DbInstance> {
        let mut conn = db::init_db(data)?;
        let instance = target_instance(&conn, id, &self.target)?;
        if scan(data, id, stop)? != before {
            return Err("Files changed".into());
        }
        if self.additions() == 0 && !self.has_manual_changes() {
            return Ok(instance);
        }
        let root = validate::instance_root_dir(data, id)?;
        let temp = tempfile::tempdir_in(&root).map_err(err)?;
        let c = catalog::client()?;
        let mut additions = vec![];
        let mut mods = vec![];
        for (n, row) in self.rows.iter().enumerate() {
            let Some(file) = &row.release else { continue };
            let enabled_mod = row.enabled_mod_destination();
            if self.already_present(row) {
                if let Some(path) = enabled_mod {
                    mods.push(root.join("minecraft").join(path));
                }
                continue;
            }
            let stage = temp.path().join(n.to_string());
            install::write_release(&c, file, None, &stage, stop).await?;
            if enabled_mod.is_some() {
                mods.push(stage.clone());
            }
            let path = row.destination().ok_or("Invalid transfer file")?;
            let (kind, name) = path.split_once('/').ok_or("Invalid path")?;
            if !matches!(kind, "mods" | "resourcepacks" | "shaderpacks") {
                return Err("Invalid category".into());
            }
            validate::validate_world_name(name)?;
            additions.push((stage, root.join("minecraft").join(path), file));
        }
        manifests::validate(&self.target, &self.platform, mods, stop)?;
        if scan(data, id, stop)? != before {
            return Err("Files changed".into());
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        target_instance(&tx, id, &self.target)?;
        let existing = db::list_installed_mods(&tx, id)?;
        let mut applied = Additions::default();
        for (stage, dest, file) in additions {
            let parent = dest.parent().unwrap();
            if !directory(parent)? {
                fs::create_dir_all(parent).map_err(err)?;
            }
            applied.add(&stage, &dest)?;
            let project = file.project.split_once(':').ok_or("Invalid project")?.1;
            if existing
                .iter()
                .any(|m| m.mod_id == project || m.filename == file.filename)
            {
                return Err(format!("Already registered · {}", file.filename));
            }
            db::record_installed_mod(
                &tx,
                &db::DbModRecord {
                    instance_id: id.into(),
                    mod_id: project.into(),
                    version: Some(file.id.clone()),
                    filename: file.filename.clone(),
                },
            )?;
        }
        let attempt = uuid::Uuid::new_v4();
        let report = temp.path().join("report");
        fs::write(&report, serde_json::to_vec_pretty(self).map_err(err)?).map_err(err)?;
        applied.add(&report, &root.join(format!("transfer-{attempt}.json")))?;
        let paths = self
            .rows
            .iter()
            .filter(|r| !self.already_present(r))
            .filter_map(Row::destination)
            .collect::<Vec<_>>();
        if !paths.is_empty() {
            remember_update(&tx, id, paths)?;
        } else {
            db::kv_delete(&tx, &undo_key(id))?;
        }
        self.save_history(&tx, id)?;
        check(stop)?;
        tx.commit().map_err(err)?;
        applied.0.clear();
        Ok(instance)
    }
}

#[derive(Serialize, Deserialize)]
struct Undo {
    previous: String,
    paths: Vec<String>,
}

fn undo_key(id: &str) -> String {
    format!("transfer_undo_v1/{id}")
}

fn read_undo(conn: &rusqlite::Connection, id: &str) -> Result<Option<Undo>> {
    db::kv_get(conn, &undo_key(id))?
        .map(|raw| serde_json::from_str(&raw).map_err(err))
        .transpose()
}

pub(super) fn remember_update(
    conn: &rusqlite::Connection,
    id: &str,
    paths: Vec<String>,
) -> Result<()> {
    let previous = db::kv_get(conn, &key(id))?.ok_or("No previous report")?;
    db::kv_set(
        conn,
        &undo_key(id),
        &serde_json::to_string(&Undo { previous, paths }).map_err(err)?,
    )
}

// Keep the archived links even when a later edit prevents restoring the original name.
#[derive(Default)]
struct Moved(Vec<(PathBuf, PathBuf)>);

impl Drop for Moved {
    fn drop(&mut self) {
        for (archive, original) in self.0.iter().rev() {
            let _ = fs::hard_link(archive, original);
        }
    }
}

impl Plan {
    pub fn undo_files(&self) -> &[String] {
        match &self.mode {
            Mode::History(_, paths) => paths,
            _ => &[],
        }
    }

    pub fn undo_update(&self, data: &Path, stop: &AtomicBool) -> Result<db::DbInstance> {
        let Mode::History(id, paths) = &self.mode else {
            return Err("Open the latest report".into());
        };
        let current = scan(data, id, stop)?;
        let root = validate::instance_root_dir(data, id)?;
        let mut conn = db::init_db(data)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        let instance = target_instance(&tx, id, &self.target)?;
        let undo = read_undo(&tx, id)?.ok_or("No update to undo")?;
        if paths.is_empty()
            || paths != &undo.paths
            || db::kv_get(&tx, &key(id))?.as_deref()
                != Some(serde_json::to_string(self).map_err(err)?.as_str())
        {
            return Err("Report changed".into());
        }
        let old: Plan = serde_json::from_str(&undo.previous).map_err(err)?;
        let mut files = Vec::new();
        for path in paths {
            let row = self
                .rows
                .iter()
                .find(|r| r.destination().as_ref() == Some(path))
                .ok_or("Unknown file")?;
            let file = row.release.as_ref().ok_or("Missing release")?;
            let project = file.project.split_once(':').ok_or("Missing project")?.1;
            if row.detail == "manual"
                || old
                    .rows
                    .iter()
                    .any(|r| r.destination().as_ref() == Some(path))
                || !current
                    .iter()
                    .any(|s| &s.path == path && !s.folder && !s.missing && s.matches(file))
            {
                return Err(format!("File changed · {path}"));
            }
            let count = tx.execute("DELETE FROM installed_mods WHERE instance_id=?1 AND mod_id=?2 AND version=?3 AND filename=?4",
                rusqlite::params![id, project, file.id, file.filename]).map_err(err)?;
            if count != 1 {
                return Err(format!("Registration changed · {path}"));
            }
            files.push((root.join("minecraft").join(path), file));
        }
        let archive = root.join(format!("transfer-undo-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&archive).map_err(err)?;
        let mut moved = Moved::default();
        for (path, file) in files {
            check(stop)?;
            let kind = path.parent().unwrap();
            if !directory(kind)? || !path.symlink_metadata().map_err(err)?.is_file() {
                return Err("File changed".into());
            }
            let folder = archive.join(kind.file_name().unwrap());
            fs::create_dir_all(&folder).map_err(err)?;
            let backup = folder.join(path.file_name().unwrap());
            fs::hard_link(&path, &backup).map_err(err)?;
            if !install::verified(&backup, file, stop)? {
                return Err(format!("File changed · {}", file.filename));
            }
            fs::remove_file(&path).map_err(err)?;
            moved.0.push((backup, path));
        }
        db::kv_set(&tx, &key(id), &undo.previous)?;
        db::kv_delete(&tx, &undo_key(id))?;
        check(stop)?;
        tx.commit().map_err(err)?;
        moved.0.clear();
        Ok(instance)
    }
}
