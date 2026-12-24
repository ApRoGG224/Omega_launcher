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
    let mut present = BTreeSet::new();
    for row in rows {
        let Some(file) = &row.release else { continue };
        let expected = row.destination().ok_or("Invalid report")?;
        if !current
            .iter()
            .any(|item| item.path == expected && item.matches(file))
        {
            return Err(format!("File changed · {expected}"));
        }
        present.insert(expected);
    }
    if let Some(other) = current.iter().find(|s| !present.contains(&s.path)) {
        return Err(format!("Manual change · {}", other.path));
    }
    Ok(())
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
        p.mode = Mode::History(id.into());
        Ok(p)
    }

    pub fn mode_is_history(&self) -> bool {
        matches!(self.mode, Mode::History(_) | Mode::Update { .. })
    }

    pub fn already_present(&self, row: &Row) -> bool {
        matches!(self.mode, Mode::Update { .. })
            && row.release.as_ref().is_some_and(|r| r.url.is_empty())
    }

    pub fn additions(&self) -> usize {
        self.rows
            .iter()
            .filter(|r| r.release.is_some() && !self.already_present(r))
            .count()
    }

    pub async fn recheck(&self, data: &Path, stop: &AtomicBool) -> Result<Self> {
        let Mode::History(id) = &self.mode else {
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

    fn update_plan(&self, id: &str, before: Vec<Source>, rows: Vec<Row>) -> Result<Self> {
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
        if self.additions() == 0 {
            return Ok(instance);
        }
        if scan(data, id, stop)? != before {
            return Err("Files changed".into());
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
        let mut applied = Additions::default();
        for (stage, dest, file) in additions {
            let parent = dest.parent().unwrap();
            if !directory(parent)? {
                fs::create_dir_all(parent).map_err(err)?;
            }
            applied.add(&stage, &dest)?;
            let project = file.project.split_once(':').ok_or("Invalid project")?.1;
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
        self.save_history(&tx, id)?;
        check(stop)?;
        tx.commit().map_err(err)?;
        applied.0.clear();
        Ok(instance)
    }
}
