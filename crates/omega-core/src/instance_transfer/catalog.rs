use super::*;
use reqwest::{Client, RequestBuilder};
use serde_json::{json, Value};
use std::time::Duration;

type Lookup<T> = std::result::Result<T, Reason>;
const MR: &str = "https://api.modrinth.com/v2";
const CF: &str = "https://api.curseforge.com/v1";

// Only file servers may redirect. API calls can carry provider credentials.
fn provider(url: &reqwest::Url) -> Option<&'static str> {
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    match url.host_str()? {
        "cdn.modrinth.com" => Some("mr"),
        "edge.forgecdn.net" | "mediafilez.forgecdn.net" | "media.forgecdn.net" => Some("cf"),
        _ => None,
    }
}

fn allowed_redirect(previous: &[reqwest::Url], dest: &reqwest::Url) -> bool {
    let Some(source) = previous.first().and_then(provider) else {
        return false;
    };
    previous.len() <= 4 && !previous.contains(dest) && provider(dest) == Some(source)
}

pub(super) fn client() -> Result<Client> {
    Client::builder()
        .user_agent("OmegaLauncher/instance-transfer")
        .timeout(Duration::from_secs(60))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if allowed_redirect(attempt.previous(), attempt.url()) {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(err)
}

async fn json(request: RequestBuilder) -> Lookup<Value> {
    let mut response = request.send().await.map_err(|_| Reason::Network)?;
    match response.status().as_u16() {
        200 => (),
        404 => return Err(Reason::Unknown),
        429 => return Err(Reason::RateLimited),
        401 | 403 => return Err(Reason::Restricted),
        _ => return Err(Reason::Network),
    }
    let mut bytes = vec![];
    while let Some(chunk) = response.chunk().await.map_err(|_| Reason::Network)? {
        if bytes.len() + chunk.len() > 32 * 1024 * 1024 {
            return Err(Reason::Network);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Reason::Network)
}

pub(super) async fn platform(c: &Client, t: &InstanceTemplate) -> Result<String> {
    use crate::installer::{neoforge_version_prefix, pick_forge_promo_version};
    let v = &t.version;
    let get = |url: String| async move {
        json(c.get(url))
            .await
            .map_err(|e| format!("Minecraft {v} · {e:?}"))
    };
    let manifest =
        get("https://launchermeta.mojang.com/mc/game/version_manifest_v2.json".into()).await?;
    let url = manifest["versions"]
        .as_array()
        .and_then(|list| list.iter().find(|i| i["id"] == *v))
        .and_then(|i| i["url"].as_str())
        .ok_or("Unknown Minecraft version")?;
    let game = get(url.into()).await?;
    if game["downloads"]["client"]["url"].as_str().is_none() {
        return Err(format!("Minecraft {v} · No client"));
    }
    let java = game["javaVersion"]["majorVersion"].as_u64().unwrap_or(8);
    let loader = match t.loader.as_str() {
        "Vanilla" => Some(String::new()),
        "Fabric" | "Quilt" => {
            let host = if t.loader == "Fabric" {
                "meta.fabricmc.net/v2"
            } else {
                "meta.quiltmc.org/v3"
            };
            let list = get(format!(
                "https://{host}/versions/loader/{}",
                urlencoding::encode(v)
            ))
            .await?;
            list[0]["loader"]["version"].as_str().map(String::from)
        }
        "Forge" => {
            let data = get(
                "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json"
                    .into(),
            )
            .await?;
            pick_forge_promo_version(&data["promos"], v)
        }
        "NeoForge" => {
            let data = get(
                "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge"
                    .into(),
            )
            .await?;
            let prefix = neoforge_version_prefix(v);
            data["versions"]
                .as_array()
                .and_then(|list| {
                    list.iter()
                        .rev()
                        .filter_map(Value::as_str)
                        .find(|s| s.starts_with(&prefix))
                })
                .map(String::from)
        }
        _ => None,
    }
    .ok_or_else(|| format!("{} · Minecraft {v} · No loader", t.loader))?;
    Ok(format!("{} {loader} · Java {java}", t.loader))
}

pub(super) fn valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
fn array(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], |v| v)
}
fn has(items: &Value, value: &str) -> bool {
    array(items)
        .iter()
        .filter_map(Value::as_str)
        .any(|s| s.eq_ignore_ascii_case(value))
}

