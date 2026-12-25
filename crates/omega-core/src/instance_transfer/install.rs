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
    output: &mut fs::File,
    stop: &AtomicBool,
    tag_path: &Path,
    mut etag: Option<HeaderValue>,
) -> Result<()> {
    let mut offset = output.stream_position().map_err(err)?;
    if offset == r.size {
        return Ok(());
    }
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
            rewind(output)?;
            offset = 0;
        }
        let Ok(mut response) = request.send().await else {
            continue;
        };
        match response.status().as_u16() {
            200 => {
                // A full response to If-Range replaces the prefix, never appends to it.
                rewind(output)?;
                offset = 0;
                etag = response
                    .headers()
                    .get(ETAG)
                    .filter(|tag| {
                        tag.as_bytes().starts_with(b"\"") && tag.as_bytes().ends_with(b"\"")
                    })
                    .cloned();
                if let Some(tag) = etag.as_ref().filter(|v| v.as_bytes().len() <= 1024) {
                    fs::write(tag_path, tag.as_bytes()).map_err(err)?;
                } else {
                    let _ = fs::remove_file(tag_path);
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
    write_with_prefix(c, r, source, path, stop, None).await
}

pub(super) async fn write_with_prefix(
    c: &reqwest::Client,
    r: &Release,
    source: Option<&Path>,
    path: &Path,
    stop: &AtomicBool,
    prefix: Option<recovery::Prefix>,
) -> Result<()> {
    let (partial_path, tag_path) = recovery::checkpoint(path, r);
    let file = fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&partial_path)
        .map_err(err)?;
    let mut output = tempfile::NamedTempFile::from_parts(
        file,
        tempfile::TempPath::try_from_path(partial_path).map_err(err)?,
    );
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
        let tag = if let Some(saved) = prefix {
            let mut input = fs::File::open(saved.path).map_err(err)?.take(r.size);
            let mut buf = vec![0; 65536];
            loop {
                check(stop)?;
                let n = input.read(&mut buf).map_err(err)?;
                if n == 0 {
                    break;
                }
                output.write_all(&buf[..n]).map_err(err)?;
            }
            fs::write(&tag_path, saved.tag.as_bytes()).map_err(err)?;
            Some(saved.tag)
        } else {
            None
        };
        for attempt in 0..2 {
            let initial = if attempt == 0 {
                tag.clone()
            } else {
                rewind(output.as_file_mut())?;
                None
            };
            if let Err(error) = download(c, r, output.as_file_mut(), stop, &tag_path, initial).await
            {
                if !stop.load(Ordering::Acquire)
                    && tag_path.is_file()
                    && !error.starts_with("Download changed")
                {
                    output.as_file().sync_all().map_err(err)?;
                    output.keep().map_err(err)?;
                }
                return Err(error);
            }
            if verified(output.path(), r, stop)? {
                let _ = fs::remove_file(&tag_path);
                return finish_release(output, path, r, stop);
            }
        }
        return Err(format!("Checksum mismatch · {}", r.filename));
    }
    if !verified(output.path(), r, stop)? {
        return Err(format!("Checksum mismatch · {}", r.filename));
    }
    finish_release(output, path, r, stop)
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
        serde_json::to_vec(&(
            preferences(data, id)?,
            super::packs::read(&validate::instance_minecraft_dir(data, id)?)?,
        )).map_err(err)?,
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

    pub fn can_preview_jars(&self) -> bool {
        matches!(self.mode, Mode::New)
            && matches!(
                self.target.loader.as_str(),
                "Fabric" | "Quilt" | "Forge" | "NeoForge"
            )
            && self
                .rows
                .iter()
                .any(|row| row.enabled_mod_destination().is_some())
    }

    pub fn jar_preview_ready(&self) -> bool {
        self.choices.preview.is_some()
    }

    pub fn preview_replacement(&self) -> Option<&str> {
        self.choices.preview.as_ref()?.replacement.as_deref()
    }

    fn can_replace_library(&self, current: &Release) -> bool {
        !current.url.is_empty()
            && !self
                .overrides
                .values()
                .any(|(key, _)| key == &current.project)
            && !self
                .rows
                .iter()
                .filter_map(|row| row.release.as_ref())
                .any(|r| matches!(r.required.get(&current.project), Some(Some(_))))
    }

    pub async fn preview_jars(&self, data: &Path, stop: &AtomicBool) -> Result<Self> {
        if !self.can_preview_jars() {
            return Err("No enabled mods".into());
        }
        if scan(data, &self.source_id, stop)? != self.snapshot {
            return Err("Source changed. Check again.".into());
        }
        let game = validate::instance_minecraft_dir(data, &self.source_id)?;
        let temp = tempfile::tempdir().map_err(err)?;
        fs::create_dir(temp.path().join("mods")).map_err(err)?;
        let client = catalog::client()?;
        let jobs = self.rows.iter().filter_map(|row| {
            let path = temp.path().join(row.enabled_mod_destination()?);
            let release = row.release.as_ref()?;
            let source = row.reuse.then(|| game.join(&row.path));
            let client = &client;
            Some(async move {
                write_release(client, release, source.as_deref(), &path, stop).await?;
                Ok::<_, String>(path)
            })
        });
        let paths = stream::iter(jobs)
            .buffered(3)
            .try_collect::<Vec<_>>()
            .await?;
        let mut search = LibrarySearch {
            client: &client,
            root: temp.path(),
            stop,
            remaining: 32,
            options: Default::default(),
        };
        let mut reviewed = search.solve(self, &paths, &mut BTreeSet::new()).await?;
        let changes = self
            .rows
            .iter()
            .zip(&reviewed.rows)
            .filter_map(|(old, new)| {
                let before = old.release.as_ref()?;
                let after = new.release.as_ref()?;
                (before.id != after.id).then(|| format!("{} → {}", before.filename, after.filename))
            })
            .collect::<Vec<_>>();
        let replacement = (!changes.is_empty()).then(|| changes.join(" · "));
        reviewed.choices.preview = Some(std::sync::Arc::new(PreviewFiles {
            folder: Some(temp),
            replacement,
        }));
        Ok(reviewed)
    }

    pub async fn install(&self, data: &Path, stop: &AtomicBool) -> Result<db::DbInstance> {
        check(stop)?;
        match &self.mode {
            Mode::Update { id, before, .. } => return self.apply_update(data, id, before, stop).await,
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
        for row in &self.rows {
            check(stop)?;
            let Some(r) = &row.release else { continue };
            let dest = game.join(row.destination().unwrap());
            fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
            if r.project.starts_with("local:") && src.join(&row.path).symlink_metadata().map_err(err)?.is_dir() {
                super::packs::copy_folder(&src.join(&row.path), &dest, r, stop)?;
                continue;
            }
            let source = pending
                .source(row, stop)?
                .or_else(|| {
                    let preview = self.choices.preview.as_ref()?;
                    Some(
                        preview
                            .folder
                            .as_ref()?
                            .path()
                            .join(row.enabled_mod_destination()?),
                    )
                })
                .or_else(|| row.reuse.then(|| src.join(&row.path)));
            let prefix = if source.is_none() {
                pending.prefix(row)
            } else {
                None
            };
            jobs.push((r, source, dest, prefix));
            if r.project.starts_with("local:") {
                continue;
            }
            records.push(db::DbModRecord {
                instance_id: id.clone(),
                mod_id: r.project.split_once(':').unwrap().1.into(),
                version: Some(r.id.clone()),
                filename: r.filename.clone(),
            });
        }
        let result =
            stream::iter(jobs)
                .map(|(r, source, dest, prefix)| {
                    let client = &client;
                    async move {
                        write_with_prefix(client, r, source.as_deref(), &dest, stop, prefix).await
                    }
                })
                .buffer_unordered(3)
                .try_collect::<Vec<_>>()
                .await;
        if let Err(error) = result {
            if !stop.load(Ordering::Acquire)
                && ["Network", "HTTP", "Retry in"]
                    .iter()
                    .any(|e| error.starts_with(e))
            {
                let _ = temp.keep();
            }
            return Err(error);
        }
        manifests::validate(
            &self.target,
            &self.platform,
            self.rows
                .iter()
                .filter_map(Row::enabled_mod_destination)
                .map(|path| game.join(path)),
            stop,
        )?;
        super::packs::verify_target(data, &game, &self.target, &self.rows)?;
        super::packs::restore(&src, &game, &self.target.loader, &self.rows)?;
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

pub(super) struct LibrarySearch<'a> {
    pub client: &'a reqwest::Client,
    pub root: &'a Path,
    pub stop: &'a AtomicBool,
    pub remaining: usize,
    pub options: BTreeMap<String, Vec<Release>>,
}

impl LibrarySearch<'_> {
    // Each branch owns its trial JAR until all requirements are satisfied.
    // Only successful branches move files into the preview directory.
    pub async fn solve(
        &mut self,
        plan: &Plan,
        paths: &[std::path::PathBuf],
        changed: &mut BTreeSet<String>,
    ) -> Result<Plan> {
        check(self.stop)?;
        let Some(issue) = manifests::conflict(
            &plan.target,
            &plan.platform,
            paths.iter().cloned(),
            self.stop,
        )?
        else {
            return Ok(plan.clone());
        };
        let Some(path) = issue.path.as_ref() else {
            return Err(issue.message);
        };
        let index = paths
            .iter()
            .position(|p| p == path)
            .ok_or_else(|| issue.message.clone())?;
        let current = plan
            .rows
            .iter()
            .filter(|row| row.enabled_mod_destination().is_some())
            .nth(index)
            .and_then(|row| row.release.as_ref())
            .ok_or_else(|| issue.message.clone())?;
        if self.remaining == 0
            || changed.contains(&current.project)
            || !plan.can_replace_library(current)
        {
            return Err(issue.message);
        }
        if !self.options.contains_key(&current.project) {
            let files = catalog::available(
                self.client,
                &current.project,
                "mods",
                &plan.target,
                None,
                self.stop,
                false,
            )
            .await
            .map_err(|reason| format!("{} · {reason:?}", issue.message))?;
            self.options.insert(current.project.clone(), files);
        }
        let candidates = self.options[&current.project]
            .iter()
            .filter(|file| {
                file.project == current.project
                    && file.id != current.id
                    && issue.accepts(&file.version_number)
                    && file.required == current.required
                    && file.conflicts == current.conflicts
            })
            .take(3)
            .cloned()
            .collect::<Vec<_>>();
        let mut failure = issue.message;
        for file in candidates {
            check(self.stop)?;
            if self.remaining == 0 {
                break;
            }
            let replacement = self.root.join("mods").join(&file.filename);
            if replacement != *path && replacement.exists() {
                continue;
            }
            let mut reviewed = plan.clone();
            reviewed
                .choices
                .projects
                .insert(file.project.clone(), Ok(file.clone()));
            reviewed.rebuild();
            if reviewed.rows.len() != plan.rows.len()
                || reviewed.rows.iter().zip(&plan.rows).any(|(a, b)| {
                    a.reason != b.reason
                        || a.release.as_ref().map(|r| &r.project)
                            != b.release.as_ref().map(|r| &r.project)
                })
            {
                continue;
            }
            self.remaining -= 1;
            let trial = tempfile::tempdir_in(self.root).map_err(err)?;
            let jar = trial.path().join(&file.filename);
            if let Err(error) = write_release(self.client, &file, None, &jar, self.stop).await {
                check(self.stop)?;
                failure = error;
                continue;
            }
            let mut proposed = paths.to_vec();
            proposed[index] = jar.clone();
            changed.insert(current.project.clone());
            let result = Box::pin(self.solve(&reviewed, &proposed, changed)).await;
            changed.remove(&current.project);
            match result {
                Err(error) => {
                    check(self.stop)?;
                    failure = error;
                }
                Ok(solution) => {
                    fs::remove_file(path).map_err(err)?;
                    fs::rename(jar, replacement).map_err(err)?;
                    return Ok(solution);
                }
            }
        }
        Err(failure)
    }
}
