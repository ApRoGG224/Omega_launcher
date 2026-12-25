use super::{backup_path, optional_file};
use crate::instance_transfer::manifests::declared_mods;
use sha2::{Digest, Sha512};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(serde::Serialize, serde::Deserialize, PartialEq, Debug)]
pub struct Duplicate {
    pub id: String,
    pub version: String,
    pub name: String,
    hash: String,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn mods(root: &Path) -> Result<PathBuf, String> {
    let game = root.join("minecraft");
    let dir = game.join("mods");
    for path in [&game, &dir] {
        if !path.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            return Err("Invalid mods folder".into());
        }
    }
    Ok(dir)
}

fn hash(path: &Path) -> Result<String, String> {
    if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err("Invalid mod file".into());
    }
    let mut input = fs::File::open(path).map_err(err)?;
    let mut digest = Sha512::new();
    std::io::copy(&mut input, &mut digest).map_err(err)?;
    Ok(hex::encode(digest.finalize()))
}

fn valid_name(name: &str) -> bool {
    name.ends_with(".jar") && !name.contains(['/', '\\', ':']) && !name.contains(char::is_control)
}

pub fn candidates(root: &Path, loader: &str) -> Result<Vec<Duplicate>, String> {
    let dir = mods(root)?;
    let mut ids = BTreeMap::<String, BTreeMap<String, String>>::new();
    for entry in fs::read_dir(&dir).map_err(err)? {
        let entry = entry.map_err(err)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !valid_name(&name) || !entry.file_type().map_err(err)?.is_file() {
            continue;
        }
        if let Ok(declared) = declared_mods(&entry.path(), loader) {
            for (id, version) in declared {
                if !id.is_empty()
                    && !id.contains(char::is_control)
                    && !version.contains(char::is_control)
                {
                    ids.entry(id).or_default().insert(name.clone(), version);
                }
            }
        }
    }
    let Some((id, files)) = ids.into_iter().find(|(_, files)| files.len() > 1) else {
        return Ok(vec![]);
    };
    files
        .into_iter()
        .map(|(name, version)| {
            let hash = hash(&dir.join(&name))?;
            Ok(Duplicate {
                id: id.clone(),
                name,
                version,
                hash,
            })
        })
        .collect()
}

fn move_new(source: &Path, dest: &Path) -> Result<(), String> {
    fs::hard_link(source, dest).map_err(err)?;
    if let Err(error) = fs::remove_file(source) {
        fs::remove_file(dest).map_err(err)?;
        return Err(err(error));
    }
    Ok(())
}

pub fn disable(root: &Path, loader: &str, choice: &Duplicate) -> Result<(), String> {
    use std::io::Write;
    if !candidates(root, loader)?.contains(choice) {
        return Err("Duplicate mods changed. Run the diagnosis again.".into());
    }
    let dir = mods(root)?;
    let path = backup_path(root)?.with_file_name("crash-duplicate.json");
    let mut marker = tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(err)?;
    marker
        .write_all(&serde_json::to_vec(choice).map_err(err)?)
        .map_err(err)?;
    marker.as_file().sync_all().map_err(err)?;
    marker.persist_noclobber(&path).map_err(err)?;
    let result = move_new(
        &dir.join(&choice.name),
        &dir.join(format!("{}.disabled", choice.name)),
    );
    if result.is_err() {
        fs::remove_file(path).map_err(err)?;
    }
    result
}

pub fn undo(root: &Path) -> Result<bool, String> {
    let path = backup_path(root)?.with_file_name("crash-duplicate.json");
    let Some(raw) = optional_file(&path)? else {
        return Ok(false);
    };
    let choice: Duplicate = serde_json::from_str(&raw).map_err(err)?;
    if !valid_name(&choice.name) {
        return Err("Invalid duplicate backup".into());
    }
    let dir = mods(root)?;
    let old = dir.join(&choice.name);
    let disabled = dir.join(format!("{}.disabled", choice.name));
    if !disabled.try_exists().map_err(err)? && hash(&old)? == choice.hash {
        fs::remove_file(path).map_err(err)?;
        return Ok(true);
    }
    if hash(&disabled)? != choice.hash {
        return Err("Disabled mod has changed".into());
    }
    move_new(&disabled, &old)?;
    fs::remove_file(path).map_err(err)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn rescans_duplicates_and_never_overwrites_new_files() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path();
        let dir = root.join("minecraft/mods");
        fs::create_dir_all(&dir).unwrap();
        for version in ["1", "2"] {
            let file = fs::File::create(dir.join(format!("{version}.jar"))).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
                .unwrap();
            let doc = serde_json::json!({"id":"shared","version":version,"schemaVersion":1});
            zip.write_all(doc.to_string().as_bytes()).unwrap();
            zip.finish().unwrap();
        }
        let list = candidates(root, "Fabric").unwrap();
        assert_eq!(list.len(), 2);
        let path = dir.join("2.jar");
        let disabled = dir.join("2.jar.disabled");
        fs::write(&disabled, b"owned").unwrap();
        assert!(disable(root, "Fabric", &list[1]).is_err());
        assert_eq!(fs::read(&disabled).unwrap(), b"owned");
        fs::remove_file(&disabled).unwrap();
        disable(root, "Fabric", &list[1]).unwrap();
        assert!(candidates(root, "Fabric").unwrap().is_empty());
        assert!(disable(root, "Fabric", &list[0]).is_err());
        fs::write(&path, b"edited").unwrap();
        assert!(undo(root).is_err());
        fs::remove_file(&path).unwrap();
        assert!(undo(root).unwrap());
        assert_eq!(candidates(root, "Fabric").unwrap(), list);
    }
}
