use super::*;
use std::io::Write;

pub(super) fn template() -> InstanceTemplate {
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
        channel: "release".into(),
        version_number: "2.0".into(),
        loaders: vec!["fabric".into()],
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
            folder: false,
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

pub(super) fn fixture() -> (tempfile::TempDir, Plan) {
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
        overrides: Default::default(),
        fingerprints: Default::default(),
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
async fn rejects_fabric_dependency_ranges_before_registering_the_copy() {
    let (dir, mut plan) = fixture();
    let stop = AtomicBool::new(false);
    let mods = dir.path().join("instances/source/minecraft/mods");
    fs::remove_file(mods.join("карта.jar.disabled")).unwrap();
    let jar = |id: &str, manifest: serde_json::Value| {
        let mut archive =
            zip::ZipWriter::new(fs::File::create(mods.join(format!("{id}.jar"))).unwrap());
        archive
            .start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        serde_json::to_writer(&mut archive, &manifest).unwrap();
        archive.finish().unwrap();
    };
    jar(
        "map",
        serde_json::json!({"schemaVersion":1,"id":"map","version":"1.0","depends":{"coords":">=3 <4"}}),
    );
    jar(
        "coords",
        serde_json::json!({"schemaVersion":1,"id":"coords","version":"2.0"}),
    );
    for (attempt, expected) in [(0, false), (1, true)] {
        if attempt == 1 {
            jar(
                "coords",
                serde_json::json!({"schemaVersion":1,"id":"coords","version":"3.2"}),
            );
        }
        plan.snapshot = scan(dir.path(), "source", &stop).unwrap();
        let mut projects = Projects::new();
        let ids: Vec<_> = plan
            .snapshot
            .iter()
            .map(|source| {
                let id = source
                    .path
                    .strip_prefix("mods/")
                    .unwrap()
                    .strip_suffix(".jar")
                    .unwrap();
                let mut file = release(id, "");
                file.hash = source.sha512.clone();
                file.size = source.size;
                let project = file.project.clone();
                projects.insert(project.clone(), Ok(file));
                Ok(project)
            })
            .collect();
        plan.choices.ids = ids;
        plan.choices.projects = projects;
        let coords = plan
            .choices
            .projects
            .get_mut("mr:coords")
            .unwrap()
            .as_mut()
            .unwrap();
        coords.url = "https://cdn.modrinth.com/coords.jar".into();
        plan.overrides
            .insert(0, (coords.project.clone(), coords.id.clone()));
        plan.rebuild();
        let preview = plan.preview_jars(dir.path(), &stop).await;
        assert_eq!(
            db::load_instances(&db::init_db(dir.path()).unwrap())
                .unwrap()
                .len(),
            1
        );
        if expected {
            plan = preview.unwrap();
            assert!(plan.jar_preview_ready());
            let mut edited = plan.clone();
            edited.toggle(0);
            assert!(!edited.jar_preview_ready());
        } else {
            assert!(preview.unwrap_err().contains(">=3 <4"));
            plan.overrides.clear();
            check_library_replacement(&plan, &mods, &stop).await;
        }
        let result = plan.install(dir.path(), &stop).await;
        let conn = db::init_db(dir.path()).unwrap();
        if expected {
            assert_eq!(
                db::list_installed_mods(&conn, &result.unwrap().id)
                    .unwrap()
                    .len(),
                2
            );
        } else {
            let error = result.unwrap_err();
            assert!(
                error.contains("map")
                    && error.contains("coords")
                    && error.contains(">=3 <4")
                    && error.contains("2.0"),
                "{error}"
            );
            assert_eq!(db::load_instances(&conn).unwrap().len(), 1);
            assert_eq!(
                fs::read_dir(dir.path().join("instances")).unwrap().count(),
                1
            );
        }
        assert_eq!(scan(dir.path(), "source", &stop).unwrap(), plan.snapshot);
    }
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
                folder: false,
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

#[tokio::test]
async fn retries_partial_and_corrupt_downloads_without_publishing_unverified_bytes() {
    use std::io::BufRead;
    use std::net::TcpListener;

    for case in ["resume", "changed", "restart", "checksum"] {
        let (dir, plan) = fixture();
        let bytes = fs::read(
            dir.path()
                .join("instances/source/minecraft/mods/карта.jar.disabled"),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let mut r = plan.rows[0].release.clone().unwrap();
        r.url = format!("http://{}/file", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            let len = bytes.len();
            for attempt in 0..2 {
                let (mut socket, _) = listener.accept().unwrap();
                let mut headers = String::new();
                let mut reader = std::io::BufReader::new(&socket);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    headers.push_str(&line.to_ascii_lowercase());
                }
                let full = format!("HTTP/1.1 200 OK\r\nContent-Length: {len}\r\nETag: \"a\"\r\nConnection: close\r\n\r\n");
                if attempt == 0 {
                    write!(socket, "{full}").unwrap();
                    if case == "checksum" {
                        socket.write_all(&vec![0; len]).unwrap();
                    } else {
                        socket.write_all(&bytes[..10]).unwrap();
                    }
                } else {
                    assert_eq!(headers.contains("range: bytes=10-"), case != "checksum");
                    assert_eq!(headers.contains("if-range: \"a\""), case != "checksum");
                    if matches!(case, "resume" | "changed") {
                        let tag = if case == "changed" { "b" } else { "a" };
                        write!(socket,"HTTP/1.1 206 Partial Content\r\nETag: \"{tag}\"\r\nContent-Range: bytes 10-{}/{len}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",len-1,len-10).unwrap();
                        let _ = socket.write_all(&bytes[10..]);
                    } else {
                        write!(socket, "{full}").unwrap();
                        socket.write_all(&bytes).unwrap();
                    }
                }
            }
        });
        let output = dir.path().join("test.jar");
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(4))
            .build()
            .unwrap();
        let result =
            install::write_release(&client, &r, None, &output, &AtomicBool::new(false)).await;
        assert_eq!(result.is_ok(), case != "changed", "{case}: {result:?}");
        assert_eq!(output.is_file(), case != "changed");
        worker.join().unwrap();
    }
}

#[tokio::test]
async fn interrupted_download_reuses_only_verified_unregistered_files() {
    let (dir, mut plan) = fixture();
    let stop = AtomicBool::new(false);
    plan.rows[0].reuse = false;
    plan.rows[0].release.as_mut().unwrap().url = "invalid".into();
    let stage = tempfile::Builder::new()
        .prefix("inst_transfer_")
        .rand_bytes(24)
        .tempdir_in(dir.path().join("instances"))
        .unwrap()
        .keep();
    let lock = recovery::Pending::begin(dir.path(), &stage, &plan, &stop).unwrap();
    assert!(plan
        .install(dir.path(), &stop)
        .await
        .unwrap_err()
        .contains("running"));
    let relative = plan.rows[0].destination().unwrap();
    let saved = stage.join("minecraft").join(&relative);
    fs::create_dir_all(saved.parent().unwrap()).unwrap();
    fs::copy(
        dir.path()
            .join("instances/source/minecraft/mods/карта.jar.disabled"),
        &saved,
    )
    .unwrap();
    let manual = stage.join("notes.txt");
    fs::write(&manual, b"manual").unwrap();
    drop(lock);
    let instance = plan.install(dir.path(), &stop).await.unwrap();
    assert!(validate::instance_minecraft_dir(dir.path(), &instance.id)
        .unwrap()
        .join(relative)
        .is_file());
    assert!(!saved.exists());
    assert_eq!(fs::read(manual).unwrap(), b"manual");
    let conn = db::init_db(dir.path()).unwrap();
    assert_eq!(db::load_instances(&conn).unwrap().len(), 2);
    assert_eq!(
        db::list_installed_mods(&conn, &instance.id).unwrap().len(),
        1
    );
}

#[tokio::test]
async fn unsafe_archive_paths_fail_even_when_the_checksum_is_correct() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source.jar");
    let mut zip = zip::ZipWriter::new(fs::File::create(&source).unwrap());
    zip.start_file("../unexpected", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"data").unwrap();
    zip.finish().unwrap();
    let mut r = release("unsafe", "");
    let stop = AtomicBool::new(false);
    (r.hash, _, r.size) = hash_file(&source, &stop).unwrap();
    let dest = dir.path().join("new.jar");
    assert!(
        install::write_release(&catalog::client().unwrap(), &r, Some(&source), &dest, &stop)
            .await
            .unwrap_err()
            .contains("Unsafe archive")
    );
    assert!(!dest.exists());
}

