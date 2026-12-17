use super::*;
use crate::{cache, instance_creation, instances_edit};
use futures_util::{stream, StreamExt, TryStreamExt};
use std::io::Write;

async fn fetch(c: &reqwest::Client, r: &Release, stop: &AtomicBool) -> Result<reqwest::Response> {
    for delay in [1u64, 2, 4, 0] {
        check(stop)?;
        let wait = match c.get(&r.url).send().await {
            Ok(response) if response.status() == 200 => return Ok(response),
            Ok(response)
                if delay == 0
                    || (!response.status().is_server_error() && response.status() != 429) =>
            {
                return Err(format!("HTTP {} · {}", response.status(), r.filename))
            }
            Ok(response) => response
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                .unwrap_or(delay),
            Err(_) if delay == 0 => return Err(format!("Network · {}", r.filename)),
            Err(_) => delay,
        };
        if wait > 60 {
            return Err(format!("Retry in {wait} s · {}", r.filename));
        }
        tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
    }
    Err(format!("Network · {}", r.filename))
}

pub(super) async fn write_release(
    c: &reqwest::Client,
    r: &Release,
    source: Option<&Path>,
    path: &Path,
    stop: &AtomicBool,
) -> Result<()> {
    let mut output = tempfile::Builder::new()
        .suffix(".part")
        .tempfile_in(path.parent().ok_or("Invalid destination")?)
        .map_err(err)?;
    if let Some(path) = source {
        let mut file = fs::File::open(path).map_err(err)?;
        let mut buf = vec![0; 65536];
        loop {
            check(stop)?;
            let n = file.read(&mut buf).map_err(err)?;
            if n == 0 {
                break;
            }
            output.write_all(&buf[..n]).map_err(err)?;
        }
    } else {
        let mut response = fetch(c, r, stop).await?;
        let mut remaining = r.size;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|_| format!("Network · {}", r.filename))?
        {
            check(stop)?;
            remaining = remaining
                .checked_sub(chunk.len() as u64)
                .ok_or("File larger than expected")?;
            output.write_all(&chunk).map_err(err)?;
        }
    }
    output.as_file().sync_all().map_err(err)?;
    let (sha512, sha1, size) = hash_file(output.path(), stop)?;
    if size != r.size || (r.hash != sha512 && r.hash != sha1) {
        return Err(format!("Checksum mismatch · {}", r.filename));
    }
    let zip = zip::ZipArchive::new(output.reopen().map_err(err)?).map_err(err)?;
    if zip.is_empty() {
        return Err(format!("Empty archive · {}", r.filename));
    }
    drop(zip);
    output.persist_noclobber(path).map_err(err)?;
    Ok(())
}

// Copy only local window and console preferences. Commands, account bindings,
// auto-connect targets, JVM arguments and machine paths never cross instances.
fn preferences(data: &Path, id: &str) -> Result<instances_edit::InstanceConfigData> {
    let path = validate::instance_root_dir(data, id)?.join("instance_config.json");
    let file = match path.symlink_metadata() {
        Ok(m) if m.is_file() && m.len() <= 512 * 1024 => fs::File::open(path).map_err(err)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        _ => return Err("Invalid instance_config.json".into()),
    };
    let source: instances_edit::InstanceConfigData =
        serde_json::from_reader(file.take(512 * 1024 + 1)).map_err(err)?;
    Ok(instances_edit::InstanceConfigData {
        fullscreen: source.fullscreen,
        window_width: source.window_width.filter(|v| (320..=16384).contains(v)),
        window_height: source.window_height.filter(|v| (240..=16384).contains(v)),
        show_console_on_start: source.show_console_on_start,
        show_console_on_crash: source.show_console_on_crash,
        hide_console_on_exit: source.hide_console_on_exit,
        ..Default::default()
    })
}

pub(super) fn preferences_digest(data: &Path, id: &str) -> Result<String> {
    Ok(hex::encode(Sha512::digest(
        serde_json::to_vec(&preferences(data, id)?).map_err(err)?,
    )))
}

impl Plan {
    pub fn summary(&self) -> String {
        let mut lines = vec![format!(
            "{} · {} · {}",
            self.target.name, self.target.version, self.platform
        )];
        for row in &self.rows {
            if let Some(r) = &row.release {
                lines.push(format!(
                    "{} -> {} · {} · {}",
                    row.path,
                    row.destination().unwrap(),
                    r.project,
                    r.id
                ));
            } else {
                lines.push(format!(
                    "{} · {:?} {}",
                    row.path,
                    row.reason.unwrap(),
                    row.detail
                ));
            }
        }
        for w in &self.worlds {
            lines.push(format!(
                "{} · {} · {} bytes",
                w.name,
                if w.selected {
                    "world-backups/ZIP"
                } else {
                    "excluded"
                },
                w.size
            ));
        }
        lines.join("\n")
    }

