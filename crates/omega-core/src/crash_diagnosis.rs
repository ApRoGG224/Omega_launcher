pub mod duplicates;
use std::{
    collections::VecDeque,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    time::SystemTime,
};

pub const MAX_EVIDENCE_BYTES: usize = 10 * 1024;
const MAX_LINE_BYTES: usize = 1024;
const MAX_LINES: usize = 100;

#[derive(Default)]
pub struct CrashLog {
    lines: VecDeque<String>,
    bytes: usize,
    fabric_evidence: Option<String>,
}

impl CrashLog {
    pub fn push(&mut self, line: &str) {
        let mut end = line.len().min(MAX_LINE_BYTES);
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        if end == 0 {
            return;
        }
        let line = &line[..end];
        if self.fabric_evidence.is_none() && missing_fabric_api(line) {
            self.fabric_evidence = Some(line.to_owned());
        }
        if self.lines.iter().any(|last| last == line) {
            return;
        }
        self.bytes += line.len() + 1;
        self.lines.push_back(line.to_owned());
        while self.bytes > MAX_EVIDENCE_BYTES || self.lines.len() > MAX_LINES {
            if let Some(first) = self.lines.pop_front() {
                self.bytes -= first.len() + 1;
            }
        }
    }

    pub fn snapshot(&self) -> String {
        let retained = self
            .fabric_evidence
            .as_deref()
            .filter(|evidence| !self.lines.iter().any(|line| line == *evidence));
        let mut lines = Vec::new();
        let mut remaining = MAX_EVIDENCE_BYTES - retained.map_or(0, |line| line.len() + 1);
        let limit = MAX_LINES - usize::from(retained.is_some());
        for line in self.lines.iter().rev().take(limit) {
            if line.len() + 1 > remaining {
                break;
            }
            remaining -= line.len() + 1;
            lines.push(line.as_str());
        }
        lines.reverse();
        retained
            .into_iter()
            .chain(lines)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    JavaVersion,
    MissingDependency,
    DuplicateMods,
    JavaHeap,
    Mixin,
    Undetermined,
}

#[derive(Debug)]
pub struct Diagnosis {
    pub finding: Finding,
    pub evidence: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct MissingDependency<'a> {
    pub mod_name: &'a str,
    pub mod_version: &'a str,
    pub dependency: &'a str,
    pub requirement: &'a str,
}

pub fn fabric_dependency(line: &str) -> Option<MissingDependency<'_>> {
    let (_, details) = line.split_once("Mod '")?;
    let (source, requirement) = details.split_once(" requires ")?;
    let (name, identity) = source.rsplit_once("' (")?;
    let (id, version) = identity.split_once(") ")?;
    let (requirement, _) = requirement.split_once(", which is missing")?;
    let (range, dependency) = requirement.trim().rsplit_once(' ')?;
    let dependency = dependency.trim_matches('\'');
    if name.is_empty()
        || name.chars().any(char::is_control)
        || version.contains(char::is_whitespace)
        || !mod_id(id)
        || !mod_id(dependency)
    {
        return None;
    }
    Some(MissingDependency {
        mod_name: name,
        mod_version: version,
        dependency,
        requirement: range.strip_suffix(" of").unwrap_or(range),
    })
}

fn mod_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
}

pub fn missing_fabric_api(line: &str) -> bool {
    line.split_once("requires any version of fabric-api")
        .is_some_and(|(_, suffix)| suffix.starts_with(", which is missing"))
}

/// Returns (required, current) Java releases only for explicit JVM diagnostics.
pub fn bytecode_versions(line: &str) -> Option<(u16, u16)> {
    fn release(text: &str) -> Option<u16> {
        let (major, rest) = text.split_once('.')?;
        if !rest.starts_with('0') { return None; }
        let major = major.parse::<u16>().ok()?;
        (49..=144).contains(&major).then(|| major - 44)
    }
    let (_, versions) = line.split_once("class file version ")?;
    let required = release(versions)?;
    let current = release(versions.split_once("class file versions up to ")?.1)?;
    (required > current).then_some((required,current))
}

