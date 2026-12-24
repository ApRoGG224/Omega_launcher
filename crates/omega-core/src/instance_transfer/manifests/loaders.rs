use super::*;
use std::path::Path;

type Jar = zip::ZipArchive<File>;
const LIMIT: u64 = 256 * 1024;

pub(super) fn read(
    path: &Path,
    loader: &str,
    bundled: &mut Providers,
    stop: &AtomicBool,
) -> Result<Vec<Manifest>> {
    let file = File::open(path).map_err(err)?;
    let file = match loader {
        "Forge" | "NeoForge" => {
            let mut jar = Jar::new(file).map_err(err)?;
            return forge(&mut jar, loader);
        }
        "Quilt" => {
            let mut jar = Jar::new(file).map_err(err)?;
            if let Some(bytes) = read_entry(&mut jar, "quilt.mod.json", LIMIT)? {
                return quilt(&bytes);
            }
            jar.into_inner()
        }
        _ => file,
    };
    Ok(
        inspect(file, 0, &mut (64 * 1024 * 1024), &mut 0, bundled, stop)?
            .into_iter()
            .collect(),
    )
}

#[derive(Deserialize)]
struct ForgeFile {
    mods: Vec<ForgeMod>,
    #[serde(default)]
    dependencies: BTreeMap<String, Vec<Dependency>>,
}

