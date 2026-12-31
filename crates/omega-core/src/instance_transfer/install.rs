use super::*;
use crate::{cache, instance_creation, instances_edit};
use futures_util::{stream, StreamExt, TryStreamExt};
use reqwest::header::{HeaderValue, ACCEPT_ENCODING, CONTENT_RANGE, ETAG, IF_RANGE, RANGE};
use std::io::{Seek, SeekFrom, Write};

fn rewind(output: &mut fs::File) -> Result<()> {
    output.set_len(0).map_err(err)?;
    output.seek(SeekFrom::Start(0)).map_err(err)?;
    Ok(())
}

async fn download(
    c: &reqwest::Client,
    r: &Release,
    output: &mut tempfile::NamedTempFile,
    checkpoint: Option<&recovery::Checkpoint>,
    mut etag: Option<HeaderValue>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut offset = output.as_file_mut().stream_position().map_err(err)?;
    let mut delay = 0;
    for attempt in 0..4 {
        if delay > 60 {
            return Err(format!("Retry in {delay} s · {}", r.filename));
        }
        for _ in 0..delay * 10 {
            check(stop)?;
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        check(stop)?;
        delay = 1u64 << attempt;
        let mut request = c.get(&r.url).header(ACCEPT_ENCODING, "identity");
        if let Some(tag) = etag.as_ref().filter(|_| offset > 0 && offset < r.size) {
            request = request
                .header(RANGE, format!("bytes={offset}-"))
                .header(IF_RANGE, tag);
        } else {
            if let Some(checkpoint) = checkpoint {
                checkpoint.clear();
            }
            rewind(output.as_file_mut())?;
            offset = 0;
        }
        let Ok(mut response) = request.send().await else {
            continue;
        };
        match response.status().as_u16() {
            200 => {
                // A full response to If-Range replaces the prefix, never appends to it.
                rewind(output.as_file_mut())?;
                offset = 0;
                etag = response
                    .headers()
                    .get(ETAG)
                    .filter(|tag| recovery::strong_etag(tag))
                    .cloned();
                if let Some(checkpoint) = checkpoint {
                    checkpoint.record(output.path(), etag.as_ref())?;
                }
            }
            206 if offset > 0 => {
                let range = format!("bytes {offset}-{}/{}", r.size - 1, r.size);
                if response.headers().get(ETAG) != etag.as_ref()
                    || response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|s| s.to_str().ok())
                        != Some(range.as_str())
                {
                    return Err(format!("Download changed · {}", r.filename));
                }
            }
            416 if offset > 0 => {
                etag = None;
                continue;
            }
            429 | 500..=599 if attempt < 3 => {
                delay = response
                    .headers()
                    .get("Retry-After")
                    .and_then(|v| v.to_str().ok()?.parse::<u64>().ok())
                    .unwrap_or(delay);
                continue;
            }
            _ => return Err(format!("HTTP {} · {}", response.status(), r.filename)),
        }
        loop {
            check(stop)?;
            match response.chunk().await {
                Ok(Some(chunk)) => {
                    if chunk.len() as u64 > r.size - offset {
                        return Err("File larger than expected".into());
                    }
                    output.write_all(&chunk).map_err(err)?;
                    offset += chunk.len() as u64;
                }
                Ok(None) if offset == r.size => return Ok(()),
                _ => break,
            }
        }
    }
    Err(format!("Network · {}", r.filename))
}

pub(super) fn verified(path: &Path, r: &Release, stop: &AtomicBool) -> Result<bool> {
    let (sha512, sha1, size) = hash_file(path, stop)?;
    Ok(size == r.size && (r.hash == sha512 || r.hash == sha1))
}

pub(super) async fn write_release(
    c: &reqwest::Client,
    r: &Release,
    source: Option<&Path>,
    path: &Path,
    stop: &AtomicBool,
) -> Result<()> {
    write_release_with_checkpoint(c, r, source, path, None, stop).await
}