fn portable_filename(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_uppercase();
    !stem.is_empty()
        && name.len() <= 240
        && !name.contains(['<', '>', '"', '|', '?', '*'])
        && !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        && !["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|v| {
                matches!(
                    v,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        })
}

fn checked_release(r: Release, kind: &str) -> Lookup<Release> {
    let name = r.filename.to_lowercase();
    let cf = r.project.starts_with("cf:");
    let trusted = reqwest::Url::parse(&r.url).ok().and_then(|u| provider(&u))
        == Some(if cf { "cf" } else { "mr" });
    if !trusted
        || r.hash.len() != if cf { 40 } else { 128 }
        || !r.hash.bytes().all(|b| b.is_ascii_hexdigit())
        || r.size == 0
        || r.size > 2 * 1024 * 1024 * 1024
        || !valid_id(&r.id)
        || validate::validate_world_name(&name).is_err()
        || !portable_filename(&name)
        || name.trim() != name
        || name.contains(':')
        || name.chars().any(char::is_control)
        || !name.ends_with(if kind == "mods" { ".jar" } else { ".zip" })
        || ["-sources.", "-dev.", "-server.", "-javadoc."]
            .iter()
            .any(|s| name.contains(s))
    {
        return Err(Reason::Restricted);
    }
    Ok(r)
}

fn modrinth(v: &Value, project: &str, kind: &str, t: &InstanceTemplate) -> Lookup<Release> {
    modrinth_channel(v, project, kind, t, false)
}

