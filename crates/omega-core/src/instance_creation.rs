use crate::{cache, customization, db, instances_edit, validate, versions};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

pub const TEMPLATE_PREFIX: &str = "omega://pack/";
pub const MIN_RAM_MB: u32 = 512;
pub const ICONS: &[&str] = &[
    "diamond_sword",
    "diamond_pickaxe",
    "obsidian",
    "end_crystal",
    "totem_of_undying",
    "golden_apple",
    "ender_pearl",
    "tnt",
    "netherite_sword",
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct InstanceTemplate {
    pub schema: u8,
    pub name: String,
    pub icon: String,
    pub version: String,
    pub loader: String,
    pub ram_mb: u32,
}

pub fn ram_limit(total_mb: u64) -> u32 {
    if total_mb == 0 {
        32768
    } else {
        total_mb.clamp(512, 32768) as u32
    }
}

pub fn parse_ram_mb(text: &str, gb: bool, limit: u32) -> Option<u32> {
    let text = text.trim();
    let mb = if gb {
        if !text
            .chars()
            .all(|c| c.is_ascii_digit() || c == ',' || c == '.')
        {
            return None;
        }
        let value: f64 = text.replace(',', ".").parse().ok()?;
        (value * 1024.0).round() as u32
    } else {
        if !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok()?
    };
    (MIN_RAM_MB..=limit).contains(&mb).then_some(mb)
}

fn numeric_release(id: &str) -> Option<(u32, u32, u32)> {
    let mut parts = id.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map(str::parse).transpose().ok()?.unwrap_or(0);
    let patch = parts.next().map(str::parse).transpose().ok()?.unwrap_or(0);
    Some((major, minor, patch))
}

#[derive(Debug)]
pub struct CreatedInstance {
    pub id: String,
    pub selected: bool,
}

pub fn select_instance(data: &Path, id: &str) -> Result<(), String> {
    let mut conn = db::init_db(data)?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|e| e.to_string())?;
    if !db::load_instances(&tx)?
        .iter()
        .any(|instance| instance.id == id)
    {
        return Err("Instance no longer exists".into());
    }
    // Preserve settings written by another window while the instance was being created.
    let mut settings = db::kv_get(&tx, "launcher_settings_v1")?
        .map(|raw| serde_json::from_str::<customization::LauncherSettings>(&raw))
        .transpose()
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    settings.active_instance_id = id.to_owned();
    customization::save_settings(&tx, &settings)?;
    tx.commit().map_err(|e| e.to_string())
}

impl InstanceTemplate {
    pub(crate) fn validate_fields(&self) -> Result<(), String> {
        if self.schema != 1
            || self.name.trim().is_empty()
            || self.name.len() > 240
            || self.name.chars().any(char::is_control)
            || self.version.is_empty()
            || self.version.len() > 96
            || self.version.contains(['/', '\\', ':'])
            || self.version.chars().any(char::is_control)
            || !matches!(
                self.loader.as_str(),
                "Vanilla" | "Fabric" | "Quilt" | "Forge" | "NeoForge"
            )
            || !ICONS.contains(&self.icon.as_str())
            || !(MIN_RAM_MB..=32768).contains(&self.ram_mb)
        {
            return Err("Invalid instance template".into());
        }
        Ok(())
    }

    pub fn validate(&self, catalog: &versions::VersionCatalog) -> Result<(), String> {
        use versions::VersionType::*;
        self.validate_fields()?;
        let version = catalog
            .all_versions
            .iter()
            .find(|item| item.version == self.version)
            .ok_or("Minecraft version isn't available in this catalog")?;
        let release = numeric_release(&version.version);
        let supported = match self.loader.as_str() {
            "Vanilla" => true,
            "Fabric" | "Quilt" => {
                version.version_type == Snapshot
                    || (version.version_type == Release && release.is_some_and(|v| v >= (1, 14, 0)))
            }
            "Forge" => version.version_type == Release,
            "NeoForge" => {
                version.version_type == Release && release.is_some_and(|v| v >= (1, 20, 2))
            }
            _ => false,
        };
        if !supported {
            return Err("Select a compatible loader for this Minecraft version".into());
        }
        Ok(())
    }

    pub fn link(&self) -> Result<String, String> {
        self.validate_fields()?;
        let data = serde_json::to_vec(self).map_err(|err| err.to_string())?;
        Ok(format!("{TEMPLATE_PREFIX}{}", URL_SAFE_NO_PAD.encode(data)))
    }

    pub fn from_link(link: &str) -> Result<Self, String> {
        let encoded = link
            .trim()
            .strip_prefix(TEMPLATE_PREFIX)
            .ok_or("Unknown template link")?;
        if encoded.len() > 2048 {
            return Err("Template link is too long".into());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| "Invalid template encoding")?;
        let template: Self = serde_json::from_slice(&bytes).map_err(|_| "Invalid template data")?;
        template.validate_fields()?;
        Ok(template)
    }

