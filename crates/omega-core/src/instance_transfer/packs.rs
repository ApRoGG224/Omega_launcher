use super::*;

fn setting(path: &Path, key: &str) -> Result<Option<String>> {
    let meta = match path.symlink_metadata() {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(e)),
    };
    if !meta.is_file() || meta.len() > 1024 * 1024 {
        return Ok(None);
    }
    let mut text = String::new();
    if fs::File::open(path)
        .map_err(err)?
        .take(1024 * 1024 + 1)
        .read_to_string(&mut text)
        .is_err()
        || text.len() > 1024 * 1024
    {
        return Ok(None);
    }
    let mut matches = text.lines().filter_map(|line| line.strip_prefix(key));
    let Some(value) = matches.next() else {
        return Ok(None);
    };
    Ok(matches.next().is_none().then(|| value.to_owned()))
}

#[derive(Serialize, Default)]
pub(super) struct Active {
    layers: Vec<String>,
    iris: Option<String>,
    oculus: Option<String>,
}

pub(super) fn read(game: &Path) -> Result<Active> {
    let layers = setting(&game.join("options.txt"), "resourcePacks:")?
        .and_then(|line| serde_json::from_str::<Vec<String>>(&line).ok())
        .unwrap_or_default();
    let config = game.join("config");
    let mut active = Active {
        layers,
        ..Default::default()
    };
    if config.symlink_metadata().is_ok_and(|m| m.is_dir()) {
        for (file, out) in [
            ("iris.properties", &mut active.iris),
            ("oculus.properties", &mut active.oculus),
        ] {
            let path = config.join(file);
            if setting(&path, "enableShaders=")?.as_deref() == Some("true") {
                *out = setting(&path, "shaderPack=")?;
            }
        }
    }
    Ok(active)
}

pub(super) fn restore(source: &Path, game: &Path, loader: &str, rows: &[Row]) -> Result<()> {
    let active = read(source)?;
    let mut layers = Vec::new();
    let mut mapped = false;
    for layer in active.layers {
        if layer == "vanilla" {
            layers.push(layer);
            continue;
        }
        let Some(name) = layer.strip_prefix("file/") else {
            continue;
        };
        if let Some(release) = rows
            .iter()
            .find(|r| r.path == format!("resourcepacks/{name}") && !r.path.ends_with(".disabled"))
            .and_then(|r| r.release.as_ref())
        {
            layers.push(format!("file/{}", release.filename));
            mapped = true;
        }
    }
    if mapped {
        let json = serde_json::to_string(&layers).map_err(err)?;
        fs::write(game.join("options.txt"), format!("resourcePacks:{json}\n")).map_err(err)?;
    }
    if active.iris.is_none() && active.oculus.is_none() {
        return Ok(());
    }
    let engines = rows
        .iter()
        .filter_map(Row::enabled_mod_destination)
        .filter_map(|file| manifests::declared_mods(&game.join(file), loader).ok())
        .flatten()
        .map(|(id, _)| id)
        .collect::<BTreeSet<_>>();
    for (engine, selected) in [("iris", active.iris), ("oculus", active.oculus)] {
        let Some(name) = selected else { continue };
        if !engines.contains(engine) || name.ends_with(".disabled") {
            continue;
        }
        let Some(release) = rows
            .iter()
            .find(|r| r.path == format!("shaderpacks/{name}"))
            .and_then(|r| r.release.as_ref())
        else {
            continue;
        };
        if !release
            .loaders
            .iter()
            .any(|l| l.eq_ignore_ascii_case(engine))
            || !release
                .filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b" .-_()+".contains(&b))
        {
            continue;
        }
        let config = game.join("config");
        fs::create_dir_all(&config).map_err(err)?;
        fs::write(
            config.join(format!("{engine}.properties")),
            format!("enableShaders=true\nshaderPack={}\n", release.filename),
        )
        .map_err(err)?;
    }
    Ok(())
}

const META_LIMIT: u64 = 256 * 1024;