    pub fn export(&self, dir: &Path) -> Result<()> {
        let tag = uuid::Uuid::new_v4();
        for (ext, bytes) in [
            ("json", serde_json::to_vec_pretty(self).map_err(err)?),
            ("txt", self.summary().into_bytes()),
        ] {
            let mut file =
                fs::File::create_new(dir.join(format!("transfer-{tag}.{ext}"))).map_err(err)?;
            file.write_all(&bytes).map_err(err)?;
        }
        Ok(())
    }

    pub async fn install(&self, data: &Path, stop: &AtomicBool) -> Result<db::DbInstance> {
        check(stop)?;
        match &self.mode {
            Mode::Update { id, before } => return self.apply_update(data, id, before, stop).await,
            Mode::New => (),
            _ => return Err("A fresh compatibility check is required".into()),
        }
        let limit = instance_creation::ram_limit(cache::get_system_memory_info().total_ram_mb);
        if !(512..=limit).contains(&self.target.ram_mb) {
            return Err(format!("RAM · 512–{limit} MB"));
        }
        if scan(data, &self.source_id, stop)? != self.snapshot
            || preferences_digest(data, &self.source_id)? != self.preferences_hash
        {
            return Err("Source changed. Check again.".into());
        }
        let instances = data.join("instances");
        fs::create_dir_all(&instances).map_err(err)?;
        #[cfg(unix)]
        {
            let space = rustix::fs::statvfs(&instances).map_err(err)?;
            if space.f_bavail.saturating_mul(space.f_frsize) < self.bytes(false) + 1024 * 1024 {
                return Err("Not enough disk space".into());
            }
        }
        // A unique directory stays invisible to the launcher until SQLite commits.
        // Dropping TempDir removes only files owned by this attempt.
        let temp = tempfile::Builder::new()
            .prefix("inst_transfer_")
            .rand_bytes(24)
            .tempdir_in(instances)
            .map_err(err)?;
        let id = temp
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let game = temp.path().join("minecraft");
        fs::create_dir(&game).map_err(err)?;
        let src = validate::instance_minecraft_dir(data, &self.source_id)?;
        let client = catalog::client()?;
        let mut records = vec![];
        let mut jobs = vec![];
        for row in &self.rows {
            check(stop)?;
            let Some(r) = &row.release else { continue };
            let dest = game.join(row.destination().unwrap());
            fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
            let source = row.reuse.then(|| src.join(&row.path));
            jobs.push((r, source, dest));
            records.push(db::DbModRecord {
                instance_id: id.clone(),
                mod_id: r.project.split_once(':').unwrap().1.into(),
                version: Some(r.id.clone()),
                filename: r.filename.clone(),
            });
        }
        stream::iter(jobs)
            .map(|(r, source, dest)| {
                let client = &client;
                async move { write_release(client, r, source.as_deref(), &dest, stop).await }
            })
            .buffer_unordered(3)
            .try_collect::<Vec<_>>()
            .await?;
        for world in self.worlds.iter().filter(|world| world.selected) {
            worlds::archive(&src, temp.path(), world, stop)?;
        }
        let mut config = preferences(data, &self.source_id)?;
        config.max_memory_mb = Some(self.target.ram_mb);
        instances_edit::save_instance_config(data, &id, &config)?;
        fs::write(
            temp.path().join("transfer.json"),
            serde_json::to_vec_pretty(self).map_err(err)?,
        )
        .map_err(err)?;
        fs::write(temp.path().join("transfer.txt"), self.summary()).map_err(err)?;
        if scan(data, &self.source_id, stop)? != self.snapshot
            || preferences_digest(data, &self.source_id)? != self.preferences_hash
        {
            return Err("Source changed. Check again.".into());
        }
        let mut conn = db::init_db(data)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        if let Some(folder) = &self.folder {
            if !db::load_instance_folders(&tx)?
                .unwrap_or_default()
                .iter()
                .any(|f| &f.id == folder)
            {
                return Err("Folder no longer exists".into());
            }
        }
        let existing = db::load_instances(&tx)?;
        if existing.iter().any(|i| i.id == id) || !existing.iter().any(|i| i.id == self.source_id) {
            return Err("Instance list changed".into());
        }
        let mut name = self.target.name.clone();
        let mut suffix = 2;
        while existing.iter().any(|i| i.name == name) {
            name = format!("{} ({suffix})", self.target.name);
            suffix += 1;
        }
        let instance = db::DbInstance {
            id,
            name,
            mc_version: self.target.version.clone(),
            loader: self.target.loader.clone(),
            x: 0.,
            y: 0.,
            icon: Some(self.target.icon.clone()),
            group_name: self.folder.clone(),
            play_time_ms: Some(0),
            last_played_at: None,
        };
        db::create_instance(&tx, &instance)?;
        self.save_history(&tx, &instance.id)?;
        for r in records {
            db::record_installed_mod(&tx, &r)?
        }
        check(stop)?;
        tx.commit().map_err(err)?;
        let _ = temp.keep();
        Ok(instance)
    }
}
