//! A share contains catalog identities, never download addresses or local paths.
use super::*;
use crate::{
    cache, customization,
    instance_creation::{self, CreatedInstance, ICONS},
    instances_edit,
    supabase::SupabaseClient,
    versions::VersionCatalog,
};
use futures_util::{stream, StreamExt, TryStreamExt};
use serde_json::json;
use uuid::Uuid;

pub const PREFIX: &str = "omega://share/";
const MAX_FILES: usize = 1500;

pub fn link_id(link: &str) -> Result<String> {
    let raw = link
        .trim()
        .strip_prefix(PREFIX)
        .ok_or("Invalid share link")?;
    let id = Uuid::parse_str(raw).map_err(|_| "Invalid share ID")?;
    if id.to_string() != raw || id.is_nil() {
        return Err("Invalid share ID".into());
    }
    Ok(raw.into())
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Item {
    kind: String,
    project: String,
    version: String,
    hash: String,
    size: u64,
    disabled: bool,
}

impl Item {
    fn valid(&self) -> bool {
        let Some((provider, id)) = self.project.split_once(':') else {
            return false;
        };
        matches!(self.kind.as_str(), "mods" | "resourcepacks" | "shaderpacks")
            && catalog::valid_id(id)
            && catalog::valid_id(&self.version)
            && (1..=2 * 1024 * 1024 * 1024).contains(&self.size)
            && self.hash.bytes().all(|b| b.is_ascii_hexdigit())
            && match provider {
                "mr" => self.hash.len() == 128,
                "cf" => {
                    self.hash.len() == 40
                        && id.parse::<u64>().is_ok()
                        && self.version.parse::<u64>().is_ok()
                }
                _ => false,
            }
    }

    fn matches(&self, r: &Release) -> bool {
        self.project == r.project
            && self.version == r.id
            && self.size == r.size
            && self.hash == r.hash
    }
}

#[derive(Serialize, Deserialize, PartialEq, Eq, Debug, Clone)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u8,
    template: InstanceTemplate,
    files: Vec<Item>,
    omitted: usize,
}

impl Manifest {
    fn validate(&self, catalog: &VersionCatalog) -> Result<()> {
        self.template.validate(catalog)?;
        let mut ids = BTreeSet::new();
        if self.schema != 1
            || self.files.len() > MAX_FILES
            || self.omitted > 100000
            || self
                .files
                .iter()
                .any(|item| !item.valid() || !ids.insert(&item.project))
        {
            return Err("Invalid pack manifest".into());
        }
        Ok(())
    }
}

#[derive(Deserialize, Debug, Clone)]
pub struct ActiveLink {
    pub id: String,
    pub name: String,
    pub expires_at: String,
}

pub async fn mine(client: &SupabaseClient, token: &str) -> Result<Vec<ActiveLink>> {
    let links: Vec<ActiveLink> = serde_json::from_value(
        client
            .call_pack_rpc("my_packs", json!({}), Some(token))
            .await?,
    )
    .map_err(err)?;
    for link in &links {
        link_id(&format!("{PREFIX}{}", link.id))?;
    }
    Ok(links)
}

pub async fn revoke(client: &SupabaseClient, token: &str, link: &str) -> Result<()> {
    let id = link_id(link)?;
    if client
        .call_pack_rpc("revoke_pack", json!({"link_id": id}), Some(token))
        .await?
        != true
    {
        return Err("Link was not found".into());
    }
    Ok(())
}

pub struct Draft {
    manifest: Manifest,
    pub included: Vec<String>,
    pub skipped: Vec<String>,
}

impl Draft {
    pub fn name(&self) -> &str {
        &self.manifest.template.name
    }

    pub async fn prepare(
        data: &Path,
        id: &str,
        catalog: &VersionCatalog,
        stop: &AtomicBool,
    ) -> Result<Self> {
        let (target, snapshot) = {
            let conn = db::init_db(data)?;
            let instance = db::load_instances(&conn)?
                .into_iter()
                .find(|item| item.id == id)
                .ok_or("Unknown instance")?;
            let ram_mb = instances_edit::get_instance_config(data, id)?
                .max_memory_mb
                .unwrap_or_else(|| customization::load_settings(&conn).ram_mb)
                .clamp(512, 32768);
            let target = InstanceTemplate {
                schema: 1,
                name: instance.name,
                version: instance.mc_version,
                icon: instance
                    .icon
                    .filter(|s| ICONS.contains(&s.as_str()))
                    .unwrap_or_else(|| ICONS[0].into()),
                loader: instance.loader,
                ram_mb,
            };
            target.validate(catalog)?;
            (target, scan(data, id, stop)?)
        };
        if snapshot.len() > MAX_FILES {
            return Err("Share limit · 1500 files".into());
        }
        let client = catalog::client()?;
        let root = validate::instance_minecraft_dir(data, id)?;
        let mut prints = fingerprint::Fingerprints {
            root: Some(&root),
            ..Default::default()
        };
        let (ids, projects) =
            catalog::search(&client, &snapshot, &target, stop, &[], &mut prints).await?;
        let mut files = vec![];
        let mut included = vec![];
        let mut skipped = vec![];
        for (src, row) in snapshot.iter().zip(resolve(&snapshot, &ids, projects)) {
            if let Some(release) = row.release.filter(|r| src.matches(r)) {
                included.push(format!(
                    "{} · {} · {}",
                    src.path, release.project, release.id
                ));
                files.push(Item {
                    kind: src.kind().into(),
                    project: release.project,
                    version: release.id,
                    hash: release.hash,
                    size: release.size,
                    disabled: src.disabled(),
                });
            } else {
                skipped.push(src.path.clone());
            }
        }
        let manifest = Manifest {
            schema: 1,
            template: target,
            files,
            omitted: skipped.len(),
        };
        manifest.validate(catalog)?;
        Ok(Self {
            manifest,
            included,
            skipped,
        })
    }

