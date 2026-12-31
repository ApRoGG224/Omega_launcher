use crate::util::{download_file, emit_log, extract_zip, LogCb};
use std::collections::VecDeque;
use std::io::{Read, Seek};
use std::path::{Path, PathBuf};

pub fn required_java_version(mc_version: &str) -> u32 {
    let clean = mc_version.trim();
    if let Some(pos) = clean.find('w') {
        if let Ok(year) = clean[..pos].parse::<u32>() {
            if year >= 26 {
                return 25;
            } else if year >= 24 {
                return 21;
            } else if year >= 21 {
                return 17;
            } else if year >= 20 {
                return 16;
            } else {
                return 8;
            }
        }
    }
    let parts: Vec<&str> = clean.split('.').collect();
    let major: u32 = parts.first().and_then(|p| p.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.get(1).and_then(|p| p.parse().ok()).unwrap_or(0);
    let patch: u32 = parts.get(2).and_then(|p| p.parse().ok()).unwrap_or(0);
    if major > 1 {
        25
    } else if minor > 20 || (minor == 20 && patch >= 5) {
        21
    } else if minor >= 17 {
        17
    } else {
        8
    }
}

fn adoptium_platform<'a>(os: &'a str, arch: &'a str) -> Result<(&'a str, &'a str), String> {
    let provider_os = match os {
        "macos" => "mac",
        "windows" | "linux" => os,
        _ => {
            return Err(format!(
                "Automatic Java installation is unavailable on {os}"
            ))
        }
    };
    let provider_arch = match arch {
        "x86_64" => "x64",
        "aarch64" | "arm" | "x86" | "s390x" | "riscv64" => arch,
        _ => {
            return Err(format!(
                "Automatic Java installation is unavailable on {os}/{arch}"
            ))
        }
    };
    Ok((provider_os, provider_arch))
}

fn java_bin() -> String {
    format!("java{}", std::env::consts::EXE_SUFFIX)
}

fn find_java_in(root: &Path, executable: &str) -> Option<PathBuf> {
    let mut pending = VecDeque::from([(root.to_path_buf(), 0)]);
    while let Some((folder, depth)) = pending.pop_front() {
        let candidate = folder.join("bin").join(executable);
        if candidate.is_file() {
            return Some(candidate);
        }
        // Skip symlinked directories and bound traversal to runtime package layouts.
        if depth == 5 {
            continue;
        }
        if let Ok(entries) = std::fs::read_dir(&folder) {
            let mut children: Vec<_> = entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .collect();
            children.sort_unstable();
            pending.extend(children.into_iter().map(|child| (child, depth + 1)));
        }
    }
    None
}

fn candidate_java_paths() -> Vec<PathBuf> {
    let executable = java_bin();
    let mut candidates = Vec::new();
    if let Some(home) = std::env::var_os("JAVA_HOME") {
        if let Some(java) = find_java_in(Path::new(&home), &executable) {
            candidates.push(java);
        }
    }
    let platform_jvm_dir = match std::env::consts::OS {
        "linux" => Some("/usr/lib/jvm"),
        "macos" => Some("/Library/Java/JavaVirtualMachines"),
        _ => None,
    };
    if let Some(entries) = platform_jvm_dir.and_then(|dir| std::fs::read_dir(dir).ok()) {
        candidates.extend(
            entries
                .flatten()
                .filter_map(|entry| find_java_in(&entry.path(), &executable)),
        );
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| dir.join(&executable))
                .filter(|java| java.is_file()),
        );
    }
    candidates
}

pub fn find_system_java(required_major: u32) -> Option<String> {
    for candidate in candidate_java_paths() {
        if candidate.components().count() > 1 && !candidate.exists() {
            continue;
        }
        if let Ok(major) = major_version_of(&candidate) {
            if major >= required_major {
                return Some(candidate.to_string_lossy().to_string());
            }
        }
    }
    None
}

/// Enumerate all working Java runtimes installed on the system along with their major version.
pub fn list_system_javas() -> Vec<(String, u32)> {
    let mut found = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for candidate in candidate_java_paths() {
        if candidate.components().count() > 1 && !candidate.exists() {
            continue;
        }
        if let Ok(major) = major_version_of(&candidate) {
            let s = candidate.to_string_lossy().to_string();
            if seen.insert(s.clone()) {
                found.push((s, major));
            }
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1));
    found
}