#[tokio::test]
async fn interrupted_partial_uses_if_range_then_verifies_all_bytes() {
    use std::{io::BufRead, net::TcpListener};
    let (dir, mut plan) = fixture();
    let stop = AtomicBool::new(false);
    let bytes = fs::read(
        dir.path()
            .join("instances/source/minecraft/mods/карта.jar.disabled"),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    plan.rows[0].reuse = false;
    let r = plan.rows[0].release.as_mut().unwrap();
    r.url = format!("http://{}/download", listener.local_addr().unwrap());
    let stage = tempfile::Builder::new()
        .prefix("inst_transfer_")
        .rand_bytes(24)
        .tempdir_in(dir.path().join("instances"))
        .unwrap()
        .keep();
    let lock = recovery::Pending::begin(dir.path(), &stage, &plan, &stop).unwrap();
    let path = stage
        .join("minecraft")
        .join(plan.rows[0].destination().unwrap());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let (part, tag) = recovery::checkpoint(&path, plan.rows[0].release.as_ref().unwrap());
    fs::write(&part, &bytes[..10]).unwrap();
    fs::write(&tag, b"\"stable\"").unwrap();
    drop(lock);
    let drafts = pending_transfers(dir.path()).unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].source, "source");
    let original = bytes.clone();
    let worker = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let headers = std::io::BufReader::new(&socket)
            .lines()
            .map(|line| line.unwrap().to_lowercase())
            .take_while(|line| !line.is_empty())
            .collect::<Vec<_>>();
        assert!(headers.iter().any(|h| h == "range: bytes=10-"));
        assert!(headers.iter().any(|h| h == "if-range: \"stable\""));
        write!(socket, "HTTP/1.1 206 Partial Content\r\nETag: \"stable\"\r\nContent-Range: bytes 10-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len()-1,bytes.len(),bytes.len()-10).unwrap();
        socket.write_all(&bytes[10..]).unwrap();
    });
    let dest = plan.install(dir.path(), &stop).await.unwrap();
    worker.join().unwrap();
    assert_eq!(
        fs::read(
            validate::instance_minecraft_dir(dir.path(), &dest.id)
                .unwrap()
                .join(plan.rows[0].destination().unwrap())
        )
        .unwrap(),
        original
    );
    assert!(!part.exists() && !tag.exists());
    assert!(pending_transfers(dir.path()).unwrap().is_empty());
    assert!(discard_pending(dir.path(), &dest.id).is_err());
}