#[derive(Deserialize)]
struct ForgeMod {
    #[serde(rename = "modId")]
    id: String,
    #[serde(default)]
    version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Dependency {
    mod_id: String,
    mandatory: Option<bool>,
    #[serde(rename = "type")]
    kind: Option<String>,
    side: Option<String>,
    version_range: Option<String>,
}

fn forge(jar: &mut Jar, loader: &str) -> Result<Vec<Manifest>> {
    let mut bytes = None;
    if loader == "NeoForge" {
        bytes = read_entry(jar, "META-INF/neoforge.mods.toml", LIMIT)?;
    }
    if bytes.is_none() {
        bytes = read_entry(jar, "META-INF/mods.toml", LIMIT)?;
    }
    let Some(bytes) = bytes else {
        // Older Forge releases predate mods.toml.
        return Ok(vec![]);
    };
    let mut doc: ForgeFile =
        toml::from_str(std::str::from_utf8(&bytes).map_err(err)?).map_err(err)?;
    let metadata = read_entry(jar, "META-INF/MANIFEST.MF", LIMIT)?.unwrap_or_default();
    let metadata = String::from_utf8_lossy(&metadata);
    let version = metadata
        .lines()
        .find_map(|line| line.strip_prefix("Implementation-Version: "));
    let mut result = vec![];
    for item in doc.mods {
        let mut manifest = Manifest {
            schema_version: 1,
            id: item.id,
            version: if item.version == "${file.jarVersion}" {
                version.unwrap_or("").trim().to_owned()
            } else {
                item.version
            },
            ..Default::default()
        };
        for dep in doc.dependencies.remove(&manifest.id).unwrap_or_default() {
            if dep.side.as_deref() == Some("SERVER") {
                continue;
            }
            let group = match dep.kind.as_deref() {
                Some("incompatible") => &mut manifest.breaks,
                Some("discouraged") => continue,
                Some("optional") => &mut manifest.optional,
                None if dep.mandatory == Some(false) => &mut manifest.optional,
                _ => &mut manifest.depends,
            };
            group.insert(
                dep.mod_id,
                maven(dep.version_range.as_deref().unwrap_or("*"))?,
            );
        }
        result.push(manifest);
    }
    Ok(result)
}

fn maven(mut input: &str) -> Result<Range> {
    input = input.trim();
    if !input.starts_with(['[', '(']) {
        // A bare Maven version is a recommendation, not a hard requirement.
        return Ok(Range::Single("*".into()));
    }
    let mut alternatives = Vec::new();
    while !input.is_empty() {
        let end = input.find([']', ')']).ok_or("Invalid Maven range")?;
        if end < 1 || !input.starts_with(['[', '(']) {
            return Err("Invalid Maven range".into());
        }
        let inner = &input[1..end];
        let low = input.starts_with('[');
        let high = input.as_bytes()[end] == b']';
        let term = match inner.split_once(',') {
            Some((min, max)) => {
                let mut terms = vec![];
                if !min.trim().is_empty() {
                    terms.push(format!("{}{}", if low { ">=" } else { ">" }, min.trim()));
                }
                if !max.trim().is_empty() {
                    terms.push(format!("{}{}", if high { "<=" } else { "<" }, max.trim()));
                }
                terms.join(" ")
            }
            None if low && high => format!("={}", inner.trim()),
            _ => return Err("Invalid Maven range".into()),
        };
        alternatives.push(term);
        input = input[end + 1..].trim_start();
        if !input.is_empty() {
            input = input
                .strip_prefix(',')
                .ok_or("Invalid Maven union")?
                .trim_start();
        }
    }
    Ok(Range::AnyOf(alternatives))
}

fn quilt(bytes: &[u8]) -> Result<Vec<Manifest>> {
    let doc: serde_json::Value = serde_json::from_slice(bytes).map_err(err)?;
    let loader = &doc["quilt_loader"];
    let mut manifest = Manifest {
        id: loader["id"].as_str().ok_or("Missing Quilt ID")?.into(),
        version: loader["version"]
            .as_str()
            .ok_or("Missing Quilt version")?
            .into(),
        schema_version: 1,
        ..Default::default()
    };
    for provided in loader["provides"].as_array().into_iter().flatten() {
        if let Some(id) = provided.as_str().or_else(|| provided["id"].as_str()) {
            manifest.provides.push(id.into());
        }
    }
    for (key, group) in [
        ("depends", &mut manifest.depends),
        ("breaks", &mut manifest.breaks),
    ] {
        for dep in loader[key].as_array().into_iter().flatten() {
            if dep.get("unless").is_some() || dep["optional"] == true || dep.is_array() {
                continue;
            }
            let id = dep
                .as_str()
                .or_else(|| dep["id"].as_str())
                .ok_or("Missing Quilt dependency ID")?;
            let range = match dep.get("versions") {
                None => Range::Single("*".into()),
                Some(v) => serde_json::from_value(v.clone()).map_err(err)?,
            };
            group.insert(id.into(), range);
        }
    }
    Ok(vec![manifest])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write(path: &Path, name: &str, text: &str) {
        let mut jar = zip::ZipWriter::new(File::create(path).unwrap());
        jar.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        jar.write_all(text.as_bytes()).unwrap();
        jar.finish().unwrap();
    }

    #[test]
    fn forge_variants_check_client_requirements_and_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        for (loader, name, optional) in [
            ("Forge", "META-INF/mods.toml", "mandatory=false"),
            ("NeoForge", "META-INF/neoforge.mods.toml", "type='optional'"),
        ] {
            let mut target = crate::instance_transfer::tests::template();
            target.loader = loader.into();
            let a = dir.path().join("a.jar");
            let b = dir.path().join("b.jar");
            write(
                &a,
                name,
                &format!(
                    r#"
[[mods]]
modId="map"
version="1.0"
[[dependencies.map]]
modId="coords"
versionRange="[3.0,4)"
[[dependencies.map]]
modId="other"
{optional}
[[dependencies.map]]
modId="server"
side="SERVER"
"#
                ),
            );
            assert!(validate(&target, loader, [a.clone()], &stop)
                .unwrap_err()
                .contains("coords"));
            for (version, ok) in [("2.9", false), ("3.0", true), ("3.9", true), ("4", false)] {
                write(
                    &b,
                    name,
                    &format!("[[mods]]\nmodId='coords'\nversion='{version}'"),
                );
                assert_eq!(
                    validate(&target, loader, [a.clone(), b.clone()], &stop).is_ok(),
                    ok
                );
            }
        }
        let union = maven("(,1.0],[2.0,)").unwrap();
        assert!(union.matches("1") && union.matches("2") && !union.matches("1.5"));
    }

    #[test]
    fn quilt_accepts_fabric_providers_and_checks_loader_version() {
        let dir = tempfile::tempdir().unwrap();
        let stop = AtomicBool::new(false);
        let mut target = crate::instance_transfer::tests::template();
        target.loader = "Quilt".into();
        let a = dir.path().join("a.jar");
        let b = dir.path().join("b.jar");
        write(
            &a,
            "quilt.mod.json",
            r#"{"schema_version":1,"quilt_loader":{"id":"map","version":"1.0","depends":["coords",{"id":"quilt_loader","versions":">=0.26"}]}}"#,
        );
        write(
            &b,
            "fabric.mod.json",
            r#"{"schemaVersion":1,"id":"coords","version":"1.0"}"#,
        );
        assert!(validate(
            &target,
            "Quilt 0.25 · Java 21",
            [a.clone(), b.clone()],
            &stop
        )
        .unwrap_err()
        .contains("quilt_loader"));
        validate(&target, "Quilt 0.26 · Java 21", [a, b], &stop).unwrap();
    }
}
