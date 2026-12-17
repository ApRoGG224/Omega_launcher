use std::path::Path;
use serde_json::Value;
use crate::util::{download_file, emit_log, get_json, LogCb};

fn json_path_exists(path: &Path) -> Option<Value> {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok())
}

fn sha1_of(path: &Path) -> Result<String, String> {
    use sha1::Digest;
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    Ok(hex::encode(sha1::Sha1::digest(&bytes)))
}

pub async fn ensure_vanilla(
    client: &reqwest::Client,
    mc_version: &str,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    let version_dir = root.join("versions").join(mc_version);
    let json_path = version_dir.join(format!("{mc_version}.json"));
    let jar_path = version_dir.join(format!("{mc_version}.jar"));

    if json_path.exists() && jar_path.exists() {
        return Ok(());
    }

    emit_log(on_log, &format!("[installer/INFO] Preparing Vanilla {mc_version}..."));
    let manifest: Value = get_json(
        client,
        "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json",
    )
    .await?;
    let version_url = manifest
        .get("versions")
        .and_then(|v| v.as_array())
        .and_then(|arr| arr.iter().find(|v| v.get("id").and_then(|i| i.as_str()) == Some(mc_version)))
        .and_then(|v| v.get("url"))
        .and_then(|u| u.as_str())
        .ok_or_else(|| format!("Minecraft version {mc_version} not found in manifest"))?
        .to_string();

    std::fs::create_dir_all(&version_dir).map_err(|e| e.to_string())?;

    if !json_path.exists() {
        let json: Value = get_json(client, &version_url).await?;
        let pretty = serde_json::to_string_pretty(&json).map_err(|e| e.to_string())?;
        std::fs::write(&json_path, pretty).map_err(|e| e.to_string())?;
    }

    if !jar_path.exists() {
        let client_jar = json_path_exists(&json_path)
            .and_then(|json| {
                json.get("downloads")
                    .and_then(|d| d.get("client"))
                    .and_then(|c| c.get("url"))
                    .and_then(|u| u.as_str())
                    .map(str::to_string)
            })
            .ok_or("Vanilla version json has no client download url")?;
        emit_log(on_log, &format!("[installer/INFO] Downloading Vanilla {mc_version} client jar..."));
        download_file(client, &client_jar, &jar_path, on_log).await?;

        if let Some(expected_sha1) = json_path_exists(&json_path).and_then(|json| {
            json.get("downloads")
                .and_then(|d| d.get("client"))
                .and_then(|c| c.get("sha1"))
                .and_then(|s| s.as_str())
                .map(str::to_string)
        }) {
            if let Ok(actual) = sha1_of(&jar_path) {
                if actual != expected_sha1 {
                    emit_log(on_log, "[installer/INFO] SHA1 mismatch on client jar, retrying...");
                    let _ = std::fs::remove_file(&jar_path);
                    download_file(client, &client_jar, &jar_path, on_log).await?;
                }
            }
        }
    }
    Ok(())
}

fn write_profile(
    root: &Path,
    version_name: &str,
    mut profile: Value,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    let version_dir = root.join("versions").join(version_name);
    std::fs::create_dir_all(&version_dir).map_err(|e| e.to_string())?;
    profile["id"] = Value::String(version_name.to_string());
    let pretty = serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?;
    std::fs::write(version_dir.join(format!("{version_name}.json")), pretty)
        .map_err(|e| e.to_string())?;
    emit_log(on_log, &format!("[installer/INFO] Installed {version_name} successfully!"));
    Ok(())
}

pub async fn install_fabric(
    client: &reqwest::Client,
    mc_version: &str,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    emit_log(on_log, &format!("[installer/INFO] Fetching latest Fabric loader for {mc_version}..."));
    let loaders: Vec<Value> = get_json(client, "https://meta.fabricmc.net/v2/versions/loader")
        .await
        .map_err(|e| format!("Failed to get Fabric loader versions: {e}"))?;
    let latest = loaders
        .first()
        .and_then(|l| l.get("version"))
        .and_then(|v| v.as_str())
        .ok_or("No Fabric loaders found")?
        .to_string();

    let version_name = format!("fabric-loader-{latest}-{mc_version}");
    let profile_url =
        format!("https://meta.fabricmc.net/v2/versions/loader/{mc_version}/{latest}/profile/json");
    let profile: Value = get_json(client, &profile_url)
        .await
        .map_err(|e| format!("Failed to get Fabric profile json: {e}"))?;
    write_profile(root, &version_name, profile, on_log)?;
    Ok(version_name)
}