fn json(reader: impl Read) -> Option<serde_json::Value> {
    let mut bytes = Vec::new();
    reader.take(META_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > META_LIMIT {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

fn metadata(path: &Path, entry: &str) -> Option<serde_json::Value> {
    let meta = path.symlink_metadata().ok()?;
    if meta.is_dir() {
        let file = path.join(entry);
        if !file.symlink_metadata().ok()?.is_file() {
            return None;
        }
        return json(fs::File::open(file).ok()?);
    }
    if !meta.is_file() {
        return None;
    }
    let mut jar = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    let file = jar.by_name(entry).ok()?;
    if file.is_symlink() || file.size() > META_LIMIT {
        return None;
    }
    json(file)
}

fn target_format(data: &Path, version: &str) -> Option<u64> {
    if version.is_empty()
        || version == ".."
        || version == "."
        || !version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
    {
        return None;
    }
    let path = data
        .join("versions")
        .join(version)
        .join(format!("{version}.jar"));
    let info = metadata(&path, "version.json")?;
    if info["id"] != version {
        return None;
    }
    info["pack_version"]["resource"].as_u64()
}

fn accepts(pack: &serde_json::Value, target: u64) -> Option<bool> {
    let (min, max) = if pack.get("min_format").is_some() || pack.get("max_format").is_some() {
        (pack["min_format"].as_u64()?, pack["max_format"].as_u64()?)
    } else if let Some(range) = pack.get("supported_formats") {
        match range {
            serde_json::Value::Number(n) => (n.as_u64()?, n.as_u64()?),
            serde_json::Value::Array(items) if items.len() == 2 => {
                (items[0].as_u64()?, items[1].as_u64()?)
            }
            serde_json::Value::Object(_) => (
                range["min_inclusive"].as_u64()?,
                range["max_inclusive"].as_u64()?,
            ),
            _ => return None,
        }
    } else {
        let value = pack["pack_format"].as_u64()?;
        (value, value)
    };
    if min == 0 || min > max {
        return None;
    }
    Some((min..=max).contains(&target))
}

pub(super) fn local_packs(
    data: &Path,
    game: &Path,
    target: &InstanceTemplate,
    sources: &[Source],
    ids: &mut [std::result::Result<String, Reason>],
    projects: &mut Projects,
) {
    if !sources.iter().any(|s| s.kind() == "resourcepacks") {
        return;
    }
    let Some(format) = target_format(data, &target.version) else {
        return;
    };
    for (s, id) in sources.iter().zip(ids) {
        if s.kind() != "resourcepacks" || s.missing || s.sha512.is_empty() || s.disabled() {
            continue;
        }
        let Some(name) = s.path.strip_prefix("resourcepacks/") else {
            continue;
        };
        if !s.folder && !name.to_ascii_lowercase().ends_with(".zip") {
            continue;
        }
        let Some(doc) = metadata(&game.join(&s.path), "pack.mcmeta") else {
            continue;
        };
        let Some(valid) = accepts(&doc["pack"], format) else {
            continue;
        };
        if let Ok(key) = id {
            if !valid
                && projects
                    .get(key)
                    .is_some_and(|r| r.as_ref().is_ok_and(|r| s.matches(r)))
            {
                projects.insert(key.clone(), Err(Reason::NoVersion));
            }
            continue;
        }
        if !matches!(id, Err(Reason::Unknown | Reason::Unsupported)) {
            continue;
        }
        if !valid {
            *id = Err(Reason::NoVersion);
            continue;
        }
        if validate::validate_world_name(name).ok() != Some(name)
            || name.contains(':')
            || name.contains(char::is_control)
        {
            continue;
        }
        let key = format!("local:{}", s.sha512);
        projects.insert(
            key.clone(),
            Ok(Release {
                project: key.clone(),
                id: format!("pack-{format}"),
                filename: name.to_owned(),
                channel: "local".into(),
                version_number: format.to_string(),
                loaders: vec!["minecraft".into()],
                size: s.size,
                hash: s.sha512.clone(),
                url: String::new(),
                required: BTreeMap::new(),
                conflicts: BTreeSet::new(),
            }),
        );
        *id = Ok(key);
    }
}

pub(super) fn copy_folder(
    source: &Path,
    dest: &Path,
    r: &Release,
    stop: &AtomicBool,
) -> Result<()> {
    use std::io::Write;
    let mut files = Vec::new();
    worlds::walk(source, source, 0, &mut files, stop)?;
    fs::create_dir(dest).map_err(err)?;
    let mut buf = vec![0; 65536];
    for name in files {
        check(stop)?;
        let path = dest.join(&name);
        fs::create_dir_all(path.parent().unwrap()).map_err(err)?;
        let mut file = fs::File::open(source.join(name)).map_err(err)?;
        let mut out = fs::File::create_new(path).map_err(err)?;
        loop {
            check(stop)?;
            let n = file.read(&mut buf).map_err(err)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(err)?;
        }
    }
    let copied = worlds::inventory(dest.parent().unwrap(), &r.filename, stop, None)?;
    if copied.digest != r.hash || copied.size != r.size {
        return Err("Resource pack changed".into());
    }
    Ok(())
}

pub(super) fn verify_target(
    data: &Path,
    game: &Path,
    target: &InstanceTemplate,
    rows: &[Row],
) -> Result<()> {
    if !rows
        .iter()
        .any(|r| r.path.starts_with("resourcepacks/") && r.release.is_some())
    {
        return Ok(());
    }
    let format = target_format(data, &target.version);
    for row in rows.iter().filter(|r| r.path.starts_with("resourcepacks/")) {
        let Some(release) = &row.release else {
            continue;
        };
        let path = game.join(row.destination().unwrap());
        let checked = format
            .and_then(|f| metadata(&path, "pack.mcmeta").and_then(|doc| accepts(&doc["pack"], f)));
        if checked == Some(false)
            || (release.project.starts_with("local:") && checked != Some(true))
        {
            return Err(format!(
                "pack.mcmeta · {} · Minecraft {}",
                release.filename, target.version
            ));
        }
    }
    Ok(())
}
