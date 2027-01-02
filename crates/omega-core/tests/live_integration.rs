//! Live integration tests (`cargo test -p omega-core --test live_integration -- --ignored --nocapture`).
//! Tests real Modrinth/CurseForge APIs, Skins/Ely.by/Microsoft capes, Crown jar injection,
//! Supabase connectivity, Vanilla/Fabric/Forge/NeoForge launch + console stdout + SQLite playtime.

use omega_core::catalog::{
    fetch_catalog_project_details, search_catalog, CatalogSearchParams, CatalogSort, CatalogSource,
    CatalogTab,
};
use omega_core::db;
use omega_core::launch::{kill_minecraft, launch_game, LaunchOptions};
use omega_core::skins::{fetch_minecraft_inside_skins, fetch_skin_bytes};
use omega_core::supabase::{SupabaseClient, SupabaseConfig};
use std::io::BufRead;
use std::path::PathBuf;
use std::time::{Duration, Instant};

fn real_data_dir() -> PathBuf {
    omega_core::util::app_data_dir()
}

#[tokio::test]
#[ignore = "Uses the public Modrinth and CurseForge catalog APIs"]
async fn live_catalog_pages_preserve_order_and_size() {
    use omega_core::catalog::search_catalog_page;

    for source in [CatalogSource::Modrinth, CatalogSource::CurseForge] {
        let mut params = CatalogSearchParams {
            source,
            tab: CatalogTab::Modpacks,
            sort: CatalogSort::Downloads,
            ..Default::default()
        };
        let first = search_catalog_page(&params).await.unwrap();
        assert_eq!(first.items.len(), 10);
        assert!(first.total >= 110);
        params.offset = 10;
        params.limit = 100;
        let next = search_catalog_page(&params).await.unwrap();
        assert_eq!(next.items.len(), 100);
        assert!(first.items.iter().all(|a| next.items.iter().all(|b| a.id != b.id)));
        assert!(next.items.windows(2).all(|pair| pair[0].downloads >= pair[1].downloads));
        println!("{source:?} returned {} results and {} on page two", first.total, next.items.len());
    }
}

#[tokio::test]
#[ignore]
async fn live_catalog_modrinth_curseforge_and_details() {
    let mr = search_catalog(&CatalogSearchParams {
        source: CatalogSource::Modrinth,
        tab: CatalogTab::Mods,
        query: "sodium".to_string(),
        loader: "fabric".to_string(),
        sort: CatalogSort::Popular,
        limit: 5,
        offset: 0,
    })
    .await
    .expect("Modrinth search failed");
    assert!(!mr.is_empty(), "Expected Modrinth search results for sodium");
    println!("[LIVE] Modrinth search count: {}, top: {}", mr.len(), mr[0].title);

    let mr_det = fetch_catalog_project_details(CatalogSource::Modrinth, &mr[0].id, CatalogTab::Mods)
        .await
        .expect("Modrinth details failed");
    assert!(!mr_det.versions.is_empty(), "Expected Modrinth versions");
    println!(
        "[LIVE] Modrinth details '{}': {} versions, first: {}",
        mr_det.title,
        mr_det.versions.len(),
        mr_det.versions[0].version_number
    );

    let cf = search_catalog(&CatalogSearchParams {
        source: CatalogSource::CurseForge,
        tab: CatalogTab::Mods,
        query: "jei".to_string(),
        loader: String::new(),
        sort: CatalogSort::Popular,
        limit: 5,
        offset: 0,
    })
    .await
    .expect("CurseForge search failed");
    assert!(!cf.is_empty(), "Expected CurseForge search results for jei");
    println!("[LIVE] CurseForge search count: {}, top: {} (id={})", cf.len(), cf[0].title, cf[0].id);

    let cf_det =
        fetch_catalog_project_details(CatalogSource::CurseForge, &cf[0].id, CatalogTab::Mods)
            .await
            .expect("CurseForge details failed");
    assert!(!cf_det.versions.is_empty(), "Expected CurseForge versions");
    println!(
        "[LIVE] CurseForge details '{}': {} files, first: {}",
        cf_det.title,
        cf_det.versions.len(),
        cf_det.versions[0].version_number
    );
}