pub fn diagnose(log: &str, report: &str) -> Diagnosis {
    let mut result = Diagnosis {
        finding: Finding::Undetermined,
        evidence: String::new(),
    };
    for line in report.lines().chain(log.lines()) {
        let finding = if line.contains("UnsupportedClassVersionError") {
            Finding::JavaVersion
        } else if line.contains("Missing or unsupported mandatory dependencies")
            || (line.contains("requires") && line.contains("which is missing"))
        {
            Finding::MissingDependency
        } else if line.contains("Duplicate mods found") {
            Finding::DuplicateMods
        } else if line.contains("java.lang.OutOfMemoryError: Java heap space") {
            Finding::JavaHeap
        } else if line.contains("Mixin apply failed") {
            Finding::Mixin
        } else {
            continue;
        };
        if result.finding == Finding::Undetermined
            || result.finding == Finding::Mixin
            || (result.finding == Finding::MissingDependency
                && fabric_dependency(&result.evidence).is_none()
                && fabric_dependency(line).is_some())
        {
            let mut excerpt = CrashLog::default();
            excerpt.push(line);
            result = Diagnosis {
                finding,
                evidence: excerpt.snapshot(),
            };
        } else if result.finding != finding && finding != Finding::Mixin {
            return Diagnosis {
                finding: Finding::Undetermined,
                evidence: String::new(),
            };
        }
    }
    result
}

pub fn recent_report(game_dir: &Path, started: SystemTime) -> String {
    let reports = game_dir.join("crash-reports");
    if !fs::symlink_metadata(&reports).is_ok_and(|m| m.is_dir()) {
        return String::new();
    }
    let Some(path) = latest_report(&reports, started) else {
        return String::new();
    };
    let mut bytes = Vec::new();
    let read = File::open(path)
        .and_then(|file| file.take(MAX_EVIDENCE_BYTES as u64).read_to_end(&mut bytes));
    if read.is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn latest_report(reports: &Path, started: SystemTime) -> Option<PathBuf> {
    fs::read_dir(reports)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let metadata = entry.path().symlink_metadata().ok()?;
            let time = metadata.modified().ok()?;
            let path = entry.path();
            (metadata.is_file()
                && time >= started
                && path.extension().is_some_and(|ext| ext == "txt"))
            .then_some((time, path))
        })
        .max()
        .map(|(_, path)| path)
}

pub fn validate_instance_root(data_dir: &Path, id: &str) -> Result<PathBuf, String> {
    let root = crate::validate::instance_root_dir(data_dir, id)?;
    let data = fs::canonicalize(data_dir).map_err(|err| err.to_string())?;
    let actual = fs::canonicalize(&root).map_err(|err| err.to_string())?;
    if actual != data.join("instances").join(id) {
        return Err("The instance directory is redirected".into());
    }
    Ok(actual)
}