async fn install_quilt(
    client: &reqwest::Client,
    mc_version: &str,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    emit_log(on_log, &format!("[installer/INFO] Fetching latest Quilt loader for {mc_version}..."));
    let loaders: Vec<Value> = get_json(client, "https://meta.quiltmc.org/v3/versions/loader").await?;
    let latest = loaders
        .first()
        .and_then(|l| l.get("loader"))
        .and_then(|l| l.get("version"))
        .and_then(|v| v.as_str())
        .ok_or("No Quilt loaders found")?
        .to_string();

    let version_name = format!("quilt-loader-{latest}-{mc_version}");
    let profile_url =
        format!("https://meta.quiltmc.org/v3/versions/loader/{mc_version}/{latest}/profile/json");
    match get_json::<Value>(client, &profile_url).await {
        Ok(profile) => {
            write_profile(root, &version_name, profile, on_log)?;
            Ok(version_name)
        }
        Err(_) => {
            let fallback_url = format!(
                "https://meta.quiltmc.org/v3/versions/loader/{mc_version}/{latest}/profile/fabric"
            );
            let profile: Value = get_json(client, &fallback_url).await?;
            write_profile(root, &version_name, profile, on_log)?;
            Ok(version_name)
        }
    }
}

fn version_json_exists(root: &Path, version_id: &str) -> bool {
    root.join("versions")
        .join(version_id)
        .join(format!("{version_id}.json"))
        .exists()
}