#[test]
fn abandoning_a_draft_leaves_unrecognized_files_and_other_instances_alone() {
    let (dir, plan) = fixture();
    let stage = tempfile::Builder::new()
        .prefix("inst_transfer_")
        .rand_bytes(24)
        .tempdir_in(dir.path().join("instances"))
        .unwrap()
        .keep();
    drop(recovery::Pending::begin(dir.path(), &stage, &plan, &AtomicBool::new(false)).unwrap());
    let note = stage.join("manual.txt");
    fs::write(&note, b"abc").unwrap();
    let id = &pending_transfers(dir.path()).unwrap()[0].id;
    assert!(discard_pending(dir.path(), "../source").is_err());
    discard_pending(dir.path(), id).unwrap();
    assert!(pending_transfers(dir.path()).unwrap().is_empty());
    assert_eq!(fs::read(&note).unwrap(), b"abc");
}

async fn check_library_replacement(plan: &Plan, mods: &Path, stop: &AtomicBool) {
    use std::io::BufRead;
    let temp = tempfile::tempdir().unwrap();
    let folder = temp.path().join("mods");
    fs::create_dir(&folder).unwrap();
    for name in ["map.jar", "coords.jar"] {
        fs::copy(mods.join(name), folder.join(name)).unwrap();
    }
    fn archive(manifest: serde_json::Value) -> Vec<u8> {
        let mut jar = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
            .unwrap();
        serde_json::to_writer(&mut jar, &manifest).unwrap();
        jar.finish().unwrap().into_inner()
    }
    let mut plan = plan.clone();
    let mut zoom = release("zoom", "");
    zoom.url = "https://cdn.modrinth.com/zoom.jar".into();
    plan.snapshot.push(Source {
        path: "mods/zoom.jar".into(),
        ..plan.snapshot[0].clone()
    });
    plan.choices.ids.push(Ok(zoom.project.clone()));
    plan.choices.projects.insert(zoom.project.clone(), Ok(zoom));
    plan.rebuild();
    fs::write(
        folder.join("map.jar"),
        archive(serde_json::json!({
            "schemaVersion":1,"id":"map","version":"1.0","depends":{"coords":">=3 <4","zoom":">=3"}
        })),
    )
    .unwrap();
    fs::write(
        folder.join("zoom.jar"),
        archive(serde_json::json!({
            "schemaVersion":1,"id":"zoom","version":"1.0"
        })),
    )
    .unwrap();
    let paths = ["coords.jar", "map.jar", "zoom.jar"].map(|name| folder.join(name));
    let issue = manifests::conflict(&plan.target, &plan.platform, paths.iter().cloned(), stop)
        .unwrap()
        .unwrap();
    assert!(!issue.accepts("4.0"));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut options = BTreeMap::new();
    let mut responses = Vec::new();
    for (index, id) in [(0, "coords"), (2, "zoom")] {
        let mut candidate = plan.rows[index].release.clone().unwrap();
        candidate.id = "v3".into();
        candidate.version_number = "3.2".into();
        candidate.filename = format!("{id}-3.jar");
        let bytes = archive(serde_json::json!({"schemaVersion":1,"id":id,"version":"3.2"}));
        candidate.hash = hex::encode(Sha512::digest(&bytes));
        candidate.size = bytes.len() as u64;
        candidate.url = format!("http://{}/{id}", listener.local_addr().unwrap());
        responses.push(bytes);
        options.insert(candidate.project.clone(), vec![candidate]);
    }
    let worker = std::thread::spawn(move || {
        for bytes in responses {
            let (mut socket, _) = listener.accept().unwrap();
            for line in std::io::BufReader::new(&socket).lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            write!(
                socket,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n",
                bytes.len()
            )
            .unwrap();
            socket.write_all(&bytes).unwrap();
        }
    });
    let mut search = install::LibrarySearch {
        client: &reqwest::Client::new(),
        root: temp.path(),
        stop,
        remaining: 32,
        options,
    };
    let updated = search
        .solve(&plan, &paths, &mut BTreeSet::new())
        .await
        .unwrap();
    worker.join().unwrap();
    for (index, id) in [(0, "coords"), (2, "zoom")] {
        assert_eq!(updated.rows[index].release.as_ref().unwrap().id, "v3");
        assert!(folder.join(format!("{id}-3.jar")).exists());
        assert!(!folder.join(format!("{id}.jar")).exists());
    }
    assert!(mods.join("coords.jar").exists());
}