fn optional_file(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && m.len() <= 512 * 1024 => {
            let mut text = String::new();
            File::open(path)
                .and_then(|file| file.take(512 * 1024 + 1).read_to_string(&mut text))
                .map_err(|err| err.to_string())?;
            if text.len() > 512 * 1024 {
                return Err("Instance config is too large".into());
            }
            Ok(Some(text))
        }
        Ok(_) => Err("Invalid instance config file".into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct ConfigBackup {
    before: Option<String>,
    after: String,
}

pub struct RamChange {
    pub before_mb: u32,
    pub after_mb: u32,
    backup: ConfigBackup,
}

pub fn propose_ram_increase(root: &Path, default_mb: u32) -> Result<RamChange, String> {
    let memory = crate::cache::get_system_memory_info();
    plan_ram(root, default_mb, memory.total_ram_mb, memory.available_ram_mb)
}

fn plan_ram(root: &Path, default_mb: u32, total: u64, available: u64) -> Result<RamChange, String> {
    let before = optional_file(&root.join("instance_config.json"))?;
    let mut json: serde_json::Value = match &before {
        Some(text) => serde_json::from_str(text).map_err(|err| err.to_string())?,
        None => serde_json::json!({}),
    };
    let config: crate::instances_edit::InstanceConfigData =
        serde_json::from_value(json.clone()).map_err(|err| err.to_string())?;
    let before_mb = config
        .max_memory_mb
        .filter(|&mb| mb > 0)
        .unwrap_or(default_mb);
    if available == 0 {
        return Err("Available system memory could not be determined".into());
    }
    let ceiling = crate::instance_creation::ram_limit(total)
        .min(available.saturating_sub(512) as u32);
    let after_mb = before_mb.saturating_add(1024).min(ceiling);
    if after_mb < before_mb.saturating_add(512) || after_mb < config.min_memory_mb.unwrap_or(0) {
        return Err("There is not enough available memory to increase the limit".into());
    }
    json["maxMemoryMb"] = after_mb.into();
    let after = serde_json::to_string_pretty(&json).map_err(|err| err.to_string())?;
    Ok(RamChange {
        before_mb,
        after_mb,
        backup: ConfigBackup { before, after },
    })
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    let directory = path.parent().ok_or("Invalid destination")?;
    let mut temporary =
        tempfile::NamedTempFile::new_in(directory).map_err(|err| err.to_string())?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|err| err.to_string())?;
    temporary.persist(path).map_err(|err| err.to_string())?;
    Ok(())
}

fn backup_path(root: &Path) -> Result<PathBuf, String> {
    let dir = root.join(".omega_backups");
    match fs::create_dir(&dir) {
        Ok(()) => {}
        Err(err)
            if err.kind() == io::ErrorKind::AlreadyExists
                && dir.symlink_metadata().is_ok_and(|m| m.is_dir()) => {}
        Err(err) => return Err(err.to_string()),
    }
    Ok(dir.join("crash-ram.json"))
}

pub fn apply_ram_change(root: &Path, change: &RamChange, default_mb: u32) -> Result<(), String> {
    let fresh = propose_ram_increase(root, default_mb)?;
    if fresh.backup.before != change.backup.before || fresh.after_mb != change.after_mb {
        return Err(
            "Instance settings or available memory changed. Run the diagnosis again.".into(),
        );
    }
    apply_config(root, &change.backup)
}

pub struct JavaChange {
    pub current: u16,
    pub target: u32,
    pub path: String,
    backup: ConfigBackup,
}

pub fn propose_java_change(root: &Path, version: &str, evidence: &str) -> Option<JavaChange> {
    let (required, current) = bytecode_versions(evidence)?;
    let target = crate::java::required_java_version(version);
    if u32::from(required) > target || has_config_backup(root) {
        return None;
    }
    let (path, _) = crate::java::list_system_javas().into_iter()
        .find(|(name, major)| *major == target && Path::new(name).is_absolute())?;
    let before = optional_file(&root.join("instance_config.json")).ok()?;
    let mut json: serde_json::Value = serde_json::from_str(before.as_deref().unwrap_or("{}")).ok()?;
    let config: crate::instances_edit::InstanceConfigData = serde_json::from_value(json.clone()).ok()?;
    if config.java_path.as_ref() == Some(&path) {
        return None;
    }
    json["javaPath"] = path.clone().into();
    let after = serde_json::to_string_pretty(&json).ok()?;
    Some(JavaChange { current, target, path, backup: ConfigBackup { before, after } })
}

pub fn apply_java_change(root: &Path, change: &JavaChange) -> Result<(), String> {
    if crate::java::major_version_of(Path::new(&change.path))? != change.target {
        return Err("Java changed. Run the diagnosis again.".into());
    }
    apply_config(root, &change.backup)
}

fn apply_config(root: &Path, change: &ConfigBackup) -> Result<(), String> {
    if optional_file(&root.join("instance_config.json"))? != change.before {
        return Err("Instance settings changed. Run the diagnosis again.".into());
    }
    let path = backup_path(root)?;
    if optional_file(&path)?.is_some() {
        return Err("There is already a settings backup for this instance. Undo it before applying another repair.".into());
    }
    let backup = serde_json::to_vec(&change).map_err(|err| err.to_string())?;
    if backup.len() > 512 * 1024 {
        return Err("Instance config is too large to back up".into());
    }
    atomic_write(&path, &backup)?;
    if let Err(err) = atomic_write(
        &root.join("instance_config.json"),
        change.after.as_bytes(),
    ) {
        let _ = fs::remove_file(path);
        return Err(err);
    }
    Ok(())
}

pub fn has_config_backup(root: &Path) -> bool {
    let dir = root.join(".omega_backups");
    dir.symlink_metadata().is_ok_and(|m| m.is_dir())
        && dir
            .join("crash-ram.json")
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
}

#[derive(Debug, PartialEq)]
pub enum LastRepair {
    Dependency,
    Settings,
    Duplicate,
}

pub fn last_repair(root: &Path) -> Result<LastRepair, String> {
    let path = backup_path(root)?;
    [
        ("crash-ram.json", LastRepair::Settings),
        ("crash-dependency.json", LastRepair::Dependency),
        ("crash-duplicate.json", LastRepair::Duplicate),
    ].into_iter()
        .filter_map(|(name, kind)| {
            let meta = path.with_file_name(name).symlink_metadata().ok()?;
            if !meta.is_file() { return None; }
            Some((meta.modified().ok()?, kind))
        })
        .max_by_key(|(time, _)| *time)
        .map(|(_, kind)| kind)
        .ok_or_else(|| "No repair backup found".into())
}

pub fn undo_config_change(root: &Path) -> Result<(), String> {
    let path = backup_path(root)?;
    let text = optional_file(&path)?.ok_or("No settings backup found")?;
    let backup: ConfigBackup = serde_json::from_str(&text).map_err(|err| err.to_string())?;
    let config = root.join("instance_config.json");
    let current = optional_file(&config)?;
    if current.as_deref() == Some(backup.after.as_str()) {
        match backup.before {
            Some(original) => atomic_write(&config, original.as_bytes())?,
            None => fs::remove_file(&config).map_err(|err| err.to_string())?,
        }
    } else if current != backup.before {
        return Err("Settings changed after the repair. The backup was kept.".into());
    }
    fs::remove_file(&path).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_exact_fabric_api_requirement() {
        let log = "Mod 'Clay Soldiers Remoulded' (claysoldiers) 1.6.3 requires any version of fabric-api, which is missing!";
        assert!(missing_fabric_api(log));
        let diagnosis = diagnose(log, "Missing or unsupported mandatory dependencies");
        assert_eq!(diagnosis.finding, Finding::MissingDependency);
        let dependency = fabric_dependency(&diagnosis.evidence).unwrap();
        assert_eq!(dependency.mod_name, "Clay Soldiers Remoulded");
        assert_eq!(dependency.mod_version, "1.6.3");
        assert_eq!(dependency.dependency, "fabric-api");
        assert!(!missing_fabric_api(
            "Requires any version of fabric-api-extra, which is missing!"
        ));
        assert!(!missing_fabric_api(
            "Mod requires any version of fabric-api, but version 0.1 is installed"
        ));
    }

    #[test]
    fn class_version_message_requires_two_consistent_versions() {
        let line = "java.lang.UnsupportedClassVersionError: Game (class file version 65.0), this version of the Java Runtime only recognizes class file versions up to 61.0";
        assert_eq!(bytecode_versions(line), Some((21, 17)));
        assert_eq!(bytecode_versions(&line.replace("65.0","52.0")), None);
        assert_eq!(bytecode_versions("UnsupportedClassVersionError"), None);
    }

    #[test]
    fn distinguishes_heap_errors_and_conflicting_evidence() {
        let heap = "java.lang.OutOfMemoryError: Java heap space";
        assert_eq!(diagnose(heap, "").finding, Finding::JavaHeap);
        assert_eq!(
            diagnose(heap, "java.lang.UnsupportedClassVersionError").finding,
            Finding::Undetermined
        );
        assert_eq!(
            diagnose("java.lang.OutOfMemoryError: Metaspace", "").finding,
            Finding::Undetermined
        );
    }

    #[test]
    #[ignore = "requires an installed Java 21"]
    fn switch_installed_java_and_restore_instance() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("instances/test");
        fs::create_dir_all(&root).unwrap();
        let evidence = "UnsupportedClassVersionError: class file version 65.0, only recognizes class file versions up to 61.0";
        let plan = propose_java_change(&root, "1.21.4", evidence).unwrap();
        assert_eq!((plan.current, plan.target), (17, 21));
        apply_java_change(&root, &plan).unwrap();
        let config = crate::instances_edit::get_instance_config(data.path(), "test").unwrap();
        assert_eq!(config.java_path, Some(plan.path));
        undo_config_change(&root).unwrap();
        assert!(!root.join("instance_config.json").exists());
    }

    #[test]
    fn launcher_reads_repaired_heap_and_undo_preserves_other_fields() {
        let data = tempfile::tempdir().unwrap();
        let root = data.path().join("instances/test");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("instance_config.json");
        let original = r#"{"maxMemoryMb":2048,"fullscreen":true,"custom":7}"#;
        fs::write(&file, original).unwrap();
        let plan = plan_ram(&root, 1024, 16384, 8192).unwrap();
        apply_config(&root, &plan.backup).unwrap();
        let config = crate::instances_edit::get_instance_config(data.path(), "test").unwrap();
        assert_eq!(config.max_memory_mb, Some(3072));
        assert_eq!(config.fullscreen, Some(true));
        undo_config_change(&root).unwrap();
        assert_eq!(fs::read_to_string(file).unwrap(), original);
    }

    #[test]
    fn undo_restores_original_bytes_and_keeps_later_edits() {
        let root = tempfile::tempdir().unwrap();
        let config = root.path().join("instance_config.json");
        let backup_path = backup_path(root.path()).unwrap();
        let original = "{ \"max_memory_mb\": 2048 }\n".to_owned();
        let result = "{ \"max_memory_mb\": 3072 }".to_owned();
        let backup = ConfigBackup {
            before: Some(original.clone()),
            after: result.clone(),
        };
        fs::write(&backup_path, serde_json::to_vec(&backup).unwrap()).unwrap();
        fs::write(&config, "{ \"max_memory_mb\": 4096 }").unwrap();
        assert!(undo_config_change(root.path()).is_err());
        assert!(backup_path.exists());
        fs::write(&config, result).unwrap();
        undo_config_change(root.path()).unwrap();
        assert_eq!(fs::read_to_string(&config).unwrap(), original);
        assert!(!backup_path.exists());
    }

    #[test]
    fn bounds_utf8_and_ignores_old_reports() {
        let dir = tempfile::tempdir().unwrap();
        let reports = dir.path().join("crash-reports");
        fs::create_dir(&reports).unwrap();
        fs::write(reports.join("previous.txt"), "old crash").unwrap();
        let started = SystemTime::now();
        assert!(recent_report(dir.path(), started).is_empty());
        let mut log = CrashLog::default();
        let early = "Mod 'Clay Soldiers' (claysoldiers) 1.6.3 requires any version of fabric-api, which is missing!";
        log.push(early);
        log.push(&"я".repeat(4096));
        for i in 0..250 {
            log.push(&format!("{i} {}", "м".repeat(1024)));
        }
        assert!(log.snapshot().len() <= MAX_EVIDENCE_BYTES);
        assert!(log.snapshot().contains("249 "));
        assert!(log.snapshot().contains(early));
    }
}