    pub async fn publish(&self, client: &SupabaseClient, token: &str, days: u32) -> Result<String> {
        if !matches!(days, 1 | 7 | 30) {
            return Err("Invalid expiration".into());
        }
        let id = client
            .call_pack_rpc(
                "publish_pack",
                json!({"payload": &self.manifest, "days": days}),
                Some(token),
            )
            .await?;
        let link = format!("{PREFIX}{}", id.as_str().ok_or("Invalid link")?);
        link_id(&link)?;
        Ok(link)
    }
}

pub struct Preview {
    manifest: Manifest,
    link: String,
    rows: Vec<Row>,
    pub template: InstanceTemplate,
}

async fn read(client: &SupabaseClient, link: &str) -> Result<Manifest> {
    let value = client
        .call_pack_rpc("read_pack", json!({"link_id":link_id(link)?}), None)
        .await?;
    if value.is_null() {
        return Err("Invalid, expired or revoked link".into());
    }
    serde_json::from_value(value).map_err(|_| "Invalid pack manifest".into())
}

impl Preview {
    pub fn omitted(&self) -> usize {
        self.manifest.omitted
    }
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    pub async fn inspect(
        client: &SupabaseClient,
        link: &str,
        catalog: &VersionCatalog,
        stop: &AtomicBool,
    ) -> Result<Self> {
        let manifest = read(client, link).await?;
        manifest.validate(catalog)?;
        let mut template = manifest.template.clone();
        template.ram_mb = template.ram_mb.min(instance_creation::ram_limit(
            cache::get_system_memory_info().total_ram_mb,
        ));
        let lookup = catalog::client()?;
        let answers = stream::iter(&manifest.files)
            .map(|item| {
                let lookup = &lookup;
                let target = &template;
                async move {
                    check(stop)?;
                    let release = catalog::exact_release(
                        lookup,
                        &item.project,
                        &item.version,
                        &item.kind,
                        target,
                    )
                    .await
                    .and_then(|r| {
                        if item.matches(&r) {
                            Ok(r)
                        } else {
                            Err(Reason::Conflict)
                        }
                    });
                    Ok::<_, String>((item.project.clone(), release))
                }
            })
            .buffered(3)
            .try_collect::<Projects>()
            .await?;
        let rows = checked_rows(&manifest, answers);
        Ok(Self {
            manifest,
            rows,
            link: link.into(),
            template,
        })
    }

    pub async fn install(
        &self,
        client: &SupabaseClient,
        data: &Path,
        link: &str,
        stop: &AtomicBool,
    ) -> Result<CreatedInstance> {
        if self.link != link || self.manifest != read(client, link).await? {
            return Err("Share changed. Review again.".into());
        }
        self.install_checked(data, stop).await
    }