#[tokio::test]
#[ignore]
async fn live_skins_ely_and_microsoft_capes() {
    let skins = fetch_minecraft_inside_skins(Some("dream".to_string()), Some(1))
        .await
        .expect("Minecraft-Inside skins failed");
    assert!(!skins.skins.is_empty(), "Expected online skins");
    let first_skin_url = skins.skins[0].skin_url.clone();
    let png = fetch_skin_bytes(&first_skin_url)
        .await
        .expect("Failed to download skin PNG");
    assert!(png.len() > 100 && &png[0..4] == b"\x89PNG", "Expected valid PNG skin bytes");
    println!("[LIVE] Minecraft-Inside skins: {} results, top='{}' ({} bytes)", skins.skins.len(), skins.skins[0].nickname, png.len());

    let tmp_ely = std::env::temp_dir().join(format!("live_ely_{}.png", std::process::id()));
    let ely_res = omega_core::auth::fetch_ely_skin("Steve", &tmp_ely).await;
    println!("[LIVE] Ely.by skin fetch result for 'Steve': {:?}", ely_res);
    let _ = std::fs::remove_file(&tmp_ely);

    let data_dir = real_data_dir();
    if let Some(acc) = omega_core::auth::get_cached_microsoft_account(&data_dir) {
        println!("[LIVE] Cached MS account: {}", acc.name);
        match omega_core::auth::get_microsoft_capes(&data_dir, None).await {
            Ok(capes) => {
                println!(
                    "[LIVE] Official Microsoft capes ({}): {:?}",
                    capes.len(),
                    capes.iter().map(|c| format!("{}[{}]", c.alias, c.state)).collect::<Vec<_>>()
                );
            }
            Err(e) => println!("[LIVE] MS capes check returned: {e}"),
        }
    } else {
        println!("[LIVE] No ms_auth.json cached — skipped live Mojang capes query.");
    }
}

#[tokio::test]
#[ignore]
async fn live_supabase_and_friends_connectivity() {
    let cfg = SupabaseConfig::load(None).expect("SupabaseConfig::load failed (.env missing?)");
    println!("[LIVE] Loaded Supabase URL: {}", cfg.url);

    let client = reqwest::Client::new();
    let resp = client
        .get(format!("{}/auth/v1/health", cfg.url))
        .header("apikey", &cfg.anon_key)
        .send()
        .await
        .expect("Supabase health request failed");
    println!("[LIVE] Supabase Auth health HTTP status: {}", resp.status());
    assert!(resp.status().is_success(), "Supabase health returned {}", resp.status());

    let data_dir = real_data_dir();
    let saved = db::init_db(&data_dir)
        .ok()
        .and_then(|c| SupabaseClient::load_saved_session(&c));
    if let Some(sess) = saved {
        let sb = SupabaseClient::new(cfg);
        match sb.ensure_valid_session(&sess).await {
            Ok(valid) => {
                let prof = sb.get_profile(&valid).await.ok().flatten();
                let friends = sb.load_friends(&valid).await;
                println!("[LIVE] Supabase active session profile: {:?}, friends ok={}", prof, friends.is_ok());
            }
            Err(e) => println!("[LIVE] Saved Supabase session refresh error: {e}"),
        }
    } else {
        println!("[LIVE] No saved Supabase user session in omega.db (anonymous connectivity verified).");
    }
}

