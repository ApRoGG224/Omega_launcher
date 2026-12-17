use super::*;
use std::io::Write;

fn template() -> InstanceTemplate {
    InstanceTemplate {
        schema: 1,
        name: "Выживание · 26.4".into(),
        loader: "Fabric".into(),
        icon: "diamond_sword".into(),
        version: "26.4".into(),
        ram_mb: 1024,
    }
}

fn release(name: &str, dep: &str) -> Release {
    Release {
        project: format!("mr:{name}"),
        id: "v2".into(),
        filename: format!("{name}.jar"),
        size: 7,
        hash: "a".repeat(128),
        url: String::new(),
        required: if dep.is_empty() {
            BTreeMap::new()
        } else {
            BTreeMap::from([(format!("mr:{dep}"), None)])
        },
        conflicts: BTreeSet::new(),
    }
}

#[test]
fn nine_items_with_a_new_library_then_two_more_releases() {
    let files = [
        "mods/map.jar",
        "mods/iris.jar",
        "mods/caves.jar",
        "mods/bridges.jar",
        "mods/towers.jar",
        "mods/tips.jar.disabled",
        "resourcepacks/forest.zip",
        "resourcepacks/local",
        "shaderpacks/sunset.zip",
    ];
    let sources = files
        .iter()
        .map(|name| Source {
            path: name.to_string(),
            sha512: "b".repeat(128),
            sha1: String::new(),
            size: 1,
            recorded: None,
            missing: false,
        })
        .collect::<Vec<_>>();
    let ids = [
        "map", "iris", "caves", "bridges", "towers", "tips", "forest", "", "sunset",
    ]
    .map(|id| {
        if id.is_empty() {
            Err(Reason::Unsupported)
        } else {
            Ok(format!("mr:{id}"))
        }
    });
    let mut projects = Projects::new();
    for (id, dep) in [
        ("map", "coords"),
        ("coords", ""),
        ("iris", ""),
        ("towers", "caves"),
        ("tips", ""),
        ("forest", ""),
        ("sunset", "iris"),
    ] {
        let mut r = release(id, dep);
        if matches!(id, "forest" | "sunset") {
            r.filename = format!("{id}.zip");
        }
        projects.insert(r.project.clone(), Ok(r));
    }
    projects.insert("mr:caves".into(), Err(Reason::NoVersion));
    projects.insert("mr:bridges".into(), Err(Reason::Loader));
    let rows = resolve(&sources, &ids, projects.clone());
    assert_eq!(rows.len(), 10);
    assert_eq!(rows.iter().filter(|r| r.reason.is_some()).count(), 4);
    assert_eq!(rows[4].reason, Some(Reason::Dependency));
    assert_eq!(rows[5].destination().unwrap(), "mods/tips.jar.disabled");
    projects.insert("mr:caves".into(), Ok(release("caves", "towers")));
    let rows = resolve(&sources, &ids, projects);
    assert_eq!(
        rows.iter()
            .filter(|r| !r.dependency && r.release.is_some())
            .count(),
        7
    );
}

