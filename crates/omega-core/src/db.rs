use std::path::Path;
use base64::Engine as _;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbInstance {
    pub id: String,
    pub name: String,
    pub mc_version: String,
    pub loader: String,
    pub x: f64,
    pub y: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub group_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub play_time_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_played_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbInstanceFolder {
    pub id: String,
    pub name: String,
    pub icon: String,
}

const INSTANCE_FOLDERS_KEY: &str = "instance_folders_v1";

pub fn load_instance_folders(conn: &Connection) -> Result<Option<Vec<DbInstanceFolder>>, String> {
    kv_get(conn, INSTANCE_FOLDERS_KEY)?
        .map(|json| serde_json::from_str(&json).map_err(|err| err.to_string()))
        .transpose()
}

pub fn save_instance_folders(
    conn: &Connection,
    folders: &[DbInstanceFolder],
) -> Result<(), String> {
    let json = serde_json::to_string(folders).map_err(|err| err.to_string())?;
    kv_set(conn, INSTANCE_FOLDERS_KEY, &json)
}

pub fn delete_instance_folder(conn: &mut Connection, id: &str) -> Result<(), String> {
    let transaction = conn.transaction().map_err(|err| err.to_string())?;
    let mut folders = load_instance_folders(&transaction)?.unwrap_or_default();
    folders.retain(|folder| folder.id != id);
    save_instance_folders(&transaction, &folders)?;
    transaction
        .execute(
            "UPDATE instances SET group_name = NULL WHERE group_name = ?1",
            [id],
        )
        .map_err(|err| err.to_string())?;
    transaction.commit().map_err(|err| err.to_string())
}

pub fn set_instance_folder(
    conn: &Connection,
    id: &str,
    folder: Option<&str>,
) -> Result<(), String> {
    conn.execute(
        "UPDATE instances SET group_name = ?2 WHERE id = ?1",
        rusqlite::params![id, folder],
    )
    .map_err(|err| err.to_string())?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DbAccount {
    pub name: String,
    #[serde(rename = "type")]
    pub account_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbModRecord {
    pub instance_id: String,
    pub mod_id: String,
    pub version: Option<String>,
    pub filename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DbServer {
    pub host: String,
    pub port: u16,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub favicon: Option<String>,
}

pub fn init_db(data_dir: &Path) -> Result<Connection, String> {
    std::fs::create_dir_all(data_dir).map_err(|e| format!("Failed to create db dir: {e}"))?;
    let db_path = data_dir.join("omega.db");
    let conn = Connection::open(&db_path).map_err(|e| format!("Failed to open database: {e}"))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS instances (
           id TEXT PRIMARY KEY,
           name TEXT NOT NULL,
           mc_version TEXT NOT NULL DEFAULT '1.20.1',
           loader TEXT NOT NULL DEFAULT 'Vanilla',
           x REAL NOT NULL DEFAULT 0,
           y REAL NOT NULL DEFAULT 0,
           icon TEXT,
           group_name TEXT
         );
         CREATE TABLE IF NOT EXISTS accounts (
           name TEXT PRIMARY KEY,
           account_type TEXT NOT NULL DEFAULT 'offline'
         );
         CREATE TABLE IF NOT EXISTS installed_mods (
           instance_id TEXT NOT NULL,
           mod_id TEXT NOT NULL,
           version TEXT,
           filename TEXT NOT NULL,
           PRIMARY KEY (instance_id, mod_id)
         );
         CREATE TABLE IF NOT EXISTS servers (
           host TEXT NOT NULL,
           port INTEGER NOT NULL DEFAULT 25565,
           name TEXT NOT NULL DEFAULT '',
           PRIMARY KEY (host, port)
         );
         CREATE TABLE IF NOT EXISTS app_kv (
           key TEXT PRIMARY KEY,
           value TEXT NOT NULL
         );",
    )
    .map_err(|e| format!("Failed to initialise database schema: {e}"))?;

    ensure_column(&conn, "servers", "favicon", "TEXT")?;
    ensure_column(&conn, "instances", "play_time_ms", "INTEGER NOT NULL DEFAULT 0")?;
    ensure_column(&conn, "instances", "last_played_at", "TEXT")?;

    Ok(conn)
}

fn ensure_column(conn: &Connection, table: &str, column: &str, col_def: &str) -> Result<(), String> {
    let pragma = format!("PRAGMA table_info({table})");
    let has_col = {
        let mut stmt = conn.prepare(&pragma).map_err(|e| e.to_string())?;
        let cols = stmt
            .query_map([], |row| row.get::<_, String>(1))
            .map_err(|e| e.to_string())?;
        let found = cols.flatten().any(|c| c == column);
        found
    };
    if !has_col {
        let alter = format!("ALTER TABLE {table} ADD COLUMN {column} {col_def}");
        let _ = conn.execute(&alter, []);
    }
    Ok(())
}

pub fn kv_get(conn: &Connection, key: &str) -> Result<Option<String>, String> {
    let res = conn.query_row(
        "SELECT value FROM app_kv WHERE key = ?1",
        rusqlite::params![key],
        |row| row.get::<_, String>(0),
    );
    match res {
        Ok(val) => Ok(Some(val)),
        Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn kv_set(conn: &Connection, key: &str, value: &str) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO app_kv (key, value) VALUES (?1, ?2)",
        rusqlite::params![key, value],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn kv_delete(conn: &Connection, key: &str) -> Result<(), String> {
    conn.execute("DELETE FROM app_kv WHERE key = ?1", rusqlite::params![key])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_instances(conn: &Connection) -> Result<Vec<DbInstance>, String> {
    let mut stmt = conn
        .prepare("SELECT id, name, mc_version, loader, x, y, icon, group_name, play_time_ms, last_played_at FROM instances")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DbInstance {
                id: row.get(0)?,
                name: row.get(1)?,
                mc_version: row.get(2)?,
                loader: row.get(3)?,
                x: row.get(4)?,
                y: row.get(5)?,
                icon: row.get(6)?,
                group_name: row.get(7)?,
                play_time_ms: row.get(8)?,
                last_played_at: row.get(9)?,
            })
        })
        .map_err(|e| e.to_string())?;

    let mut list = Vec::new();
    for row in rows {
        list.push(row.map_err(|e| e.to_string())?);
    }
    Ok(list)
}

pub fn load_recent_instance_ids(conn: &Connection, limit: u32) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id FROM instances
             ORDER BY CASE
                 WHEN last_played_at <> '' AND last_played_at NOT GLOB '*[^0-9]*'
                     THEN CASE WHEN length(last_played_at) <= 10
                         THEN CAST(last_played_at AS INTEGER) * 1000
                         ELSE CAST(last_played_at AS INTEGER) END
                 ELSE CAST(ROUND(unixepoch(last_played_at, 'subsec') * 1000) AS INTEGER)
             END DESC, name COLLATE NOCASE, id
             LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let ids = stmt
        .query_map([limit], |row| row.get(0))
        .map_err(|e| e.to_string())?;
    ids.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

pub fn save_instances(conn: &Connection, instances: &[DbInstance]) -> Result<(), String> {
    conn.execute("DELETE FROM instances", []).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("INSERT OR REPLACE INTO instances (id, name, mc_version, loader, x, y, icon, group_name, play_time_ms, last_played_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)")
        .map_err(|e| e.to_string())?;
    for inst in instances {
        stmt.execute(rusqlite::params![
            inst.id,
            inst.name,
            inst.mc_version,
            inst.loader,
            inst.x,
            inst.y,
            inst.icon,
            inst.group_name,
            inst.play_time_ms.unwrap_or(0),
            inst.last_played_at
        ])
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn create_instance(conn: &Connection, inst: &DbInstance) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO instances (id, name, mc_version, loader, x, y, icon, group_name, play_time_ms, last_played_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
        rusqlite::params![
            inst.id,
            inst.name,
            inst.mc_version,
            inst.loader,
            inst.x,
            inst.y,
            inst.icon,
            inst.group_name,
            inst.play_time_ms.unwrap_or(0),
            inst.last_played_at
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn save_instance(conn: &Connection, inst: &DbInstance) -> Result<(), String> {
    create_instance(conn, inst)
}

pub fn delete_instance(conn: &Connection, id: &str) -> Result<(), String> {
    kv_delete(conn, &format!("instance_transfer_v1/{id}"))?;
    conn.execute("DELETE FROM instances WHERE id = ?1", [id])
        .map_err(|e| e.to_string())?;
    conn.execute("DELETE FROM installed_mods WHERE instance_id = ?1", [id])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn add_instance_play_time(
    conn: &Connection,
    instance_id: &str,
    delta_ms: i64,
    last_played_at: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE instances SET play_time_ms = COALESCE(play_time_ms, 0) + ?2, last_played_at = ?3 WHERE id = ?1",
        rusqlite::params![instance_id, delta_ms.max(0), last_played_at],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn increment_instance_play_time(
    conn: &Connection,
    instance_id: &str,
    delta_ms: i64,
) -> Result<(), String> {
    conn.execute(
        "UPDATE instances SET play_time_ms = COALESCE(play_time_ms, 0) + ?2 WHERE id = ?1",
        rusqlite::params![instance_id, delta_ms.max(0)],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn load_accounts(conn: &Connection) -> Result<Vec<DbAccount>, String> {
    let mut stmt = conn
        .prepare("SELECT name, account_type FROM accounts")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DbAccount {
                name: row.get(0)?,
                account_type: row.get(1)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut list = Vec::new();
    for row in rows {
        list.push(row.map_err(|e| e.to_string())?);
    }
    Ok(list)
}

pub fn save_accounts(conn: &Connection, accounts: &[DbAccount]) -> Result<(), String> {
    conn.execute("DELETE FROM accounts", []).map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("INSERT OR REPLACE INTO accounts (name, account_type) VALUES (?1, ?2)")
        .map_err(|e| e.to_string())?;
    for acc in accounts {
        stmt.execute(rusqlite::params![acc.name, acc.account_type])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn add_account(conn: &Connection, acc: &DbAccount) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO accounts (name, account_type) VALUES (?1, ?2)",
        rusqlite::params![acc.name, acc.account_type],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn add_ely_account(conn: &mut Connection, name: &str) -> Result<Option<String>, String> {
    let transaction = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(|error| error.to_string())?;
    let accounts = load_accounts(&transaction)?;
    let mut name = name.to_owned();
    for account in accounts {
        if account.name.eq_ignore_ascii_case(&name) {
            if !matches!(account.account_type.as_str(), "offline" | "ely") {
                return Ok(None);
            }
            name = account.name;
        }
    }
    add_account(&transaction, &DbAccount {
        name: name.clone(),
        account_type: "ely".to_owned(),
    })?;
    transaction.commit().map_err(|error| error.to_string())?;
    Ok(Some(name))
}

pub fn delete_account(conn: &Connection, name: &str) -> Result<(), String> {
    conn.execute("DELETE FROM accounts WHERE name = ?1", [name])
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn record_installed_mod(conn: &Connection, rec: &DbModRecord) -> Result<(), String> {
    conn.execute(
        "INSERT OR REPLACE INTO installed_mods (instance_id, mod_id, version, filename) VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![rec.instance_id, rec.mod_id, rec.version, rec.filename],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn list_installed_mods(conn: &Connection, instance_id: &str) -> Result<Vec<DbModRecord>, String> {
    let mut stmt = conn
        .prepare("SELECT instance_id, mod_id, version, filename FROM installed_mods WHERE instance_id = ?1")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(rusqlite::params![instance_id], |row| {
            Ok(DbModRecord {
                instance_id: row.get(0)?,
                mod_id: row.get(1)?,
                version: row.get(2)?,
                filename: row.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut records = Vec::new();
    for row in rows {
        records.push(row.map_err(|e| e.to_string())?);
    }
    Ok(records)
}

pub fn load_servers(conn: &Connection) -> Result<Vec<DbServer>, String> {
    let mut stmt = conn
        .prepare("SELECT host, port, name, favicon FROM servers ORDER BY host")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |row| {
            Ok(DbServer {
                host: row.get(0)?,
                port: row.get(1)?,
                name: row.get(2)?,
                favicon: row.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut list = Vec::new();
    for row in rows {
        list.push(row.map_err(|e| e.to_string())?);
    }
    Ok(list)
}

pub fn save_server(conn: &Connection, server: &DbServer) -> Result<(), String> {
    conn.execute(
        "INSERT INTO servers (host, port, name, favicon) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT (host, port) DO UPDATE SET
           name = excluded.name,
           favicon = COALESCE(excluded.favicon, servers.favicon)",
        rusqlite::params![server.host, server.port, server.name, server.favicon],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn add_server(conn: &Connection, srv: &DbServer) -> Result<(), String> {
    save_server(conn, srv)
}

pub fn save_server_favicon(
    conn: &Connection,
    host: &str,
    port: u16,
    favicon: &str,
) -> Result<(), String> {
    conn.execute(
        "UPDATE servers SET favicon = ?3 WHERE host = ?1 AND port = ?2",
        rusqlite::params![host, port, favicon],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn delete_server(conn: &Connection, host: &str, port: u16) -> Result<(), String> {
    conn.execute(
        "DELETE FROM servers WHERE host = ?1 AND port = ?2",
        rusqlite::params![host, port],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn save_icon(data_dir: &Path, instance_id: &str, data_url: &str) -> Result<String, String> {
    let Some((_, base64_part)) = data_url.split_once(',') else {
        return Err("Invalid data URL".to_string());
    };
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64_part.trim())
        .map_err(|e| format!("Invalid icon data: {e}"))?;
    let safe_id = crate::validate::sanitize_id(instance_id);
    let icons_dir = data_dir.join("icons");
    std::fs::create_dir_all(&icons_dir).map_err(|e| e.to_string())?;
    let icon_path = icons_dir.join(format!("{safe_id}.png"));
    std::fs::write(&icon_path, bytes).map_err(|e| e.to_string())?;
    Ok(icon_path.to_string_lossy().to_string())
}

pub fn optimize_db(conn: &Connection) -> Result<String, String> {
    conn.execute_batch(
        "PRAGMA optimize;
         PRAGMA wal_checkpoint(TRUNCATE);
         VACUUM;
         PRAGMA shrink_memory;",
    )
    .map_err(|e| format!("Database optimization error: {e}"))?;
    Ok("База данных успешно дефрагментирована и сжата".to_string())
}

pub fn get_db_size(data_dir: &Path) -> u64 {
    let mut total: u64 = 0;
    for name in ["omega.db", "omega.db-wal"] {
        if let Ok(meta) = data_dir.join(name).metadata() {
            total += meta.len();
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_instances_support_legacy_dates_and_keep_start_time_after_exit() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE instances (id TEXT, name TEXT, last_played_at TEXT, play_time_ms INTEGER);
             INSERT INTO instances VALUES
                ('old', 'Old', '1700000000', 0),
                ('iso', 'ISO', '2023-11-14T22:13:20.250Z', 100),
                ('new', 'New', NULL, 0),
                ('never-b', 'Same name', NULL, 0),
                ('never-a', 'Same name', NULL, 0);",
        )
        .unwrap();
        add_instance_play_time(&conn, "new", 0, "1700000000500").unwrap();
        increment_instance_play_time(&conn, "old", 500).unwrap();
        assert_eq!(
            load_recent_instance_ids(&conn, 4).unwrap(),
            ["new", "iso", "old", "never-a"],
        );
    }

    #[test]
    fn ely_link_preserves_a_microsoft_account_and_reuses_an_offline_name() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE accounts (name TEXT PRIMARY KEY, account_type TEXT NOT NULL);
             INSERT INTO accounts VALUES ('LicensedPlayer', 'microsoft'), ('OfflinePlayer', 'offline');",
        )
        .unwrap();

        assert_eq!(add_ely_account(&mut conn, "licensedplayer").unwrap(), None);
        assert_eq!(
            add_ely_account(&mut conn, "offlineplayer").unwrap().as_deref(),
            Some("OfflinePlayer"),
        );
        let accounts = load_accounts(&conn).unwrap();
        assert_eq!(accounts.len(), 2);
        assert!(accounts.iter().any(|account| {
            account.name == "LicensedPlayer" && account.account_type == "microsoft"
        }));
        assert!(accounts.iter().any(|account| {
            account.name == "OfflinePlayer" && account.account_type == "ely"
        }));
    }

    #[test]
    fn deleting_a_folder_keeps_its_instances() {
        let mut conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE app_kv (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE instances (id TEXT PRIMARY KEY, group_name TEXT);
             INSERT INTO instances VALUES ('instance-a', 'folder-a');",
        )
        .unwrap();
        save_instance_folders(
            &conn,
            &[DbInstanceFolder {
                id: "folder-a".into(),
                name: "Example".into(),
                icon: "diamond_pickaxe".into(),
            }],
        )
        .unwrap();

        delete_instance_folder(&mut conn, "folder-a").unwrap();
        assert!(load_instance_folders(&conn).unwrap().unwrap().is_empty());
        let group: Option<String> = conn
            .query_row(
                "SELECT group_name FROM instances WHERE id = 'instance-a'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(group, None);
    }

    #[test]
    fn kv_roundtrip() {
        let dir = std::env::temp_dir().join(format!("omega_db_test_{}", std::process::id()));
        let conn = init_db(&dir).unwrap();
        assert_eq!(kv_get(&conn, "lang").unwrap(), None);
        kv_set(&conn, "lang", "uk").unwrap();
        assert_eq!(kv_get(&conn, "lang").unwrap().as_deref(), Some("uk"));
        kv_delete(&conn, "lang").unwrap();
        assert_eq!(kv_get(&conn, "lang").unwrap(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
