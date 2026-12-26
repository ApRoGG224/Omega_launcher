use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};

const CLIENT: &[u8] = include_bytes!("../../../src-tauri/assets/omega-companion.jar");

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Outfit {
    pub crown: bool,
    pub wings: bool,
    pub pet: String,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn fabric_api(file: &Path) -> bool {
    fn check(file: &Path) -> Option<bool> {
        let mut jar = zip::ZipArchive::new(fs::File::open(file).ok()?).ok()?;
        let meta = jar.by_name("fabric.mod.json").ok()?;
        let doc: serde_json::Value = serde_json::from_reader(meta.take(256 * 1024)).ok()?;
        Some(
            doc["id"] == "fabric-api"
                && doc["jars"].as_array()?.iter().any(|item| {
                    item["file"].as_str().is_some_and(|file| {
                        file.starts_with("META-INF/jars/fabric-rendering-v1-27.")
                    })
                }),
        )
    }
    check(file) == Some(true)
}

fn publish(path: &Path, data: &[u8]) -> Result<(), String> {
    if path.is_symlink() {
        return Err("Unexpected symbolic link".into());
    }
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(err)?;
    temp.write_all(data).map_err(err)?;
    temp.persist(path).map_err(err)?;
    Ok(())
}

pub fn prepare(
    data: &Path,
    game: &Path,
    version: &str,
    loader: &str,
    outfit: &Outfit,
) -> Result<Option<PathBuf>, String> {
    if !outfit.crown && !outfit.wings && outfit.pet.is_empty() {
        return Ok(None);
    }
    if !matches!(
        outfit.pet.as_str(),
        "" | "panda" | "fox" | "owl" | "drake" | "drone" | "cube"
    ) {
        return Err("Invalid companion".into());
    }
    if version != "26.3" || !loader.eq_ignore_ascii_case("fabric") {
        return Ok(None);
    }
    let mods = game.join("mods");
    if !mods.symlink_metadata().is_ok_and(|m| m.is_dir())
        || !fs::read_dir(&mods).map_err(err)?.flatten().any(|f| {
            f.file_type().is_ok_and(|m| m.is_file())
                && f.path().extension().is_some_and(|e| e == "jar")
                && fabric_api(&f.path())
        })
    {
        return Err("Omega Companion requires Fabric API for 26.3".into());
    }
    let internal = data.join("internal");
    let dir = internal.join("cosmetics");
    for path in [&internal, &dir, game] {
        if path.is_symlink() {
            return Err("Unexpected directory link".into());
        }
    }
    fs::create_dir_all(&dir).map_err(err)?;
    let jar = dir.join("omega-companion-1.0.0.jar");
    publish(&jar, CLIENT)?;
    publish(
        &game.join("omega_cosmetics.json"),
        &serde_json::to_vec(outfit).map_err(err)?,
    )?;
    Ok(Some(jar))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_loads_companion_for_a_supported_fabric_game() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("minecraft");
        let outfit = Outfit {
            crown: false,
            wings: true,
            pet: "fox".into(),
        };
        assert!(prepare(root.path(), &game, "26.3", "Forge", &outfit)
            .unwrap()
            .is_none());
        assert!(prepare(root.path(), &game, "1.21.4", "Fabric", &outfit)
            .unwrap()
            .is_none());
        assert!(prepare(root.path(), &game, "26.3", "Fabric", &outfit).is_err());
        let mods = game.join("mods");
        fs::create_dir_all(&mods).unwrap();
        let mut jar = zip::ZipWriter::new(fs::File::create(mods.join("api.jar")).unwrap());
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        jar.write_all(br#"{"id":"fabric-api","jars":[{"file":"META-INF/jars/fabric-rendering-v1-27.3.2.jar"}]}"#).unwrap();
        jar.finish().unwrap();
        let path = prepare(root.path(), &game, "26.3", "fabric", &outfit)
            .unwrap()
            .unwrap();
        assert_eq!(fs::read(path).unwrap(), CLIENT);
        let settings: Outfit =
            serde_json::from_slice(&fs::read(game.join("omega_cosmetics.json")).unwrap()).unwrap();
        assert_eq!(settings.pet, "fox");
        assert!(!settings.crown && settings.wings);
        assert!(
            prepare(root.path(), &game, "26.3", "fabric", &Outfit::default())
                .unwrap()
                .is_none()
        );
        assert_eq!(fs::read_dir(&mods).unwrap().count(), 1);
    }
}