#[test]
fn restores_only_selected_packs_in_source_order_and_checks_shader_engine() {
    let source = tempfile::tempdir().unwrap();
    let game = tempfile::tempdir().unwrap();
    let src = source.path();
    let dest = game.path();
    fs::write(
        src.join("options.txt"),
        "lang:uk_ua\nresourcePacks:[\"vanilla\",\"file/b.zip\",\"file/gone.zip\",\"file/a.zip\"]\n",
    )
    .unwrap();
    fs::create_dir(src.join("config")).unwrap();
    fs::write(
        src.join("config/iris.properties"),
        "enableShaders=true\nshaderPack=sky.zip\nunrelated=1\n",
    )
    .unwrap();
    let make = |path: &str, name: &str| {
        let mut file = release(name, "");
        file.filename = name.into();
        file.loaders = vec!["iris".into()];
        Row {
            path: path.into(),
            release: Some(file),
            reason: None,
            reuse: false,
            dependency: false,
            detail: String::new(),
        }
    };
    let mut rows = vec![
        make("resourcepacks/a.zip", "a-2.zip"),
        make("resourcepacks/b.zip", "b-2.zip"),
        make("shaderpacks/sky.zip", "sky-2.zip"),
    ];
    packs::restore(src, dest, "Fabric", &rows).unwrap();
    assert_eq!(
        fs::read_to_string(dest.join("options.txt")).unwrap(),
        "resourcePacks:[\"vanilla\",\"file/b-2.zip\",\"file/a-2.zip\"]\n"
    );
    assert!(!dest.join("config").exists());
    fs::create_dir(dest.join("mods")).unwrap();
    let mut jar = zip::ZipWriter::new(fs::File::create(dest.join("mods/engine.jar")).unwrap());
    jar.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default())
        .unwrap();
    jar.write_all(br#"{"schemaVersion":1,"id":"iris","version":"1.8"}"#)
        .unwrap();
    jar.finish().unwrap();
    rows.push(make("mods/engine.jar", "engine.jar"));
    packs::restore(src, dest, "Fabric", &rows).unwrap();
    assert_eq!(
        fs::read_to_string(dest.join("config/iris.properties")).unwrap(),
        "enableShaders=true\nshaderPack=sky-2.zip\n"
    );
}