async fn write_release_with_checkpoint(
    c: &reqwest::Client,
    r: &Release,
    source: Option<&Path>,
    path: &Path,
    checkpoint: Option<recovery::Checkpoint>,
    stop: &AtomicBool,
) -> Result<()> {
    let mut output = tempfile::Builder::new()
        .prefix(recovery::PART_PREFIX)
        .suffix(".part")
        .tempfile_in(path.parent().ok_or("Invalid destination")?)
        .map_err(err)?;
    if let Some(path) = source {
        copy_prefix(
            fs::File::open(path).map_err(err)?.take(r.size.saturating_add(1)),
            output.as_file_mut(),
            stop,
        )?;
    } else {
        let mut tag = None;
        if let Some((checkpoint, previous)) = checkpoint.as_ref()
            .and_then(|checkpoint| checkpoint.previous.as_ref().map(|previous| (checkpoint, previous)))
        {
            if let Ok(file) = fs::File::open(&previous.path) {
                let copied = copy_prefix(file.take(r.size), output.as_file_mut(), stop)?;
                if copied > 0 && copied < r.size {
                    tag = Some(previous.etag.clone());
                    checkpoint.record(output.path(), tag.as_ref())?;
                }
            }
        }
        download(c, r, &mut output, checkpoint.as_ref(), tag, stop).await?;
        if !verified(output.path(), r, stop)? {
            check(stop)?;
            download(c, r, &mut output, checkpoint.as_ref(), None, stop).await?;
        } else {
            return finish_checkpoint(output, path, r, checkpoint, stop);
        }
    }
    if !verified(output.path(), r, stop)? {
        return Err(format!("Checksum mismatch · {}", r.filename));
    }
    finish_checkpoint(output, path, r, checkpoint, stop)
}

fn copy_prefix(mut input: impl Read, output: &mut fs::File, stop: &AtomicBool) -> Result<u64> {
    let mut buf = vec![0; 65536];
    let mut total = 0;
    loop {
        check(stop)?;
        let count = input.read(&mut buf).map_err(err)?;
        if count == 0 {
            return Ok(total);
        }
        output.write_all(&buf[..count]).map_err(err)?;
        total += count as u64;
    }
}

fn finish_checkpoint(
    output: tempfile::NamedTempFile,
    path: &Path,
    r: &Release,
    checkpoint: Option<recovery::Checkpoint>,
    stop: &AtomicBool,
) -> Result<()> {
    finish_release(output, path, r, stop)?;
    if let Some(checkpoint) = checkpoint {
        checkpoint.clear();
    }
    Ok(())
}

fn finish_release(
    output: tempfile::NamedTempFile,
    path: &Path,
    r: &Release,
    stop: &AtomicBool,
) -> Result<()> {
    output.as_file().sync_all().map_err(err)?;
    let mut zip = zip::ZipArchive::new(output.reopen().map_err(err)?).map_err(err)?;
    if zip.is_empty() {
        return Err(format!("Empty archive · {}", r.filename));
    }
    if zip.len() > 100_000 {
        return Err(format!("Too many entries · {}", r.filename));
    }
    let mut total = 0u64;
    for index in 0..zip.len() {
        check(stop)?;
        let entry = zip.by_index_raw(index).map_err(err)?;
        total = total.saturating_add(entry.size());
        if total > 8 * 1024 * 1024 * 1024
            || entry.enclosed_name().is_none()
            || entry.is_symlink()
            || entry.name().contains(['\\', ':'])
            || entry.name().split('/').any(|part| part == "..")
        {
            return Err(format!("Unsafe archive · {}", r.filename));
        }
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
        let mut pending = recovery::Pending::begin(data, temp.path(), self, stop)?;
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
        for (index, row) in self.rows.iter().enumerate() {
            check(stop)?;
            let Some(r) = &row.release else { continue };
            let dest = game.join(row.destination().unwrap());
            fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
            let source = pending
                .source(row, stop)?
                .or_else(|| row.reuse.then(|| src.join(&row.path)));
            let checkpoint = source.is_none().then(|| pending.checkpoint(index, row)).transpose()?;
            jobs.push((r, source, dest, checkpoint));
            records.push(db::DbModRecord {
                instance_id: id.clone(),
                mod_id: r.project.split_once(':').unwrap().1.into(),
                version: Some(r.id.clone()),
                filename: r.filename.clone(),
            });
        }
        stream::iter(jobs)
            .map(|(r, source, dest, checkpoint)| {
                let client = &client;
                async move {
                    write_release_with_checkpoint(client, r, source.as_deref(), &dest, checkpoint, stop).await
                }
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
        pending.complete();
        Ok(instance)
    }
}
