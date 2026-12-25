//! Archives stay outside saves. A world must never be opened by the wrong game.
use super::*;
use std::io::Write;
use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct World {
    pub name: String,
    pub size: u64,
    pub(super) digest: String,
    pub selected: bool,
}

pub(super) fn walk(
    root: &Path,
    dir: &Path,
    depth: usize,
    files: &mut Vec<String>,
    stop: &AtomicBool,
) -> Result<()> {
    if depth > 64 {
        return Err("World directory nesting exceeds 64".into());
    }
    for entry in fs::read_dir(dir).map_err(err)? {
        check(stop)?;
        let e = entry.map_err(err)?;
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| "Invalid file name")?;
        if name.contains(':')
            || name.chars().any(char::is_control)
            || validate::validate_world_name(&name)? != name
        {
            return Err("Invalid world entry".into());
        }
        let ty = e.file_type().map_err(err)?;
        if ty.is_dir() {
            walk(root, &e.path(), depth + 1, files, stop)?;
        } else if ty.is_file() {
            if files.len() >= 100000 {
                return Err("Too many world files".into());
            }
            let relative = e
                .path()
                .strip_prefix(root)
                .map_err(err)?
                .to_string_lossy()
                .replace('\\', "/");
            files.push(relative);
        } else {
            return Err(format!("Unsafe world entry · {name}"));
        }
    }
    Ok(())
}

pub(super) fn inventory(
    saves: &Path,
    name: &str,
    stop: &AtomicBool,
    mut archive: Option<&mut ZipWriter<fs::File>>,
) -> Result<World> {
    if validate::validate_world_name(name)? != name || name.contains(':') {
        return Err("Invalid world name".into());
    }
    let root = saves.join(name);
    if !directory(&root)? {
        return Err("World missing".into());
    }
    let mut files = Vec::new();
    walk(&root, &root, 0, &mut files, stop)?;
    files.sort();
    let mut digest = Sha512::new();
    let mut size = 0u64;
    let mut buf = vec![0; 65536];
    for path in files {
        let mut file = fs::File::open(root.join(&path)).map_err(err)?;
        if let Some(zip) = archive.as_deref_mut() {
            zip.start_file(
                &path,
                SimpleFileOptions::default()
                    .large_file(true)
                    .compression_method(zip::CompressionMethod::Stored),
            )
            .map_err(err)?;
        }
        let mut hash = Sha512::new();
        loop {
            check(stop)?;
            let n = file.read(&mut buf).map_err(err)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            hash.update(&buf[..n]);
            if let Some(zip) = archive.as_deref_mut() {
                zip.write_all(&buf[..n]).map_err(err)?;
            }
        }
        digest.update(path.as_bytes());
        digest.update([0]);
        digest.update(hash.finalize());
    }
    Ok(World {
        name: name.into(),
        size,
        digest: hex::encode(digest.finalize()),
        selected: true,
    })
}

pub(super) fn list(game: &Path, stop: &AtomicBool) -> Result<Vec<World>> {
    let saves = game.join("saves");
    if !directory(&saves)? {
        return Ok(vec![]);
    }
    let mut worlds = vec![];
    for entry in fs::read_dir(&saves).map_err(err)? {
        let e = entry.map_err(err)?;
        if !e.file_type().map_err(err)?.is_dir() {
            continue;
        }
        let name = e
            .file_name()
            .into_string()
            .map_err(|_| "Invalid world name")?;
        worlds.push(inventory(&saves, &name, stop, None)?);
    }
    worlds.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(worlds)
}

pub(super) fn archive(game: &Path, root: &Path, world: &World, stop: &AtomicBool) -> Result<()> {
    let saves = game.join("saves");
    if !directory(&saves)? {
        return Err("World missing".into());
    }
    let dir = root.join("world-backups");
    fs::create_dir_all(&dir).map_err(err)?;
    let path = dir.join(format!("{}.zip", world.name));
    let mut zip = ZipWriter::new(fs::File::create_new(&path).map_err(err)?);
    if inventory(&saves, &world.name, stop, Some(&mut zip))? != *world {
        return Err(format!("World changed · {}", world.name));
    }
    zip.finish().map_err(err)?.sync_all().map_err(err)?;
    let mut zip = ZipArchive::new(fs::File::open(&path).map_err(err)?).map_err(err)?;
    let mut buffer = vec![0; 65536];
    for index in 0..zip.len() {
        let mut file = zip.by_index(index).map_err(err)?;
        loop {
            check(stop)?;
            if file.read(&mut buffer).map_err(err)? == 0 {
                break;
            }
        }
    }
    Ok(())
}