    pub fn create(
        &self,
        data_dir: &Path,
        folder: Option<String>,
    ) -> Result<CreatedInstance, String> {
        self.validate_fields()?;
        let limit = ram_limit(cache::get_system_memory_info().total_ram_mb);
        if !(MIN_RAM_MB..=limit).contains(&self.ram_mb) {
            return Err(format!("RAM must be between {MIN_RAM_MB} and {limit} MB"));
        }
        let mut conn = db::init_db(data_dir)?;
        let transaction = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|err| err.to_string())?;
        if let Some(folder) = folder.as_ref() {
            if !db::load_instance_folders(&transaction)?
                .unwrap_or_default()
                .iter()
                .any(|f| &f.id == folder)
            {
                return Err("The selected folder no longer exists".into());
            }
        }
        let instance = db::DbInstance {
            id: format!("inst_{}", uuid::Uuid::new_v4()),
            name: self.name.clone(),
            mc_version: self.version.clone(),
            loader: self.loader.clone(),
            x: 0.0,
            y: 0.0,
            icon: Some(self.icon.clone()),
            group_name: folder,
            play_time_ms: Some(0),
            last_played_at: None,
        };
        let root = validate::instance_root_dir(data_dir, &instance.id)?;
        fs::create_dir_all(root.parent().ok_or("Invalid instance directory")?)
            .map_err(|err| err.to_string())?;
        fs::create_dir(&root).map_err(|err| err.to_string())?;
        let config = instances_edit::InstanceConfigData {
            max_memory_mb: Some(self.ram_mb),
            ..Default::default()
        };
        let result = instances_edit::save_instance_config(data_dir, &instance.id, &config)
            .and_then(|()| db::create_instance(&transaction, &instance))
            .and_then(|()| transaction.commit().map_err(|err| err.to_string()));
        if let Err(error) = result {
            let _ = fs::remove_file(root.join("instance_config.json"));
            let _ = fs::remove_dir(root);
            return Err(error);
        }
        Ok(CreatedInstance {
            selected: select_instance(data_dir, &instance.id).is_ok(),
            id: instance.id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_decimal_gb_and_keeps_exact_mb() {
        assert_eq!(parse_ram_mb("4,5", true, 8192), Some(4608));
        assert_eq!(parse_ram_mb("3500", false, 8192), Some(3500));
        assert_eq!(parse_ram_mb("512.5", false, 8192), None);
        assert_eq!(parse_ram_mb("511", false, 8192), None);
        assert_eq!(parse_ram_mb("9", true, 8192), None);
    }

    fn sample() -> InstanceTemplate {
        InstanceTemplate {
            schema: 1,
            name: "A".into(),
            icon: ICONS[0].into(),
            version: "1.21.4".into(),
            loader: "Fabric".into(),
            ram_mb: 512,
        }
    }

    #[test]
    fn invalid_schema_and_injected_fields_are_rejected_before_preview() {
        let mut value = serde_json::to_value(sample()).unwrap();
        for (key, field) in [
            ("schema", serde_json::json!(2)),
            ("ram_mb", serde_json::json!(511)),
            ("command", serde_json::json!("test")),
            ("version", serde_json::json!("../outside")),
        ] {
            value[key] = field;
            let link = format!(
                "{TEMPLATE_PREFIX}{}",
                URL_SAFE_NO_PAD.encode(value.to_string())
            );
            assert!(InstanceTemplate::from_link(&link).is_err());
            value = serde_json::to_value(sample()).unwrap();
        }
        assert!(
            InstanceTemplate::from_link(&format!("{TEMPLATE_PREFIX}{}", "a".repeat(2049))).is_err()
        );
        assert_eq!(ram_limit(0), 32768);
        assert_eq!(ram_limit(48000), 32768);
        assert_eq!(parse_ram_mb("+512", false, 4096), None);
        for mb in [512, 3500, 4069, 32768] {
            assert_eq!(
                parse_ram_mb(&(mb as f64 / 1024.).to_string(), true, 32768),
                Some(mb)
            );
        }
    }

    #[test]
    fn creation_rolls_back_and_selection_can_be_retried_separately() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let conn = db::init_db(dir).unwrap();
        let instances = dir.join("instances");
        assert!(sample().create(dir, Some("deleted-folder".into())).is_err());
        fs::write(&instances, "existing file").unwrap();
        assert!(sample().create(dir, None).is_err());
        assert_eq!(fs::read_to_string(&instances).unwrap(), "existing file");
        fs::remove_file(&instances).unwrap();
        conn.execute_batch("CREATE TRIGGER fail_create BEFORE INSERT ON instances BEGIN SELECT RAISE(ABORT, 'full'); END;").unwrap();
        assert!(sample().create(dir, None).is_err());
        assert_eq!(fs::read_dir(instances).unwrap().count(), 0);
        assert!(db::load_instances(&conn).unwrap().is_empty());
        conn.execute_batch("DROP TRIGGER fail_create; CREATE TRIGGER fail_selection BEFORE INSERT ON app_kv WHEN NEW.key='launcher_settings_v1' BEGIN SELECT RAISE(ABORT, 'full'); END;").unwrap();
        let created = sample().create(dir, None).unwrap();
        assert!(!created.selected);
        conn.execute_batch("DROP TRIGGER fail_selection;").unwrap();
        select_instance(dir, &created.id).unwrap();
        assert_eq!(db::load_instances(&conn).unwrap().len(), 1);
        assert_eq!(
            customization::load_settings(&conn).active_instance_id,
            created.id
        );
    }

    #[test]
    fn template_persists_only_its_own_ram() {
        let root = std::env::temp_dir().join(format!("omega-template-{}", uuid::Uuid::new_v4()));
        let template = InstanceTemplate {
            schema: 1,
            name: "Test".into(),
            icon: ICONS[0].into(),
            version: "1.21.4".into(),
            loader: "Vanilla".into(),
            ram_mb: 3500,
        };
        let from_link = InstanceTemplate::from_link(&template.link().unwrap()).unwrap();
        from_link
            .validate(&versions::build_fallback_catalog("en"))
            .unwrap();
        assert!(from_link.create(&root, None).unwrap().selected);
        let conn = db::init_db(&root).unwrap();
        let settings = customization::load_settings(&conn);
        let config =
            instances_edit::get_instance_config(&root, &settings.active_instance_id).unwrap();
        assert_eq!(config.max_memory_mb, Some(3500));
        assert_eq!(
            settings.ram_mb,
            customization::LauncherSettings::default().ram_mb
        );
        drop(conn);
        fs::remove_dir_all(root).unwrap();
    }
}