#[tokio::test]
async fn transfers_local_resource_folders_and_zips_only_with_matching_metadata() {
    fn archive(path: &Path, name: &str, doc: &str) {
        let mut out = zip::ZipWriter::new(fs::File::create(path).unwrap());
        out.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        out.write_all(doc.as_bytes()).unwrap();
        out.finish().unwrap();
    }
    let (dir, mut plan) = fixture();
    let data = dir.path();
    let stop = AtomicBool::new(false);
    let version = &plan.target.version;
    let jar = data.join("versions").join(version);
    fs::create_dir_all(&jar).unwrap();
    archive(
        &jar.join(format!("{version}.jar")),
        "version.json",
        &serde_json::json!({"id":version,"pack_version":{"resource":46}}).to_string(),
    );
    let game = data.join("instances/source/minecraft");
    let packs_dir = game.join("resourcepacks");
    fs::create_dir_all(packs_dir.join("Лес/assets")).unwrap();
    fs::write(packs_dir.join("Лес/assets/demo"), b"green").unwrap();
    fs::write(
        packs_dir.join("Лес/pack.mcmeta"),
        r#"{"pack":{"pack_format":42,"supported_formats":[42,46]}}"#,
    )
    .unwrap();
    archive(
        &packs_dir.join("clouds.zip"),
        "pack.mcmeta",
        r#"{"pack":{"pack_format":46}}"#,
    );
    archive(
        &packs_dir.join("old.zip"),
        "pack.mcmeta",
        r#"{"pack":{"pack_format":15}}"#,
    );
    fs::write(
        game.join("options.txt"),
        r#"resourcePacks:["file/Лес","file/old.zip","file/clouds.zip"]"#,
    )
    .unwrap();
    plan.preferences_hash = install::preferences_digest(data, "source").unwrap();
    plan.snapshot = scan(data, "source", &stop).unwrap();
    let mut ids = vec![Err(Reason::Unknown); plan.snapshot.len()];
    let mut projects = Projects::new();
    packs::local_packs(
        data,
        &game,
        &plan.target,
        &plan.snapshot,
        &mut ids,
        &mut projects,
    );
    assert_eq!(projects.len(), 2);
    plan.rows = resolve(&plan.snapshot, &ids, projects);
    let copy = plan.install(data, &stop).await.unwrap();
    let copy = validate::instance_minecraft_dir(data, &copy.id).unwrap();
    assert!(!copy.join("resourcepacks/old.zip").exists());
    assert!(copy.join("resourcepacks/clouds.zip").is_file());
    assert_eq!(
        fs::read_to_string(copy.join("options.txt")).unwrap().trim(),
        r#"resourcePacks:["file/Лес","file/clouds.zip"]"#
    );
    fs::write(packs_dir.join("Лес/assets/demo"), b"blue").unwrap();
    assert_eq!(
        fs::read(copy.join("resourcepacks/Лес/assets/demo")).unwrap(),
        b"green"
    );
    assert!(plan.install(data, &stop).await.is_err());
}