pub fn major_version_of(java: &Path) -> Result<u32, String> {
    let output = std::process::Command::new(java)
        .arg("-XshowSettings:properties")
        .arg("-version")
        .output()
        .map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&output.stderr);
    for line in text.lines() {
        if let Some(version) = line.split("java.version =").nth(1) {
            let v = version.trim();
            if let Some(rest) = v.strip_prefix("1.") {
                return rest
                    .split('.')
                    .next()
                    .unwrap_or("")
                    .parse::<u32>()
                    .map_err(|e| e.to_string());
            }
            return v
                .split('.')
                .next()
                .unwrap_or("")
                .parse::<u32>()
                .map_err(|e| e.to_string());
        }
    }
    Err("Could not parse java version".to_string())
}

pub async fn ensure_java(
    mc_version: &str,
    root: &Path,
    on_log: LogCb<'_>,
) -> Result<String, String> {
    let java_version = java_version_from_profile(root, mc_version)
        .unwrap_or_else(|| required_java_version(mc_version));
    if let Some(system_java) = find_system_java(java_version) {
        emit_log(
            on_log,
            &format!("[java/INFO] Using system Java {java_version}+ at {system_java}"),
        );
        return Ok(system_java);
    }
    let runtime_dir = root.join("runtime");
    let jre_dir = runtime_dir.join(format!("jre{java_version}"));
    let executable = java_bin();
    if let Some(java) = find_java_in(&jre_dir, &executable) {
        emit_log(
            on_log,
            &format!(
                "[java/INFO] Found cached Java {java_version} at {}",
                java.display()
            ),
        );
        return Ok(java.to_string_lossy().into_owned());
    }

    let (os, arch) = adoptium_platform(std::env::consts::OS, std::env::consts::ARCH)?;
    emit_log(
        on_log,
        &format!("[java/INFO] Downloading Java {java_version} for {os}/{arch} from Adoptium"),
    );
    std::fs::create_dir_all(&runtime_dir).map_err(|e| e.to_string())?;
    let stage = tempfile::tempdir_in(&runtime_dir).map_err(|e| e.to_string())?;
    let archive = stage
        .path()
        .join(format!("Java-{java_version}-{os}-{arch}.archive"));
    let api_url = format!(
        "https://api.adoptium.net/v3/binary/latest/{java_version}/ga/{os}/{arch}/jre/hotspot/normal/eclipse"
    );
    download_file(&reqwest::Client::new(), &api_url, &archive, on_log)
        .await
        .map_err(|e| format!("Failed to download Java {java_version} for {os}/{arch}: {e}"))?;

    emit_log(
        on_log,
        &format!("[java/INFO] Extracting Java {java_version}"),
    );
    let unpacked = stage.path().join("unpacked");
    let java = tokio::task::spawn_blocking(move || {
        unpack_runtime(&archive, &unpacked)?;
        let java = find_java_in(&unpacked, &executable)
            .ok_or_else(|| format!("Java archive is missing bin/{executable}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = java.metadata().map_err(|e| e.to_string())?.permissions();
            if permissions.mode() & 0o100 == 0 {
                permissions.set_mode(permissions.mode() | 0o100);
                std::fs::set_permissions(&java, permissions).map_err(|e| e.to_string())?;
            }
        }
        let relative = java.strip_prefix(&unpacked).map_err(|e| e.to_string())?;
        let previous = stage.path().join("previous");
        if jre_dir.exists() {
            if let Some(existing) = find_java_in(&jre_dir, &executable) {
                return Ok(existing);
            }
            std::fs::rename(&jre_dir, &previous).map_err(|e| e.to_string())?;
        }
        if let Err(error) = std::fs::rename(&unpacked, &jre_dir) {
            if previous.exists() {
                if let Err(restore) = std::fs::rename(&previous, &jre_dir) {
                    let saved = stage.keep();
                    return Err(format!(
                        "Could not install Java: {error}; recovery copy: {} ({restore})",
                        saved.display()
                    ));
                }
            }
            return Err(format!("Could not install Java: {error}"));
        }
        Ok(jre_dir.join(relative))
    })
    .await
    .map_err(|e| e.to_string())??;
    emit_log(
        on_log,
        &format!(
            "[java/INFO] Java {java_version} ready at {}",
            java.display()
        ),
    );
    Ok(java.to_string_lossy().into_owned())
}

fn java_version_from_profile(root: &Path, mc_version: &str) -> Option<u32> {
    let path = root
        .join("versions")
        .join(mc_version)
        .join(format!("{mc_version}.json"));
    let file = std::fs::File::open(path).ok()?;
    let profile: serde_json::Value = serde_json::from_reader(file).ok()?;
    u32::try_from(profile.pointer("/javaVersion/majorVersion")?.as_u64()?)
        .ok()
        .filter(|&version| version > 0)
}

fn unpack_runtime(path: &Path, destination: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut magic = [0; 4];
    file.read_exact(&mut magic).map_err(|e| e.to_string())?;
    file.rewind().map_err(|e| e.to_string())?;
    match magic {
        [0x1f, 0x8b, ..] => tar::Archive::new(flate2::read::GzDecoder::new(file))
            .unpack(destination)
            .map_err(|e| format!("Failed to extract Java tar.gz: {e}")),
        [b'P', b'K', 3, 4] => extract_zip(path, destination).map(|_| ()),
        _ => Err("Java archive is neither a ZIP nor a gzip-compressed tar".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_java_inside_flat_and_nested_runtime_packages() {
        let root = tempfile::tempdir().unwrap();
        for (folder, executable) in [
            ("linux", "java"),
            ("windows/vendor/jre", "java.exe"),
            ("macos/vendor/Contents/Home", "java"),
        ] {
            let os = folder.split('/').next().unwrap();
            let bin = root.path().join(folder).join("bin");
            std::fs::create_dir_all(&bin).unwrap();
            let java = bin.join(executable);
            std::fs::write(&java, b"test executable").unwrap();
            assert_eq!(find_java_in(&root.path().join(os), executable), Some(java));
        }
        assert_eq!(find_java_in(&root.path().join("linux"), "java.exe"), None);
        assert_eq!(
            adoptium_platform("macos", "aarch64"),
            Ok(("mac", "aarch64"))
        );
        assert_eq!(
            adoptium_platform("windows", "x86_64"),
            Ok(("windows", "x64"))
        );
        assert_eq!(adoptium_platform("linux", "x86_64"), Ok(("linux", "x64")));
        assert!(adoptium_platform("freebsd", "x86_64").is_err());
    }

    #[test]
    fn reads_archives_by_format_and_finds_the_executable() {
        use std::io::Write;

        let dir = tempfile::tempdir().unwrap();
        let zipped = dir.path().join("package-one");
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&zipped).unwrap());
        zip.start_file(
            "vendor/bin/java.exe",
            zip::write::SimpleFileOptions::default(),
        )
        .unwrap();
        zip.write_all(b"java").unwrap();
        zip.finish().unwrap();
        let zip_dest = dir.path().join("unpacked-zip");
        unpack_runtime(&zipped, &zip_dest).unwrap();
        assert_eq!(
            find_java_in(&zip_dest, "java.exe"),
            Some(zip_dest.join("vendor/bin/java.exe"))
        );

        let compressed = dir.path().join("package-two");
        let gzip = flate2::write::GzEncoder::new(
            std::fs::File::create(&compressed).unwrap(),
            flate2::Compression::fast(),
        );
        let mut archive = tar::Builder::new(gzip);
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o755);
        header.set_cksum();
        archive
            .append_data(&mut header, "runtime/Contents/Home/bin/java", &b"java"[..])
            .unwrap();
        archive.into_inner().unwrap().finish().unwrap();
        let tar_dest = dir.path().join("unpacked-tar");
        unpack_runtime(&compressed, &tar_dest).unwrap();
        assert_eq!(
            find_java_in(&tar_dest, "java"),
            Some(tar_dest.join("runtime/Contents/Home/bin/java"))
        );
    }

    #[test]
    fn reads_java_requirement_from_the_minecraft_profile() {
        let root = tempfile::tempdir().unwrap();
        let version = root.path().join("versions/custom-version");
        std::fs::create_dir_all(&version).unwrap();
        std::fs::write(
            version.join("custom-version.json"),
            br#"{"javaVersion":{"majorVersion":25}}"#,
        )
        .unwrap();
        assert_eq!(
            java_version_from_profile(root.path(), "custom-version"),
            Some(25)
        );
        assert_eq!(java_version_from_profile(root.path(), "missing"), None);
    }

    #[test]
    fn maps_mc_versions_to_java_versions() {
        assert_eq!(required_java_version("1.8.9"), 8);
        assert_eq!(required_java_version("1.16.5"), 8);
        assert_eq!(required_java_version("1.17.1"), 17);
        assert_eq!(required_java_version("1.20.1"), 17);
        assert_eq!(required_java_version("1.20.5"), 21);
        assert_eq!(required_java_version("1.21.4"), 21);
        assert_eq!(required_java_version("24w45a"), 21);
        assert_eq!(required_java_version("26.3"), 25);
    }
}