fn modrinth_channel(
    v: &Value,
    project: &str,
    kind: &str,
    t: &InstanceTemplate,
    preview: bool,
) -> Lookup<Release> {
    let channel = v["version_type"].as_str().unwrap_or("");
    if v["project_id"] != project
        || !(channel == "release" || (preview && matches!(channel, "beta" | "alpha")))
        || v["status"] != "listed"
        || !array(&v["game_versions"]).iter().any(|g| g == &t.version)
    {
        return Err(Reason::NoVersion);
    }
    if v["environment"] == "server_only"
        || (kind == "mods" && (t.loader == "Vanilla" || !has(&v["loaders"], &t.loader)))
        || (kind == "resourcepacks" && !has(&v["loaders"], "minecraft"))
        || (kind == "shaderpacks" && !has(&v["loaders"], "iris") && !has(&v["loaders"], "optifine"))
    {
        return Err(Reason::Loader);
    }
    let files = array(&v["files"]);
    let file = files
        .iter()
        .find(|f| f["primary"] == true)
        .or_else(|| (files.len() == 1).then(|| &files[0]))
        .ok_or(Reason::Restricted)?;
    let mut r = Release {
        project: format!("mr:{project}"),
        channel: channel.into(),
        version_number: v["version_number"].as_str().unwrap_or_default().into(),
        loaders: array(&v["loaders"])
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        id: v["id"].as_str().unwrap_or_default().into(),
        filename: file["filename"].as_str().unwrap_or_default().into(),
        size: file["size"].as_u64().unwrap_or_default(),
        hash: file["hashes"]["sha512"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase(),
        url: file["url"].as_str().unwrap_or_default().into(),
        required: BTreeMap::new(),
        conflicts: BTreeSet::new(),
    };
    for dep in array(&v["dependencies"]) {
        let ty = dep["dependency_type"].as_str().unwrap_or_default();
        if !matches!(ty, "required" | "incompatible") {
            continue;
        }
        let id = dep["project_id"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or(Reason::Dependency)?;
        if ty == "required" {
            r.required.insert(
                format!("mr:{id}"),
                dep["version_id"].as_str().map(String::from),
            );
        } else {
            r.conflicts.insert(format!("mr:{id}"));
        }
    }
    checked_release(r, kind)
}

fn cf_hash(f: &Value) -> &str {
    array(&f["hashes"])
        .iter()
        .find(|h| h["algo"] == 1)
        .and_then(|h| h["value"].as_str())
        .unwrap_or_default()
}

fn curseforge(f: &Value, project: &str, kind: &str, t: &InstanceTemplate) -> Lookup<Release> {
    curseforge_channel(f, project, kind, t, false)
}

fn curseforge_channel(
    f: &Value,
    project: &str,
    kind: &str,
    t: &InstanceTemplate,
    preview: bool,
) -> Lookup<Release> {
    let channel = match f["releaseType"].as_u64() {
        Some(1) => "release",
        Some(2) if preview => "beta",
        Some(3) if preview => "alpha",
        _ => return Err(Reason::NoVersion),
    };
    if f["modId"].as_u64().map(|id| id.to_string()).as_deref() != Some(project)
        || !array(&f["gameVersions"]).iter().any(|g| g == &t.version)
    {
        return Err(Reason::NoVersion);
    }
    if kind == "mods" && (t.loader == "Vanilla" || !has(&f["gameVersions"], &t.loader)) {
        return Err(Reason::Loader);
    }
    if f["isAvailable"] != true || f["isServerPack"] == true {
        return Err(Reason::Restricted);
    }
    let mut r = Release {
        project: format!("cf:{project}"),
        channel: channel.into(),
        version_number: f["displayName"].as_str().unwrap_or_default().into(),
        loaders: array(&f["gameVersions"])
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        id: f["id"].as_u64().ok_or(Reason::Restricted)?.to_string(),
        filename: f["fileName"].as_str().unwrap_or_default().into(),
        size: f["fileLength"].as_u64().unwrap_or_default(),
        hash: cf_hash(f).to_ascii_lowercase(),
        url: f["downloadUrl"].as_str().unwrap_or_default().into(),
        required: BTreeMap::new(),
        conflicts: BTreeSet::new(),
    };
    for dep in array(&f["dependencies"]) {
        let id = format!("cf:{}", dep["modId"].as_u64().ok_or(Reason::Dependency)?);
        match dep["relationType"].as_u64() {
            Some(3) => {
                r.required.insert(id, None);
            }
            Some(5) => {
                r.conflicts.insert(id);
            }
            _ => (),
        }
    }
    checked_release(r, kind)
}

pub(super) async fn exact_release(
    client: &Client,
    key: &str,
    version: &str,
    kind: &str,
    target: &InstanceTemplate,
) -> Lookup<Release> {
    let (provider, id) = key.split_once(':').ok_or(Reason::Unknown)?;
    if !valid_id(id) || !valid_id(version) {
        return Err(Reason::Unknown);
    }
    let release = match provider {
        "mr" => {
            let doc = json(client.get(format!("{MR}/version/{version}"))).await?;
            modrinth(&doc, id, kind, target)?
        }
        "cf" => {
            let doc = json(
                client
                    .get(format!("{CF}/mods/{id}/files/{version}"))
                    .header("x-api-key", crate::download::curseforge_key().map_err(|_| Reason::Restricted)?),
            )
            .await?;
            curseforge(&doc["data"], id, kind, target)?
        }
        _ => return Err(Reason::Unknown),
    };
    if release.id != version || release.project != key {
        return Err(Reason::Conflict);
    }
    Ok(release)
}

async fn candidates(
    c: &Client,
    key: &str,
    kind: &str,
    t: &InstanceTemplate,
    source: Option<&Source>,
    stop: &AtomicBool,
) -> Lookup<Release> {
    available(c, key, kind, t, source, stop, false)
        .await?
        .into_iter()
        .next()
        .ok_or(Reason::NoVersion)
}

pub(super) async fn available(
    c: &Client,
    key: &str,
    kind: &str,
    t: &InstanceTemplate,
    source: Option<&Source>,
    stop: &AtomicBool,
    preview: bool,
) -> Lookup<Vec<Release>> {
    let (provider, id) = key.split_once(':').ok_or(Reason::Unknown)?;
    if !valid_id(id)
        || !matches!(provider, "mr" | "cf")
        || (provider == "cf" && !id.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err(Reason::Unknown);
    }
    let mut matches = Vec::new();
    let mut reason = Reason::NoVersion;
    let mut offset = 0;
    loop {
        if stop.load(Ordering::Acquire) {
            return Err(Reason::Network);
        }
        let doc = if provider == "mr" {
            let games = json!([t.version]).to_string();
            json(c.get(format!(
                "{MR}/project/{id}/version?game_versions={}",
                urlencoding::encode(&games)
            )))
            .await?
        } else {
            json(
                c.get(format!(
                    "{CF}/mods/{id}/files?gameVersion={}&index={offset}&pageSize=50",
                    urlencoding::encode(&t.version)
                ))
                .header("x-api-key", crate::download::curseforge_key().map_err(|_| Reason::Restricted)?),
            )
            .await?
        };
        let list = if provider == "mr" { &doc } else { &doc["data"] }
            .as_array()
            .ok_or(Reason::Network)?;
        for f in list {
            let (candidate, date) = if provider == "mr" {
                (
                    modrinth_channel(f, id, kind, t, preview),
                    &f["date_published"],
                )
            } else {
                (curseforge_channel(f, id, kind, t, preview), &f["fileDate"])
            };
            match candidate {
                Ok(r) => {
                    let rank = (
                        source.is_some_and(|s| s.matches(&r)),
                        match r.channel.as_str() {
                            "release" => 2,
                            "beta" => 1,
                            _ => 0,
                        },
                        date.as_str()
                            .and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok()),
                        r.id.clone(),
                    );
                    matches.push((rank, r));
                }
                Err(e) if e != Reason::NoVersion => reason = e,
                _ => (),
            }
        }
        if provider == "mr" {
            break;
        }
        let total = doc["pagination"]["totalCount"]
            .as_u64()
            .ok_or(Reason::Network)?;
        offset += list.len() as u64;
        if offset >= total {
            break;
        }
        if list.is_empty() || offset > 100000 {
            return Err(Reason::Network);
        }
    }
    if matches.is_empty() {
        return Err(reason);
    }
    matches.sort_by(|a, b| b.0.cmp(&a.0));
    Ok(matches.into_iter().map(|(_, r)| r).collect())
}

async fn recorded_project(c: &Client, s: &Source, stop: &AtomicBool) -> Lookup<String> {
    if let Some(id) = s
        .recorded
        .as_deref()
        .filter(|v| valid_id(v) && v.bytes().all(|b| b.is_ascii_digit()))
    {
        // The project id alone is insufficient when a file was replaced by hand.
        let mut offset = 0;
        loop {
            if stop.load(Ordering::Acquire) {
                return Err(Reason::Network);
            }
            let page = json(
                c.get(format!("{CF}/mods/{id}/files?index={offset}&pageSize=50"))
                    .header("x-api-key", crate::download::curseforge_key().map_err(|_| Reason::Restricted)?),
            )
            .await?;
            let files = page["data"].as_array().ok_or(Reason::Network)?;
            if files
                .iter()
                .any(|f| cf_hash(f).eq_ignore_ascii_case(&s.sha1) && f["fileLength"] == s.size)
            {
                return Ok(format!("cf:{id}"));
            }
            offset += files.len() as u64;
            if offset
                >= page["pagination"]["totalCount"]
                    .as_u64()
                    .ok_or(Reason::Network)?
            {
                break;
            }
            if files.is_empty() || offset > 100000 {
                return Err(Reason::Network);
            }
        }
    }
    Err(Reason::Unknown)
}

fn modrinth_match(doc: &Value, src: &Source) -> Lookup<String> {
    if !array(&doc["files"])
        .iter()
        .any(|f| f["hashes"]["sha512"] == src.sha512 && f["size"] == src.size)
    {
        return Err(Reason::Unknown);
    }
    let id = doc["project_id"]
        .as_str()
        .filter(|s| valid_id(s))
        .ok_or(Reason::Unknown)?;
    Ok(format!("mr:{id}"))
}

fn exact_project(doc: &Value, fingerprint: u32, src: &Source) -> Lookup<String> {
    let entries = doc["data"]["exactMatches"]
        .as_array()
        .ok_or(Reason::Network)?;
    let mut project = None;
    for entry in entries {
        let f = &entry["file"];
        let Some(id) = f["modId"].as_u64().filter(|&id| id != 0) else {
            continue;
        };
        if entry["id"] != id
            || f["fileFingerprint"] != fingerprint
            || f["fileLength"] != src.size
            || src.sha1.len() != 40
            || !cf_hash(f).eq_ignore_ascii_case(&src.sha1)
        {
            continue;
        }
        if project.replace(id).is_some_and(|other| other != id) {
            return Err(Reason::Conflict);
        }
    }
    project.map(|id| format!("cf:{id}")).ok_or(Reason::Unknown)
}

async fn fingerprint_matches(c: &Client, values: &[u32]) -> Lookup<Value> {
    json(
        c.post(format!("{CF}/fingerprints/432"))
            .header("x-api-key", crate::download::curseforge_key().map_err(|_| Reason::Restricted)?)
            .json(&json!({"fingerprints":values})),
    )
    .await
}

async fn identify_batch(
    c: &Client,
    batch: &[&Source],
    fingerprints: &mut fingerprint::Fingerprints<'_>,
    stop: &AtomicBool,
    hashes: &mut BTreeMap<String, Lookup<String>>,
) -> Result<()> {
    check(stop)?;
    let keys: Vec<_> = batch.iter().map(|s| &s.sha512).collect();
    let response = json(c.post(format!("{MR}/version_files")).json(&json!({
        "hashes":keys, "algorithm":"sha512"
    })))
    .await;
    let mut unresolved = vec![];
    for &src in batch {
        check(stop)?;
        let found = match &response {
            Ok(results) if results.is_object() => modrinth_match(&results[&src.sha512], src),
            Ok(_) => Err(Reason::Network),
            Err(reason) => Err(*reason),
        };
        if found == Err(Reason::Unknown) {
            if let Some(value) = fingerprints.get(src, stop)? {
                unresolved.push((value, src));
            }
        }
        hashes.insert(src.sha512.clone(), found);
    }
    if !unresolved.is_empty() && crate::download::curseforge_key().is_ok() {
        check(stop)?;
        let values: Vec<_> = unresolved.iter().map(|(value, _)| *value).collect();
        let matches = fingerprint_matches(c, &values).await;
        for (value, src) in unresolved {
            let result = match &matches {
                Ok(doc) => exact_project(doc, value, src),
                Err(reason) => Err(*reason),
            };
            hashes.insert(src.sha512.clone(), result);
        }
    }
    Ok(())
}

pub(super) async fn search(
    c: &Client,
    sources: &[Source],
    t: &InstanceTemplate,
    stop: &AtomicBool,
    previous: &[Row],
    fingerprints: &mut fingerprint::Fingerprints<'_>,
) -> Result<(Vec<Lookup<String>>, Projects)> {
    let mut ids = vec![];
    let mut todo = BTreeMap::new();
    let mut hashes = BTreeMap::<String, Lookup<String>>::new();
    let mut projects = Projects::new();
    for row in previous {
        if let Some(r) = &row.release {
            projects.insert(r.project.clone(), Ok(r.clone()));
        }
    }
    let mut pending = BTreeMap::new();
    for (i, src) in sources.iter().enumerate() {
        check(stop)?;
        let prior = previous.get(i);
        let id = if let Some(file) = prior.and_then(|r| r.release.as_ref()) {
            Ok(file.project.clone())
        } else if prior.is_some_and(|r| r.reason == Some(Reason::Excluded)) {
            Err(Reason::Excluded)
        } else if src.missing {
            Err(Reason::Missing)
        } else if src.folder || src.sha512.is_empty()
            || src.kind() == "texturepacks"
            || !src
                .path
                .strip_suffix(".disabled")
                .unwrap_or(&src.path)
                .to_ascii_lowercase()
                .ends_with(if src.kind() == "mods" { ".jar" } else { ".zip" })
        {
            Err(Reason::Unsupported)
        } else if src.kind() == "mods" && t.loader == "Vanilla" {
            Err(Reason::Loader)
        } else if let Some(id) = hashes.get(&src.sha512) {
            id.clone()
        } else {
            let found = recorded_project(c, src, stop).await;
            if found == Err(Reason::Unknown) {
                pending.insert(src.sha512.clone(), src);
            }
            hashes.insert(src.sha512.clone(), found.clone());
            found
        };
        ids.push(id);
    }
    for batch in pending.into_values().collect::<Vec<_>>().chunks(50) {
        identify_batch(c, batch, fingerprints, stop, &mut hashes).await?;
    }
    for (src, id) in sources.iter().zip(&mut ids) {
        if *id == Err(Reason::Unknown) {
            *id = hashes[&src.sha512].clone();
        }
        if let Ok(key) = id {
            todo.insert(key.clone(), Some(src));
        }
    }
    while let Some((key, src)) = todo.pop_first() {
        check(stop)?;
        if projects.contains_key(&key) {
            continue;
        }
        if projects.len() > sources.len() + 512 {
            return Err("Dependency limit exceeded".into());
        }
        let kind = src.map_or("mods", Source::kind);
        let release = candidates(c, &key, kind, t, src, stop).await;
        if let Ok(r) = &release {
            if !src.is_some_and(Source::disabled) {
                for dep in r.required.keys() {
                    todo.entry(dep.clone()).or_insert(None);
                }
            }
        }
        projects.insert(key, release);
    }
    honor_pins(c, &mut projects, t, stop, &BTreeSet::new()).await?;
    Ok((ids, projects))
}

// Only change an unpinned, not-yet-installed library when every consumer agrees.
pub(super) async fn honor_pins(
    c: &Client,
    projects: &mut Projects,
    target: &InstanceTemplate,
    stop: &AtomicBool,
    fixed: &BTreeSet<String>,
) -> Result<()> {
    let mut seen = BTreeSet::new();
    let max_count = projects.len() + 512;
    for _ in 0..32 {
        let mut todo = BTreeMap::<String, BTreeSet<String>>::new();
        for file in projects.values().filter_map(|r| r.as_ref().ok()) {
            for (key, pin) in &file.required {
                let ids = todo.entry(key.clone()).or_default();
                if let Some(pin) = pin {
                    ids.insert(pin.clone());
                }
            }
        }
        let mut changed = false;
        for (id, pins) in todo {
            check(stop)?;
            if pins.len() > 1 || fixed.contains(&id) {
                continue;
            }
            let pin = pins.into_iter().next();
            if let Some(existing) = projects.get(&id) {
                if pin.is_none()
                    || existing
                        .as_ref()
                        .is_ok_and(|r| r.url.is_empty() || Some(&r.id) == pin.as_ref())
                {
                    continue;
                }
            }
            if !seen.insert((id.clone(), pin.clone())) {
                continue;
            }
            if projects.len() >= max_count {
                return Err("Dependency limit exceeded".into());
            }
            let result = if let Some(version) = pin {
                exact_release(c, &id, &version, "mods", target).await
            } else {
                candidates(c, &id, "mods", target, None, stop).await
            };
            projects.insert(id, result);
            changed = true;
        }
        if !changed {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_follow_bounded_redirects_inside_the_file_provider() {
        let url = |s: &str| reqwest::Url::parse(s).unwrap();
        let edge = url("https://edge.forgecdn.net/files/a.jar");
        let media = url("https://mediafilez.forgecdn.net/files/a.jar");
        assert!(allowed_redirect(std::slice::from_ref(&edge), &media));
        for invalid in [
            "http://mediafilez.forgecdn.net/file",
            "https://mediafilez.forgecdn.net.example.org/file",
            "https://cdn.modrinth.com/file",
            "https://user@mediafilez.forgecdn.net/file",
            "https://mediafilez.forgecdn.net:9000/file",
        ] {
            assert!(!allowed_redirect(
                std::slice::from_ref(&edge),
                &url(invalid)
            ));
        }
        assert!(!allowed_redirect(
            &[url("https://api.curseforge.com/v1")],
            &media
        ));
        assert!(!allowed_redirect(&[edge.clone(), media.clone()], &edge));
        assert!(!allowed_redirect(&vec![edge; 5], &media));
    }

    #[tokio::test]
    #[ignore = "requires CurseForge CDN"]
    async fn live_clay_soldiers_redirect() {
        let client = client().unwrap();
        let file = json(
            client
                .get(format!("{CF}/mods/1675412/files/10516049"))
                .header("x-api-key", crate::download::curseforge_key().unwrap()),
        )
        .await
        .unwrap();
        let data = &file["data"];
        let game = data["gameVersions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .find(|v| v.starts_with("26.4"))
            .unwrap();
        let mut release = curseforge(data, "1675412", "mods", &target(game)).unwrap();
        assert_eq!(release.filename, "clay-soldiers-1.6.4.jar");
        release.url = "https://edge.forgecdn.net/files/10516/49/clay-soldiers-1.6.4.jar".into();
        let temp = tempfile::tempdir().unwrap();
        let dest = temp.path().join(&release.filename);
        install::write_release(&client, &release, None, &dest, &AtomicBool::new(false))
            .await
            .unwrap();
        let mut jar = zip::ZipArchive::new(fs::File::open(dest).unwrap()).unwrap();
        assert!(jar.by_name("fabric.mod.json").is_ok());
    }

    fn target(version: &str) -> InstanceTemplate {
        InstanceTemplate {
            schema: 1,
            name: "Test".into(),
            icon: "diamond_sword".into(),
            ram_mb: 1024,
            loader: "Fabric".into(),
            version: version.into(),
        }
    }

    #[test]
    fn exact_ids_loader_and_trusted_file_required() {
        let mut mr = json!({"project_id":"a","version_type":"release","id":"v","status":"listed",
            "game_versions":["1.20"],"loaders":["fabric"],"dependencies":[],
            "files":[{"primary":true,"filename":"local.jar","size":512,"hashes":{"sha512":"a".repeat(128)},
            "url":"https://cdn.modrinth.com/local.jar"}]});
        assert_eq!(
            modrinth(&mr, "a", "mods", &target("1.2")).unwrap_err(),
            Reason::NoVersion
        );
        assert!(modrinth(&mr, "a", "mods", &target("1.20")).is_ok());
        for channel in ["alpha", "beta"] {
            mr["version_type"] = json!(channel);
            assert!(modrinth(&mr, "a", "mods", &target("1.20")).is_err());
            assert_eq!(
                modrinth_channel(&mr, "a", "mods", &target("1.20"), true)
                    .unwrap()
                    .channel,
                channel
            );
        }
        mr["version_type"] = json!("release");
        for name in ["con.jar", "NUL.extra.jar", "LPT1.jar", "bad?.jar"] {
            mr["files"][0]["filename"] = json!(name);
            assert!(modrinth(&mr, "a", "mods", &target("1.20")).is_err());
        }
        mr["files"][0]["filename"] = json!("../outside.jar");
        assert!(modrinth(&mr, "a", "mods", &target("1.20")).is_err());
        let mut cf = json!({"id":2,"modId":1,"releaseType":1,"gameVersions":["1.20","NeoForge"],
            "fileName":"alt.jar","fileLength":22,"isAvailable":true,
            "hashes":[{"algo":1,"value":"b".repeat(40)}],
            "downloadUrl":"https://edge.forgecdn.net/alt.jar","dependencies":[{"relationType":3,"modId":42}]});
        assert_eq!(
            curseforge(&cf, "1", "mods", &target("1.20")).unwrap_err(),
            Reason::Loader
        );
        cf["gameVersions"][1] = json!("Fabric");
        assert!(curseforge(&cf, "1", "mods", &target("1.20"))
            .unwrap()
            .required
            .contains_key("cf:42"));
        cf["downloadUrl"] = json!("https://example.org/untrusted.jar");
        assert_eq!(
            curseforge(&cf, "1", "mods", &target("1.20")).unwrap_err(),
            Reason::Restricted
        );
    }

    fn fingerprint_source() -> Source {
        Source {
            path: "mods/renamed.jar.disabled".into(),
            sha512: String::new(),
            sha1: "5860c8f467014c13bb870c922b47465a568720fc".into(),
            size: 21465,
            recorded: None,
            missing: false,
            folder: false,
        }
    }

    #[test]
    fn fingerprint_needs_exact_hash_size_and_unique_project() {
        let src = fingerprint_source();
        let file = |project, size, hash: &str| {
            json!({"id":project,"file":{
                "fileFingerprint":2733126579u32,"modId":project, "fileLength":size,
                "hashes":[{"algo":1,"value":hash}]
            }})
        };
        let matches = |entries: Vec<Value>| {
            exact_project(&json!({"data":{"exactMatches":entries}}), 2733126579, &src)
        };
        assert_eq!(
            matches(vec![file(1, src.size, &src.sha1)]),
            Ok("cf:1".into())
        );
        assert_eq!(
            matches(vec![
                file(1, src.size, "bad"),
                file(2, src.size + 1, &src.sha1)
            ]),
            Err(Reason::Unknown)
        );
        assert_eq!(
            matches(vec![
                file(1, src.size, &src.sha1),
                file(2, src.size, &src.sha1)
            ]),
            Err(Reason::Conflict)
        );
        let mut report = fingerprint::Fingerprints::default();
        assert_eq!(report.get(&src, &AtomicBool::new(false)).unwrap(), None);
    }

    #[tokio::test]
    #[ignore = "Checks a known public CurseForge file and the exact-match endpoint"]
    async fn live_curseforge_fingerprint() {
        let c = client().unwrap();
        let mut src = fingerprint_source();
        let data = c
            .get("https://mediafilez.forgecdn.net/files/4819/965/cupboard-1.20.2-2.1.jar")
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(hex::encode(sha1::Sha1::digest(&data)), src.sha1);
        src.sha512 = hex::encode(Sha512::digest(&data));
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("mods")).unwrap();
        fs::write(dir.path().join(&src.path), &data).unwrap();
        let stop = AtomicBool::new(false);
        let mut fingerprints = fingerprint::Fingerprints {
            root: Some(dir.path()),
            ..Default::default()
        };
        let value = fingerprints.get(&src, &stop).unwrap().unwrap();
        assert_eq!(value, 2733126579);
        let doc = fingerprint_matches(&c, &[value]).await.unwrap();
        assert_eq!(exact_project(&doc, value, &src), Ok("cf:326652".into()));
        fs::remove_file(dir.path().join(&src.path)).unwrap();
        fingerprints.root = None;
        assert_eq!(fingerprints.get(&src, &stop).unwrap(), Some(value));
    }

    #[tokio::test]
    #[ignore = "Uses live Mojang, Fabric and Modrinth APIs in a temporary directory"]
    async fn live_sodium_downgrade() {
        let c = client().unwrap();
        let stop = AtomicBool::new(false);
        let dir = tempfile::tempdir().unwrap();
        let conn = db::init_db(dir.path()).unwrap();
        db::create_instance(
            &conn,
            &db::DbInstance {
                id: "test".into(),
                name: "Test".into(),
                loader: "Fabric".into(),
                mc_version: "1.21.4".into(),
                icon: None,
                group_name: None,
                x: 0.,
                y: 0.,
                play_time_ms: None,
                last_played_at: None,
            },
        )
        .unwrap();
        let mods = dir.path().join("instances/test/minecraft/mods");
        fs::create_dir_all(&mods).unwrap();
        let source = candidates(&c, "mr:AANobbMI", "mods", &target("1.21.4"), None, &stop)
            .await
            .unwrap();
        let bytes = c
            .get(source.url)
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .bytes()
            .await
            .unwrap();
        assert_eq!(hex::encode(Sha512::digest(&bytes)), source.hash);
        for suffix in [".jar.disabled", ".jar"] {
            let renamed = mods.join(format!("renamed{suffix}"));
            fs::write(&renamed, &bytes).unwrap();
            let p = Plan::analyze(dir.path(), "test".into(), target("1.20.1"), None, &stop)
                .await
                .unwrap();
            assert_eq!(p.rows[0].reason, None, "{}", p.summary());
            assert!(!p.rows[0].reuse);
            assert_eq!(p.can_preview_jars(), suffix == ".jar");
            let p = if p.can_preview_jars() {
                let checked = p.preview_jars(dir.path(), &stop).await.unwrap();
                assert_eq!(checked.bytes(true), 0);
                checked
            } else {
                p
            };
            let dest = p.install(dir.path(), &stop).await.unwrap();
            let path = validate::instance_minecraft_dir(dir.path(), &dest.id)
                .unwrap()
                .join(p.rows[0].destination().unwrap());
            assert!(path.is_file());
            assert!(path.to_str().unwrap().ends_with(suffix));
            assert_eq!(scan(dir.path(), "test", &stop).unwrap(), p.snapshot);
            fs::remove_file(renamed).unwrap();
        }
    }
}