#[test]
fn recheck_recognizes_only_unique_matching_manual_downloads() {
    let mut file = release("map", "");
    file.url = "https://cdn.modrinth.com/map.jar".into();
    let source = Source {
        path: "mods/renamed.jar".into(),
        sha512: file.hash.clone(),
        sha1: String::new(),
        size: file.size,
        recorded: None,
        missing: false,
        folder: false,
    };
    let row = Row {
        path: "mods/map.jar".into(),
        release: Some(file),
        reason: None,
        dependency: false,
        detail: String::new(),
        reuse: false,
    };
    for other in ["mods/renamed.jar.disabled", "resourcepacks/renamed.zip"] {
        let mut wrong = source.clone();
        wrong.path = other.into();
        assert!(history::reconcile(&[wrong], &mut [row.clone()]).is_err());
    }
    let mut wrong = source.clone();
    wrong.sha512 = "b".repeat(128);
    assert!(history::reconcile(&[wrong], &mut [row.clone()]).is_err());
    let mut duplicate = source.clone();
    duplicate.path = "mods/other.jar".into();
    assert!(history::reconcile(&[source.clone(), duplicate], &mut [row.clone()]).is_err());
    let mut rows = [row];
    assert!(history::reconcile(std::slice::from_ref(&source), &mut rows).unwrap());
    assert_eq!(rows[0].detail, "manual");
    assert_eq!(rows[0].destination(), Some(source.path.clone()));
    assert!(rows[0].release.as_ref().unwrap().url.is_empty());
    assert!(!history::reconcile(&[source], &mut rows).unwrap());
}

#[tokio::test]
async fn undo_update_preserves_edits_and_recovers_from_database_failure() {
    let (dir, plan) = fixture();
    let stop = AtomicBool::new(false);
    let data = dir.path();
    let id = plan.install(data, &stop).await.unwrap().id;
    let conn = db::init_db(data).unwrap();
    let game = validate::instance_minecraft_dir(data, &id).unwrap();
    let added = "mods/extra.jar.disabled";
    let path = game.join(added);
    let mut update = Plan::history(data, &id).unwrap();
    history::remember_update(&conn, &id, vec![added.into()]).unwrap();
    fs::write(&path, b"updated").unwrap();
    let mut file = release("extra", "");
    file.hash = hash_file(&path, &stop).unwrap().0;
    db::record_installed_mod(
        &conn,
        &db::DbModRecord {
            instance_id: id.clone(),
            mod_id: "extra".into(),
            version: Some(file.id.clone()),
            filename: file.filename.clone(),
        },
    )
    .unwrap();
    update.rows.push(Row {
        path: added.into(),
        release: Some(file),
        reason: None,
        dependency: true,
        detail: String::new(),
        reuse: false,
    });
    update.save_history(&conn, &id).unwrap();
    let report = Plan::history(data, &id).unwrap();
    assert_eq!(report.undo_files(), &[added]);
    fs::write(&path, b"changed").unwrap();
    assert!(report
        .undo_update(data, &stop)
        .unwrap_err()
        .contains("changed"));
    assert_eq!(fs::read(&path).unwrap(), b"changed");
    fs::write(&path, b"updated").unwrap();
    conn.execute_batch("CREATE TRIGGER reject_undo BEFORE DELETE ON app_kv BEGIN SELECT RAISE(ABORT,'blocked'); END;").unwrap();
    assert!(report
        .undo_update(data, &stop)
        .unwrap_err()
        .contains("blocked"));
    assert_eq!(fs::read(&path).unwrap(), b"updated");
    assert_eq!(db::list_installed_mods(&conn, &id).unwrap().len(), 2);
    conn.execute_batch("DROP TRIGGER reject_undo;").unwrap();
    let manual = game.join("mods/custom.jar");
    fs::write(&manual, b"keep").unwrap();
    report.undo_update(data, &stop).unwrap();
    assert!(!path.exists());
    assert_eq!(fs::read(manual).unwrap(), b"keep");
    assert_eq!(db::list_installed_mods(&conn, &id).unwrap().len(), 1);
    assert!(Plan::history(data, &id).unwrap().undo_files().is_empty());
    assert!(report.undo_update(data, &stop).is_err());
}
