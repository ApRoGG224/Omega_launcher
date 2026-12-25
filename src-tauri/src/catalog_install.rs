use crate::{imports, util::app_data_dir, validate};
use reqwest::{Client, Url};
use serde_json::{json, Value};
use sha2::{Digest, Sha512};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
    time::Duration,
};
use tauri::{AppHandle, Emitter};

type Result<T> = std::result::Result<T, String>;
fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn client() -> Result<Client> {
    Client::builder()
        .user_agent("OmegaLauncher/0.1 (github.com/ApRoGG224/Omega_launcher)")
        .timeout(Duration::from_secs(180))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(err)
}

async fn request(req: reqwest::RequestBuilder) -> Result<Value> {
    let mut response = req
        .send()
        .await
        .map_err(err)?
        .error_for_status()
        .map_err(err)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(err)? {
        if bytes.len() + chunk.len() > 16 * 1024 * 1024 {
            return Err("Catalog response too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(err)
}

fn cf(c: &Client, path: &str) -> Result<reqwest::RequestBuilder> {
    cf_url(
        c,
        Url::parse(&format!("https://api.curseforge.com/v1/{path}")).map_err(err)?,
    )
}

fn cf_url(c: &Client, url: Url) -> Result<reqwest::RequestBuilder> {
    let secret = std::env::var("CURSEFORGE_API_KEY")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .ok_or("CurseForge requires CURSEFORGE_API_KEY")?;
    let mut header = reqwest::header::HeaderValue::from_str(secret.trim())
        .map_err(|_| "Invalid CurseForge key")?;
    header.set_sensitive(true);
    Ok(c.get(url).header("x-api-key", header))
}

#[tauri::command]
pub async fn search_curseforge(
    params: std::collections::BTreeMap<String, String>,
) -> Result<Value> {
    if params.get("gameId").map(String::as_str) != Some("432")
        || params.iter().any(|(k, v)| {
            v.len() > 256
                || !matches!(
                    k.as_str(),
                    "gameId"
                        | "classId"
                        | "index"
                        | "pageSize"
                        | "searchFilter"
                        | "modLoaderType"
                        | "sortField"
                        | "sortOrder"
                        | "gameVersion"
                )
        })
    {
        return Err("Invalid catalog search".into());
    }
    let mut url = Url::parse("https://api.curseforge.com/v1/mods/search").map_err(err)?;
    url.query_pairs_mut().extend_pairs(params);
    request(cf_url(&client()?, url)?).await
}

fn cdn(raw: &str, curse: bool) -> Result<Url> {
    let url = Url::parse(raw).map_err(err)?;
    let allowed = if curse {
        matches!(
            url.host_str(),
            Some("edge.forgecdn.net" | "mediafilez.forgecdn.net" | "media.forgecdn.net")
        )
    } else {
        url.host_str() == Some("cdn.modrinth.com")
    };
    if !allowed
        || url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port().is_some()
    {
        return Err("Unsupported catalog download host".into());
    }
    Ok(url)
}

fn checksum(file: &Value, curse: bool) -> Result<&str> {
    let hash = if curse {
        file["hashes"]
            .as_array()
            .and_then(|a| a.iter().find(|h| h["algo"] == 1))
            .and_then(|h| h["value"].as_str())
    } else {
        file.pointer("/hashes/sha512").and_then(Value::as_str)
    };
    hash.filter(|h| {
        h.len() == if curse { 40 } else { 128 } && h.bytes().all(|b| b.is_ascii_hexdigit())
    })
    .ok_or("Missing checksum".into())
}

async fn fetch(c: &Client, file: &Value, curse: bool, dest: &Path) -> Result<()> {
    let hash = checksum(file, curse)?;
    let raw = if curse {
        file["downloadUrl"].as_str()
    } else {
        file["url"]
            .as_str()
            .or_else(|| file.pointer("/downloads/0").and_then(Value::as_str))
    }
    .ok_or("Distribution unavailable")?;
    let size = file[if curse { "fileLength" } else { "size" }]
        .as_u64()
        .or_else(|| file["fileSize"].as_u64())
        .filter(|s| (1..=1024 * 1024 * 1024).contains(s))
        .ok_or("Invalid download size")?;
    let mut url = cdn(raw, curse)?;
    let mut resp = c.get(url.clone()).send().await.map_err(err)?;
    for _ in 0..4 {
        if !resp.status().is_redirection() {
            break;
        }
        let next = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or("Invalid redirect")?;
        url = cdn(url.join(next).map_err(err)?.as_str(), curse)?;
        resp = c.get(url.clone()).send().await.map_err(err)?;
    }
    if !resp.status().is_success() {
        return Err(format!("Download failed · {}", resp.status()));
    }
    let dir = dest.parent().ok_or("Missing destination")?;
    fs::create_dir_all(dir).map_err(err)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
    let mut total = 0;
    let mut sha512 = Sha512::new();
    let mut sha1 = sha1::Sha1::new();
    while let Some(chunk) = resp.chunk().await.map_err(err)? {
        total += chunk.len() as u64;
        if total > size {
            return Err("Download exceeds declared size".into());
        }
        if curse {
            sha1.update(&chunk);
        } else {
            sha512.update(&chunk);
        }
        temp.write_all(&chunk).map_err(err)?;
    }
    let actual = if curse {
        hex::encode(sha1.finalize())
    } else {
        hex::encode(sha512.finalize())
    };
    if total != size || !actual.eq_ignore_ascii_case(hash) {
        return Err("Catalog checksum mismatch".into());
    }
    temp.persist_noclobber(dest).map_err(err)?;
    Ok(())
}

fn cf_target(file: &Value, kind: &str) -> Result<String> {
    let name = file["fileName"].as_str().ok_or("Missing file name")?;
    let (folder, ext) = match kind {
        "shader" => ("shaderpacks", ".zip"),
        "resourcepack" => ("resourcepacks", ".zip"),
        "mod" => ("mods", ".jar"),
        _ => return Err("Unsupported project type".into()),
    };
    if !name.to_lowercase().ends_with(ext)
        || name.contains(['/', '\\', ':'])
        || name.contains(char::is_control)
        || name.trim() != name
    {
        return Err("Unsafe catalog file name".into());
    }
    Ok(format!("{folder}/{name}"))
}

pub async fn install_cf_item(
    game: &Path,
    project: &str,
    mc: &str,
    loader: &str,
    kind: &str,
) -> Result<String> {
    let id = project.parse::<u32>().map_err(err)?;
    let c = client()?;
    let mut url =
        Url::parse(&format!("https://api.curseforge.com/v1/mods/{id}/files")).map_err(err)?;
    url.query_pairs_mut()
        .append_pair("gameVersion", mc)
        .append_pair("pageSize", "50");
    if kind == "mod" {
        let code = match loader {
            "forge" => 1,
            "fabric" => 4,
            "quilt" => 5,
            "neoforge" => 6,
            _ => return Err("Unsupported loader".into()),
        };
        url.query_pairs_mut()
            .append_pair("modLoaderType", &code.to_string());
    }
    let docs = request(cf_url(&c, url)?).await?;
    let file = docs["data"]
        .as_array()
        .and_then(|rows| {
            rows.iter().find(|f| {
                f["modId"] == id
                    && f["releaseType"] == 1
                    && f["isAvailable"] == true
                    && f["gameVersions"].as_array().is_some_and(|v| {
                        v.iter().any(|x| x == mc)
                            && (kind != "mod"
                                || v.iter().any(|x| {
                                    x.as_str().is_some_and(|s| s.eq_ignore_ascii_case(loader))
                                }))
                    })
            })
        })
        .ok_or("No compatible stable CurseForge release")?;
    let dest = imports::archive_target(game, &cf_target(file, kind)?)?;
    fetch(&c, file, true, &dest).await?;
    Ok(file["fileName"].as_str().unwrap().into())
}

fn unpack(file: &Path, game: &Path, curse: bool) -> Result<Value> {
    let mut archive = zip::ZipArchive::new(fs::File::open(file).map_err(err)?).map_err(err)?;
    let mut text = String::new();
    archive
        .by_name(if curse {
            "manifest.json"
        } else {
            "modrinth.index.json"
        })
        .map_err(err)?
        .take(4 * 1024 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(err)?;
    if text.len() > 4 * 1024 * 1024 || archive.len() > 100000 {
        return Err("Oversized modpack".into());
    }
    let index: Value = serde_json::from_str(&text).map_err(err)?;
    if curse && index["manifestType"] != "minecraftModpack"
        || !curse && index["game"] != "minecraft"
    {
        return Err("Invalid modpack".into());
    }
    let prefix = format!(
        "{}/",
        if curse {
            index["overrides"].as_str().unwrap_or("overrides")
        } else {
            "overrides"
        }
    );
    let mut remaining = 2_u64 * 1024 * 1024 * 1024;
    for i in 0..archive.len() {
        let entry = archive.by_index(i).map_err(err)?;
        if entry.is_dir() {
            continue;
        }
        let Some(name) = entry.name().strip_prefix(&prefix).or_else(|| {
            if curse {
                None
            } else {
                entry.name().strip_prefix("client-overrides/")
            }
        }) else {
            continue;
        };
        let dest = imports::archive_target(game, name)?;
        fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
        let mut out = fs::File::create_new(&dest).map_err(err)?;
        let n = std::io::copy(&mut entry.take(remaining + 1), &mut out).map_err(err)?;
        remaining = remaining.checked_sub(n).ok_or("Oversized overrides")?;
    }
    Ok(index)
}

async fn pack_release(c: &Client, project: &str, curse: bool) -> Result<Value> {
    if curse {
        let id = project.parse::<u32>().map_err(err)?;
        let result = request(cf(c, &format!("mods/{id}/files"))?).await?;
        return result["data"]
            .as_array()
            .and_then(|a| {
                a.iter()
                    .filter(|f| {
                        f["modId"] == id
                            && f["isAvailable"] == true
                            && f["releaseType"] == 1
                            && f["downloadUrl"].is_string()
                    })
                    .max_by_key(|f| f["fileDate"].as_str())
            })
            .cloned()
            .ok_or("No downloadable CurseForge release".into());
    }
    if project.is_empty()
        || !project
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    {
        return Err("Invalid project".into());
    }
    let releases = request(c.get(format!(
        "https://api.modrinth.com/v2/project/{project}/version"
    )))
    .await?;
    releases
        .as_array()
        .into_iter()
        .flatten()
        .filter(|r| r["version_type"] == "release")
        .filter_map(|r| {
            r["files"]
                .as_array()?
                .iter()
                .find(|f| {
                    f["filename"]
                        .as_str()
                        .is_some_and(|s| s.ends_with(".mrpack"))
                })
                .map(|f| (r["date_published"].as_str(), f))
        })
        .max_by_key(|(date, _)| *date)
        .map(|(_, f)| f.clone())
        .ok_or("No stable Modrinth release".into())
}

async fn cf_member(c: &Client, entry: &Value) -> Result<(Value, String)> {
    let project = entry["projectID"].as_u64().ok_or("Invalid project ID")?;
    let id = entry["fileID"].as_u64().ok_or("Invalid file ID")?;
    let data = request(cf(c, &format!("mods/{project}/files/{id}"))?).await?;
    let f = &data["data"];
    if f["id"] != id || f["modId"] != project || f["isAvailable"] != true {
        return Err(format!("Unavailable file · {id}"));
    }
    let kind = if f["fileName"]
        .as_str()
        .is_some_and(|s| s.to_lowercase().ends_with(".jar"))
    {
        "mod"
    } else {
        let meta = request(cf(c, &format!("mods/{project}"))?).await?;
        match meta["data"]["classId"].as_u64() {
            Some(12) => "resourcepack",
            Some(6552) => "shader",
            _ => return Err("Unknown pack category".into()),
        }
    };
    Ok((f.clone(), cf_target(f, kind)?))
}

#[tauri::command]
pub async fn install_catalog_pack(
    app: AppHandle,
    project: String,
    curse: bool,
    instance_id: String,
) -> Result<Value> {
    let data = app_data_dir(&app);
    let dest = validate::instance_minecraft_dir(&data, &instance_id)?;
    let instances = data.join("instances");
    if instances.is_symlink() || dest.parent().unwrap().symlink_metadata().is_ok() {
        return Err("Instance already exists".into());
    }
    fs::create_dir_all(&instances).map_err(err)?;
    let temp = tempfile::tempdir_in(&instances).map_err(err)?;
    let game = temp.path().join("minecraft");
    fs::create_dir(&game).map_err(err)?;
    let archive = temp.path().join("pack.zip");
    let c = client()?;
    let release = pack_release(&c, &project, curse).await?;
    fetch(&c, &release, curse, &archive).await?;
    let index = unpack(&archive, &game, curse)?;
    let version = index
        .pointer(if curse {
            "/minecraft/version"
        } else {
            "/dependencies/minecraft"
        })
        .and_then(Value::as_str)
        .filter(|s| {
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-._".contains(&b))
                && !s.starts_with('.')
        })
        .ok_or("Missing Minecraft version")?;
    let loader = if curse {
        imports::loader_from_parts(
            index
                .pointer("/minecraft/modLoaders")
                .and_then(Value::as_array)
                .ok_or("Missing loader")?,
        )
    } else if index["dependencies"]
        .as_object()
        .is_some_and(|d| d.len() == 1)
    {
        "Vanilla".into()
    } else {
        imports::pack_loader(&index["dependencies"])
    };
    let entries = index["files"]
        .as_array()
        .filter(|a| a.len() <= 4096)
        .ok_or("Invalid pack manifest")?;
    for (i, entry) in entries.iter().enumerate() {
        if (curse && entry["required"] == false)
            || (!curse
                && matches!(
                    entry.pointer("/env/client").and_then(Value::as_str),
                    Some("unsupported" | "optional")
                ))
        {
            continue;
        }
        let (file, name) = if curse {
            cf_member(&c, entry).await?
        } else {
            (
                entry.clone(),
                entry["path"].as_str().ok_or("Missing path")?.to_owned(),
            )
        };
        let path = imports::archive_target(&game, &name)?;
        fetch(&c, &file, curse, &path)
            .await
            .map_err(|e| format!("{name} · {e}"))?;
        let _ = app.emit(
            "install-progress",
            json!({"step":"mods","current":i+1,"total":entries.len()}),
        );
    }
    let count = imports::count_mods_in_instance(&game);
    let root = dest.parent().unwrap();
    fs::create_dir(root).map_err(err)?;
    if let Err(e) = fs::rename(&game, &dest) {
        let _ = fs::remove_dir(root);
        return Err(err(e));
    }
    Ok(json!({"mcVersion":version,"loader":loader,"modCount":count}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_catalog_source_and_checksum() {
        assert!(cdn("https://cdn.modrinth.com/a", false).is_ok());
        assert!(cdn("https://mediafilez.forgecdn.net/a", true).is_ok());
        for url in [
            "http://edge.forgecdn.net/a",
            "https://edge.forgecdn.net.example/a",
            "https://localhost/a",
        ] {
            assert!(cdn(url, true).is_err());
        }
        assert!(checksum(&json!({"hashes":[{"algo":1,"value":"a".repeat(40)}]}), true).is_ok());
        assert!(checksum(&json!({"hashes":{"sha512":"x".repeat(128)}}), false).is_err());
        assert!(cf_target(&json!({"fileName":"../outside.jar"}), "mod").is_err());
    }

    #[test]
    fn unpacks_client_settings_and_rejects_escape() {
        for name in ["client-overrides/options.txt", "overrides/../escape"] {
            let temp = tempfile::tempdir().unwrap();
            let pack = temp.path().join("pack.zip");
            let game = temp.path().join("game");
            let mut zip = zip::ZipWriter::new(fs::File::create(&pack).unwrap());
            zip.start_file(
                "modrinth.index.json",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zip.write_all(br#"{"game":"minecraft","files":[]}"#)
                .unwrap();
            zip.start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"demo").unwrap();
            zip.finish().unwrap();
            let result = unpack(&pack, &game, false);
            if name.contains("..") {
                assert!(result.is_err());
            } else {
                result.unwrap();
                assert_eq!(fs::read(game.join("options.txt")).unwrap(), b"demo");
            }
            assert!(!temp.path().join("escape").exists());
        }
    }
}