#[tokio::test]
#[ignore]
async fn live_minecraft_vanilla_fabric_forge_neoforge_and_playtime() {
    let real_root = real_data_dir();
    let scratch = std::env::temp_dir().join(format!("omega_live_mc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&scratch);
    std::fs::create_dir_all(scratch.join("versions")).unwrap();

    #[cfg(unix)]
    {
        for sub in ["assets", "libraries", "runtime"] {
            let src = real_root.join(sub);
            if src.exists() {
                let _ = std::os::unix::fs::symlink(&src, scratch.join(sub));
            }
        }
        for ver in ["1.20.1", "1.21.4", "fabric-loader-0.20.1-1.21.4"] {
            let src = real_root.join("versions").join(ver);
            if src.exists() {
                let _ = std::os::unix::fs::symlink(&src, scratch.join("versions").join(ver));
            }
        }
    }

    let conn = db::init_db(&scratch).unwrap();
    let inst = db::DbInstance {
        id: "live_inst".to_string(),
        name: "Live Test".to_string(),
        mc_version: "1.21.4".to_string(),
        loader: "Vanilla".to_string(),
        x: 0.0,
        y: 0.0,
        icon: Some("diamond_sword".to_string()),
        group_name: Some("folder_survival".to_string()),
        play_time_ms: Some(0),
        last_played_at: None,
    };
    db::save_instance(&conn, &inst).unwrap();
    drop(conn);

    // Helper: spawn version briefly, read stdout/stderr lines, verify crown jar & kill + save playtime
    async fn test_spawn(
        scratch: &std::path::Path,
        version: &str,
        label: &str,
    ) -> Result<Vec<String>, String> {
        let mut opts = LaunchOptions::basic(
            version.to_string(),
            "live_inst".to_string(),
            "TestPlayer".to_string(),
            1024,
        );
        opts.inject_crown = true;

        let mut logs = Vec::new();
        let mut game = launch_game(scratch, opts, None).await?;
        let pid = game.pid;
        println!("[LIVE:{label}] Spawned JVM pid={pid}");

        let crown_jar = scratch.join("internal/cosmetics/omega-crown.jar");
        assert!(crown_jar.exists(), "omega-crown.jar must be created in internal/cosmetics");

        let stdout = game.child.stdout.take();
        let stderr = game.child.stderr.take();
        let (tx, rx) = std::sync::mpsc::channel::<String>();

        if let Some(out) = stdout {
            let txc = tx.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
                    let _ = txc.send(format!("[STDOUT] {line}"));
                }
            });
        }
        if let Some(err) = stderr {
            let txc = tx.clone();
            std::thread::spawn(move || {
                for line in std::io::BufReader::new(err).lines().map_while(Result::ok) {
                    let _ = txc.send(format!("[STDERR] {line}"));
                }
            });
        }

        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(7) {
            if let Ok(line) = rx.recv_timeout(Duration::from_millis(250)) {
                println!("[LIVE:{label}] {line}");
                logs.push(line);
                if logs.len() >= 12 {
                    break;
                }
            }
            if let Ok(Some(st)) = game.child.try_wait() {
                println!("[LIVE:{label}] Process exited early with {st}");
                break;
            }
        }

        let _ = kill_minecraft(scratch, "live_inst");
        let _ = game.child.wait();
        let elapsed_ms = start.elapsed().as_millis().max(1) as i64;
        let conn = db::init_db(scratch).map_err(|e| e.to_string())?;
        db::add_instance_play_time(&conn, "live_inst", elapsed_ms, "1700000000")
            .map_err(|e| e.to_string())?;
        Ok(logs)
    }

    // 1. Live Vanilla 1.21.4 Launch
    let vanilla_logs = test_spawn(&scratch, "1.21.4", "Vanilla-1.21.4")
        .await
        .expect("Vanilla launch failed");
    assert!(!vanilla_logs.is_empty(), "Expected live stdout/stderr from Vanilla JVM");

    // 2. Live Fabric 1.21.4 Launch
    let fabric_logs = test_spawn(&scratch, "fabric-loader-0.20.1-1.21.4", "Fabric-1.21.4")
        .await
        .expect("Fabric launch failed");
    assert!(!fabric_logs.is_empty(), "Expected live stdout/stderr from Fabric JVM");

    // Verify SQLite playtime accumulated
    {
        let conn = db::init_db(&scratch).unwrap();
        let loaded = db::load_instances(&conn).unwrap();
        let pt = loaded.iter().find(|i| i.id == "live_inst").and_then(|i| i.play_time_ms).unwrap_or(0);
        println!("[LIVE] Accumulated SQLite play_time_ms: {pt}");
        assert!(pt > 0, "Expected non-zero play_time_ms in SQLite");
    }

    // 3. Test Forge 1.20.1 & NeoForge 1.21.4 installation and live JVM spawn
    let java_17 = omega_core::java::ensure_java("1.20.1", &scratch, None)
        .await
        .unwrap_or_else(|_| "java".to_string());
    let forge_ver = omega_core::installer::install_loader("1.20.1", "Forge", &scratch, &java_17, None)
        .await
        .expect("Forge 1.20.1 install_loader failed");
    println!("[LIVE] Forge 1.20.1 installed version ID: {forge_ver}");
    assert!(
        scratch.join("versions").join(&forge_ver).join(format!("{forge_ver}.json")).exists(),
        "Expected Forge profile JSON to exist on disk"
    );
    let forge_logs = test_spawn(&scratch, &forge_ver, "Forge-1.20.1")
        .await
        .expect("Forge launch failed");
    assert!(!forge_logs.is_empty(), "Expected live stdout/stderr from Forge JVM");

    let java_21 = omega_core::java::ensure_java("1.21.4", &scratch, None)
        .await
        .unwrap_or_else(|_| "java".to_string());
    let neo_ver = omega_core::installer::install_loader("1.21.4", "NeoForge", &scratch, &java_21, None)
        .await
        .expect("NeoForge 1.21.4 install_loader failed");
    println!("[LIVE] NeoForge 1.21.4 installed version ID: {neo_ver}");
    assert!(
        scratch.join("versions").join(&neo_ver).join(format!("{neo_ver}.json")).exists(),
        "Expected NeoForge profile JSON to exist on disk"
    );
    let neo_logs = test_spawn(&scratch, &neo_ver, "NeoForge-1.21.4")
        .await
        .expect("NeoForge launch failed");
    assert!(!neo_logs.is_empty(), "Expected live stdout/stderr from NeoForge JVM");

    let _ = std::fs::remove_dir_all(&scratch);
}