fn fixture() -> (tempfile::TempDir, Plan) {
    let dir = tempfile::tempdir().unwrap();
    let conn = db::init_db(dir.path()).unwrap();
    db::create_instance(
        &conn,
        &db::DbInstance {
            id: "source".into(),
            name: "Выживание".into(),
            mc_version: "26.3".into(),
            loader: "Fabric".into(),
            x: 1.,
            y: 2.,
            icon: None,
            group_name: None,
            play_time_ms: Some(700),
            last_played_at: Some("1".into()),
        },
    )
    .unwrap();
    let mods = dir.path().join("instances/source/minecraft/mods");
    fs::create_dir_all(&mods).unwrap();
    let mut jar = zip::ZipWriter::new(fs::File::create(mods.join("карта.jar.disabled")).unwrap());
    jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    jar.write_all(br#"{"id":"map"}"#).unwrap();
    jar.finish().unwrap();
    let snapshot = scan(dir.path(), "source", &AtomicBool::new(false)).unwrap();
    let mut r = release("map", "");
    r.hash = snapshot[0].sha512.clone();
    r.size = snapshot[0].size;
    let rows = resolve(
        &snapshot,
        &[Ok(r.project.clone())],
        Projects::from([(r.project.clone(), Ok(r))]),
    );
    let plan = Plan {
        choices: Default::default(),
        mode: Mode::New,
        worlds: vec![],
        schema: 1,
        source_id: "source".into(),
        preferences_hash: install::preferences_digest(dir.path(), "source").unwrap(),
        target: template(),
        folder: None,
        platform: "Fabric".into(),
        snapshot,
        rows,
    };
    (dir, plan)
}

#[tokio::test]
async fn commits_independent_files_and_report_without_selecting_or_editing_source() {
    let (dir, plan) = fixture();
    let stop = AtomicBool::new(false);
    let dest = plan.install(dir.path(), &stop).await.unwrap();
    assert_eq!(dest.play_time_ms, Some(0));
    let root = validate::instance_root_dir(dir.path(), &dest.id).unwrap();
    let report = fs::read_to_string(root.join("transfer.json")).unwrap();
    assert!(!report.contains("url"));
    assert!(!report.contains(dir.path().to_str().unwrap()));
    fs::write(root.join("minecraft/mods/map.jar.disabled"), b"changed").unwrap();
    assert_eq!(scan(dir.path(), "source", &stop).unwrap(), plan.snapshot);
    let conn = db::init_db(dir.path()).unwrap();
    assert_eq!(db::list_installed_mods(&conn, &dest.id).unwrap().len(), 1);
    assert_ne!(
        crate::customization::load_settings(&conn).active_instance_id,
        dest.id
    );
}

#[tokio::test]
async fn rollback_on_cancel_checksum_database_failure_or_stale_source() {
    let (dir, mut plan) = fixture();
    let stop = AtomicBool::new(false);
    assert!(plan
        .install(dir.path(), &AtomicBool::new(true))
        .await
        .is_err());
    let hash = std::mem::take(&mut plan.rows[0].release.as_mut().unwrap().hash);
    assert!(plan
        .install(dir.path(), &stop)
        .await
        .unwrap_err()
        .contains("Checksum"));
    plan.rows[0].release.as_mut().unwrap().hash = hash;
    let conn = db::init_db(dir.path()).unwrap();
    conn.execute_batch("CREATE TRIGGER fail BEFORE INSERT ON installed_mods BEGIN SELECT RAISE(ABORT,'test failure'); END;").unwrap();
    assert!(plan
        .install(dir.path(), &stop)
        .await
        .unwrap_err()
        .contains("test failure"));
    fs::write(
        dir.path().join("instances/source/minecraft/mods/extra.jar"),
        b"manual",
    )
    .unwrap();
    assert!(plan
        .install(dir.path(), &stop)
        .await
        .unwrap_err()
        .contains("changed"));
    assert_eq!(db::load_instances(&conn).unwrap().len(), 1);
    assert_eq!(
        fs::read_dir(dir.path().join("instances")).unwrap().count(),
        1
    );
}

#[tokio::test]
async fn history_survives_source_removal_and_recheck_preserves_manual_files() {
    let (dir, plan) = fixture();
    let stop = AtomicBool::new(false);
    let dest = plan.install(dir.path(), &stop).await.unwrap();
    let data = dir.path();
    db::delete_instance(&db::init_db(data).unwrap(), "source").unwrap();
    fs::remove_dir_all(data.join("instances/source")).unwrap();
    let history = Plan::history(data, &dest.id).unwrap();
    assert!(history.install(data, &stop).await.is_err());
    let update = history.recheck(data, &stop).await.unwrap();
    assert_eq!(update.additions(), 0);
    assert_eq!(update.install(data, &stop).await.unwrap().id, dest.id);
    let path = validate::instance_minecraft_dir(data, &dest.id)
        .unwrap()
        .join("mods/map.jar.disabled");
    fs::write(&path, b"my edits").unwrap();
    assert!(history.recheck(data, &stop).await.is_err());
    assert_eq!(fs::read(path).unwrap(), b"my edits");
}

#[tokio::test]
async fn copies_only_safe_preferences_and_rejects_unreadable_configuration() {
    let (dir, mut plan) = fixture();
    let root = dir.path().join("instances/source");
    let path = root.join("instance_config.json");
    fs::write(&path,br#"{"showConsoleOnCrash":true,"windowWidth":1280,"preLaunchCommand":"never","autoconnectServer":"private","javaPath":"private","overrideAccount":"private"}"#).unwrap();
    let stop = AtomicBool::new(false);
    assert!(plan.install(dir.path(), &stop).await.is_err());
    plan.preferences_hash = install::preferences_digest(dir.path(), "source").unwrap();
    let dest = plan.install(dir.path(), &stop).await.unwrap();
    let cfg = crate::instances_edit::get_instance_config(dir.path(), &dest.id).unwrap();
    assert_eq!(cfg.window_width, Some(1280));
    assert_eq!(cfg.show_console_on_crash, Some(true));
    assert!(
        cfg.pre_launch_command.is_none()
            && cfg.java_path.is_none()
            && cfg.autoconnect_server.is_none()
            && cfg.override_account.is_none()
    );
    fs::write(&path, "{").unwrap();
    assert!(install::preferences_digest(dir.path(), "source").is_err());
}

#[cfg(unix)]
#[test]
fn refuses_symlinks_in_the_source() {
    let (dir, _) = fixture();
    std::os::unix::fs::symlink(
        dir.path().join("omega.db"),
        dir.path().join("instances/source/minecraft/mods/link.jar"),
    )
    .unwrap();
    assert!(scan(dir.path(), "source", &AtomicBool::new(false)).is_err());
}

#[test]
fn shared_helper_is_deduplicated_for_large_packs_and_removed_when_deselected() {
    for size in [500, 1000] {
        let mut sources = vec![];
        let mut projects = Projects::from([("mr:common".into(), Ok(release("common", "")))]);
        let mut ids = vec![];
        for i in 0..size {
            let id = format!("mod{i}");
            let file = release(&id, "common");
            sources.push(Source {
                path: format!("mods/{id}.jar"),
                sha1: String::new(),
                sha512: String::new(),
                size: 1,
                recorded: None,
                missing: false,
            });
            ids.push(Ok(file.project.clone()));
            projects.insert(file.project.clone(), Ok(file));
        }
        assert_eq!(resolve(&sources, &ids, projects.clone()).len(), size + 1);
        ids.fill(Err(Reason::Excluded));
        assert_eq!(resolve(&sources, &ids, projects).len(), size);
    }
}

#[tokio::test]
async fn world_archive_is_opt_in_and_stays_outside_playable_saves() {
    let (dir, mut plan) = fixture();
    let stop = AtomicBool::new(false);
    let source = dir
        .path()
        .join("instances/source/minecraft/saves/Мой мир/datapacks");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("local.zip"), b"test").unwrap();
    assert!(plan.worlds().is_empty());
    plan.include_world_archives(dir.path(), &stop).unwrap();
    let dest = plan.install(dir.path(), &stop).await.unwrap();
    let root = validate::instance_root_dir(dir.path(), &dest.id).unwrap();
    assert!(!root.join("minecraft/saves").exists());
    let mut archive =
        zip::ZipArchive::new(fs::File::open(root.join("world-backups/Мой мир.zip")).unwrap())
            .unwrap();
    assert_eq!(archive.by_name("datapacks/local.zip").unwrap().size(), 4);
    fs::write(source.join("local.zip"), b"new").unwrap();
    assert!(plan.install(dir.path(), &stop).await.is_err());
}