fn ensure_launcher_profiles_stub(root: &Path) -> Result<(), String> {
    let profiles_path = root.join("launcher_profiles.json");
    if !profiles_path.exists() {
        std::fs::write(&profiles_path, r#"{"profiles":{}}"#)
            .map_err(|e| format!("Failed to create launcher_profiles.json stub: {e}"))?;
    }
    Ok(())
}

pub(crate) fn neoforge_version_prefix(mc_version: &str) -> String {
    let rest = mc_version.strip_prefix("1.").unwrap_or(mc_version);
    if rest.contains('.') {
        format!("{rest}.")
    } else {
        format!("{rest}.0.")
    }
}

pub(crate) fn pick_forge_promo_version(promos: &Value, mc_version: &str) -> Option<String> {
    let rec_key = format!("{mc_version}-recommended");
    let latest_key = format!("{mc_version}-latest");
    promos
        .get(&rec_key)
        .or_else(|| promos.get(&latest_key))
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn run_installer(
    java_path: &str,
    installer_jar: &Path,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    ensure_launcher_profiles_stub(root)?;
    emit_log(on_log, &format!("[installer/INFO] Running installer via {java_path}..."));
    let output = std::process::Command::new(java_path)
        .current_dir(root)
        .arg("-jar")
        .arg(installer_jar)
        .arg("--installClient")
        .arg(root)
        .output()
        .map_err(|e| format!("Failed to run installer, is Java available at {java_path}? {e}"))?;

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    for line in stdout.lines().chain(stderr.lines()) {
        if !line.trim().is_empty() {
            emit_log(on_log, &format!("[installer/INFO] {line}"));
        }
    }
    if !output.status.success() {
        let details = if !stderr.trim().is_empty() {
            stderr.trim().to_string()
        } else {
            stdout
                .lines()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join(" | ")
        };
        return Err(format!("Installer failed (exit {}): {}", output.status, details));
    }
    Ok(())
}

async fn install_forge(
    client: &reqwest::Client,
    mc_version: &str,
    root: &Path,
    java_path: &str,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    emit_log(on_log, &format!("[installer/INFO] Fetching latest Forge loader for {mc_version}..."));
    let promos_doc: Value = get_json(
        client,
        "https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json",
    )
    .await
    .map_err(|e| format!("Failed to query Forge promotions for {mc_version}: {e}"))?;

    let promos = promos_doc
        .get("promos")
        .ok_or_else(|| format!("Invalid Forge promotions response for {mc_version}"))?;
    let forge_num = pick_forge_promo_version(promos, mc_version)
        .ok_or_else(|| format!("No Forge loaders found for {mc_version}"))?;

    let preferred_id = format!("{mc_version}-forge-{forge_num}");
    let legacy_id = format!("forge-{mc_version}-{forge_num}");
    if version_json_exists(root, &preferred_id) {
        return Ok(preferred_id);
    }
    if version_json_exists(root, &legacy_id) {
        return Ok(legacy_id);
    }

    let full_coord = format!("{mc_version}-{forge_num}");
    emit_log(on_log, &format!("[installer/INFO] Installing Forge {full_coord}..."));
    let installer_url = format!(
        "https://maven.minecraftforge.net/net/minecraftforge/forge/{full_coord}/forge-{full_coord}-installer.jar"
    );
    let installer_path = root.join(format!("forge-{full_coord}-installer.jar"));
    if !installer_path.exists() {
        download_file(client, &installer_url, &installer_path, on_log).await?;
    }
    run_installer(java_path, &installer_path, root, on_log)?;
    let _ = std::fs::remove_file(&installer_path);

    if version_json_exists(root, &legacy_id) && !version_json_exists(root, &preferred_id) {
        Ok(legacy_id)
    } else {
        Ok(preferred_id)
    }
}

async fn install_neoforge(
    client: &reqwest::Client,
    mc_version: &str,
    root: &Path,
    java_path: &str,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    emit_log(on_log, "[installer/INFO] Fetching NeoForge versions...");
    let data: Value = get_json(
        client,
        "https://maven.neoforged.net/api/maven/versions/releases/net/neoforged/neoforge",
    )
    .await?;
    let versions: Vec<String> = data
        .get("versions")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();

    let dot_prefix = neoforge_version_prefix(mc_version);
    let latest = versions
        .iter()
        .filter(|v| v.starts_with(&dot_prefix))
        .next_back()
        .ok_or_else(|| format!("No NeoForge version found for {mc_version}"))?;

    let version_id = format!("neoforge-{latest}");
    if version_json_exists(root, &version_id) {
        return Ok(version_id);
    }

    emit_log(on_log, &format!("[installer/INFO] Installing NeoForge {latest}..."));
    let installer_url = format!(
        "https://maven.neoforged.net/releases/net/neoforged/neoforge/{latest}/neoforge-{latest}-installer.jar"
    );
    let installer_path = root.join(format!("neoforge-{latest}-installer.jar"));
    if !installer_path.exists() {
        download_file(client, &installer_url, &installer_path, on_log).await?;
    }
    run_installer(java_path, &installer_path, root, on_log)?;
    let _ = std::fs::remove_file(&installer_path);

    Ok(version_id)
}

pub async fn install_loader(
    mc_version: &str,
    loader_type: &str,
    root: &Path,
    java_path: &str,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let client = reqwest::Client::new();
    match loader_type.to_lowercase().as_str() {
        "fabric" => {
            ensure_vanilla(&client, mc_version, root, on_log).await?;
            install_fabric(&client, mc_version, root, on_log).await
        }
        "quilt" => {
            ensure_vanilla(&client, mc_version, root, on_log).await?;
            install_quilt(&client, mc_version, root, on_log).await
        }
        "forge" => {
            ensure_vanilla(&client, mc_version, root, on_log).await?;
            install_forge(&client, mc_version, root, java_path, on_log).await
        }
        "neoforge" => {
            ensure_vanilla(&client, mc_version, root, on_log).await?;
            install_neoforge(&client, mc_version, root, java_path, on_log).await
        }
        _ => Err(format!("Unsupported loader: {loader_type}")),
    }
}

pub async fn prepare_vanilla_root(
    mc_version: &str,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<(), String> {
    let client = reqwest::Client::new();
    ensure_vanilla(&client, mc_version, root, on_log).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn picks_forge_recommended_or_latest_and_neoforge_prefixes() {
        let promos = json!({
            "1.20.1-recommended": "47.4.28",
            "1.20.1-latest": "47.4.29",
            "1.21.4-latest": "54.1.22"
        });
        assert_eq!(
            pick_forge_promo_version(&promos, "1.20.1").as_deref(),
            Some("47.4.28")
        );
        assert_eq!(
            pick_forge_promo_version(&promos, "1.21.4").as_deref(),
            Some("54.1.22")
        );
        assert_eq!(neoforge_version_prefix("1.21.4"), "21.4.");
        assert_eq!(neoforge_version_prefix("1.21"), "21.0.");
    }
}