    async fn install_checked(&self, data: &Path, stop: &AtomicBool) -> Result<CreatedInstance> {
        check(stop)?;
        let instances = data.join("instances");
        fs::create_dir_all(&instances).map_err(err)?;
        directory(&instances)?;
        let stage = tempfile::Builder::new()
            .prefix("inst_share_")
            .rand_bytes(24)
            .tempdir_in(&instances)
            .map_err(err)?;
        let id = stage
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        let game = stage.path().join("minecraft");
        fs::create_dir(&game).map_err(err)?;
        let lookup = catalog::client()?;
        let mut jobs = vec![];
        let mut records = vec![];
        for row in &self.rows {
            let Some(r) = &row.release else { continue };
            let dest = game.join(row.destination().ok_or("Invalid destination")?);
            fs::create_dir_all(dest.parent().unwrap()).map_err(err)?;
            jobs.push((r, dest));
            records.push(db::DbModRecord {
                instance_id: id.clone(),
                mod_id: r.project.split_once(':').unwrap().1.into(),
                version: Some(r.id.clone()),
                filename: r.filename.clone(),
            });
        }
        stream::iter(jobs)
            .map(|(r, dest)| {
                let lookup = &lookup;
                async move { install::write_release(lookup, r, None, &dest, stop).await }
            })
            .buffer_unordered(3)
            .try_collect::<Vec<_>>()
            .await?;
        let target = &self.template;
        instances_edit::save_instance_config(
            data,
            &id,
            &instances_edit::InstanceConfigData {
                max_memory_mb: Some(target.ram_mb),
                ..Default::default()
            },
        )?;
        let mut conn = db::init_db(data)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(err)?;
        if db::load_instances(&tx)?.iter().any(|inst| inst.id == id) {
            return Err("Instance ID already exists".into());
        }
        db::create_instance(
            &tx,
            &db::DbInstance {
                id: id.clone(),
                name: target.name.clone(),
                mc_version: target.version.clone(),
                loader: target.loader.clone(),
                icon: Some(target.icon.clone()),
                x: 0.,
                y: 0.,
                group_name: None,
                play_time_ms: Some(0),
                last_played_at: None,
            },
        )?;
        for record in records {
            db::record_installed_mod(&tx, &record)?;
        }
        check(stop)?;
        tx.commit().map_err(err)?;
        let _ = stage.keep();
        Ok(CreatedInstance {
            selected: instance_creation::select_instance(data, &id).is_ok(),
            id,
        })
    }
}

fn checked_rows(manifest: &Manifest, releases: Projects) -> Vec<Row> {
    let mut sources = vec![];
    let mut ids = vec![];
    for item in &manifest.files {
        let label = format!("{} · {}", item.project, item.version);
        let name = releases
            .get(&item.project)
            .and_then(|v| v.as_ref().ok())
            .map_or(label.as_str(), |r| &r.filename);
        let suffix = if item.disabled { ".disabled" } else { "" };
        sources.push(Source {
            path: format!("{}/{name}{suffix}", item.kind),
            size: item.size,
            sha512: String::new(),
            sha1: String::new(),
            recorded: None,
            missing: false,
            folder: false,
        });
        ids.push(Ok(item.project.clone()));
    }
    resolve(&sources, &ids, releases)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manifest() -> Manifest {
        Manifest {
            schema: 1,
            template: InstanceTemplate {
                schema: 1,
                name: "S".into(),
                icon: "tnt".into(),
                loader: "Fabric".into(),
                version: "1.21.4".into(),
                ram_mb: 512,
            },
            files: vec![Item {
                kind: "mods".into(),
                project: "mr:id".into(),
                version: "version".into(),
                hash: "0".repeat(128),
                size: 128,
                disabled: false,
            }],
            omitted: 2,
        }
    }

    #[test]
    fn link_is_an_id_and_manifest_cannot_specify_paths_or_urls() {
        assert!(link_id(&format!("{PREFIX}{}", Uuid::new_v4())).is_ok());
        for link in [
            "../../",
            "",
            "https://example.org",
            "3fa85f64-5717-4562-b3fc-2c963f66afa6?key=1",
        ] {
            assert!(link_id(&format!("{PREFIX}{link}")).is_err());
        }
        let catalog = crate::versions::build_fallback_catalog("en");
        let mut doc = manifest();
        doc.validate(&catalog).unwrap();
        for field in ["url", "filename", "path", "args", "token"] {
            let mut value = serde_json::to_value(&doc).unwrap();
            value["files"][0][field] = json!("x");
            assert!(serde_json::from_value::<Manifest>(value).is_err());
        }
        doc.files[0].kind = "../mods".into();
        assert!(doc.validate(&catalog).is_err());
        doc.files[0].kind = "mods".into();
        doc.files.push(doc.files[0].clone());
        assert!(doc.validate(&catalog).is_err());
    }

    #[tokio::test]
    async fn an_unavailable_id_cannot_select_a_different_file() {
        let temp = tempfile::tempdir().unwrap();
        let manifest = manifest();
        let rows = checked_rows(
            &manifest,
            BTreeMap::from([("mr:id".into(), Err(Reason::NoVersion))]),
        );
        assert_eq!(rows[0].reason, Some(Reason::NoVersion));
        let preview = Preview {
            template: manifest.template.clone(),
            manifest,
            link: String::new(),
            rows,
        };
        let stop = AtomicBool::new(true);
        assert!(preview.install_checked(temp.path(), &stop).await.is_err());
        assert!(!temp.path().join("instances").exists());
        stop.store(false, Ordering::Release);
        let instance = preview.install_checked(temp.path(), &stop).await.unwrap();
        assert!(instance.selected);
        assert_eq!(
            instances_edit::get_instance_config(temp.path(), &instance.id)
                .unwrap()
                .max_memory_mb,
            Some(512)
        );
        assert_eq!(
            db::list_installed_mods(&db::init_db(temp.path()).unwrap(), &instance.id)
                .unwrap()
                .len(),
            0
        );
    }
}
