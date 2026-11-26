use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstanceServerEntry {
    pub name: String,
    pub ip: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accept_textures: Option<u8>,
}

fn get_servers_dat_path(data_dir: &Path, instance_id: &str) -> Result<PathBuf, String> {
    let mc_dir = crate::validate::instance_minecraft_dir(data_dir, instance_id)?;
    let mc_path = mc_dir.join("servers.dat");
    if mc_path.exists() {
        return Ok(mc_path);
    }

    let root_path = crate::validate::instance_root_dir(data_dir, instance_id)?.join("servers.dat");
    if root_path.exists() {
        return Ok(root_path);
    }

    let _ = fs::create_dir_all(&mc_dir);
    Ok(mc_path)
}

fn read_nbt_string(r: &mut impl Read) -> Result<String, String> {
    let mut len_b = [0u8; 2];
    r.read_exact(&mut len_b).map_err(|e| e.to_string())?;
    let len = u16::from_be_bytes(len_b) as usize;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&buf).to_string())
}

fn skip_nbt_payload(r: &mut impl Read, tag: u8) -> Result<(), String> {
    match tag {
        0 => Ok(()),
        1 => {
            let mut b = [0u8; 1];
            r.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(())
        }
        2 => {
            let mut b = [0u8; 2];
            r.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(())
        }
        3 | 5 => {
            let mut b = [0u8; 4];
            r.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(())
        }
        4 | 6 => {
            let mut b = [0u8; 8];
            r.read_exact(&mut b).map_err(|e| e.to_string())?;
            Ok(())
        }
        7 => {
            let mut len_b = [0u8; 4];
            r.read_exact(&mut len_b).map_err(|e| e.to_string())?;
            let len = i32::from_be_bytes(len_b).max(0) as usize;
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).map_err(|e| e.to_string())?;
            Ok(())
        }
        8 => {
            let _ = read_nbt_string(r)?;
            Ok(())
        }
        9 => {
            let mut elem_type = [0u8; 1];
            r.read_exact(&mut elem_type).map_err(|e| e.to_string())?;
            let mut count_b = [0u8; 4];
            r.read_exact(&mut count_b).map_err(|e| e.to_string())?;
            let count = i32::from_be_bytes(count_b);
            for _ in 0..count.max(0) {
                skip_nbt_payload(r, elem_type[0])?;
            }
            Ok(())
        }
        10 => {
            loop {
                let mut tag_b = [0u8; 1];
                r.read_exact(&mut tag_b).map_err(|e| e.to_string())?;
                if tag_b[0] == 0 {
                    break;
                }
                let _name = read_nbt_string(r)?;
                skip_nbt_payload(r, tag_b[0])?;
            }
            Ok(())
        }
        11 => {
            let mut len_b = [0u8; 4];
            r.read_exact(&mut len_b).map_err(|e| e.to_string())?;
            let len = i32::from_be_bytes(len_b).max(0) as usize * 4;
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).map_err(|e| e.to_string())?;
            Ok(())
        }
        12 => {
            let mut len_b = [0u8; 4];
            r.read_exact(&mut len_b).map_err(|e| e.to_string())?;
            let len = i32::from_be_bytes(len_b).max(0) as usize * 8;
            let mut buf = vec![0u8; len];
            r.read_exact(&mut buf).map_err(|e| e.to_string())?;
            Ok(())
        }
        _ => Err(format!("Unknown NBT tag: {tag}")),
    }
}

pub fn parse_servers_dat_bytes(bytes: &[u8]) -> Result<Vec<InstanceServerEntry>, String> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }

    let mut cursor: Box<dyn Read> = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        Box::new(GzDecoder::new(bytes))
    } else {
        Box::new(bytes)
    };

    let mut root_tag = [0u8; 1];
    cursor.read_exact(&mut root_tag).map_err(|e| e.to_string())?;
    if root_tag[0] != 10 {
        return Err("Invalid NBT root tag".to_string());
    }
    let _root_name = read_nbt_string(&mut cursor)?;

    let mut servers = Vec::new();
    loop {
        let mut tag_b = [0u8; 1];
        if cursor.read_exact(&mut tag_b).is_err() || tag_b[0] == 0 {
            break;
        }
        let field_name = read_nbt_string(&mut cursor)?;
        if tag_b[0] == 9 && field_name == "servers" {
            let mut elem_type = [0u8; 1];
            cursor.read_exact(&mut elem_type).map_err(|e| e.to_string())?;
            let mut count_b = [0u8; 4];
            cursor.read_exact(&mut count_b).map_err(|e| e.to_string())?;
            let count = i32::from_be_bytes(count_b);

            if elem_type[0] == 10 {
                for _ in 0..count.max(0) {
                    let mut name = String::new();
                    let mut ip = String::new();
                    let mut icon = None;
                    let mut accept_textures = None;
                    loop {
                        let mut sub_tag = [0u8; 1];
                        cursor.read_exact(&mut sub_tag).map_err(|e| e.to_string())?;
                        if sub_tag[0] == 0 {
                            break;
                        }
                        let sub_name = read_nbt_string(&mut cursor)?;
                        match (sub_tag[0], sub_name.as_str()) {
                            (8, "name") => name = read_nbt_string(&mut cursor)?,
                            (8, "ip") => ip = read_nbt_string(&mut cursor)?,
                            (8, "icon") => icon = Some(read_nbt_string(&mut cursor)?),
                            (1, "acceptTextures") => {
                                let mut b = [0u8; 1];
                                cursor.read_exact(&mut b).map_err(|e| e.to_string())?;
                                accept_textures = Some(b[0]);
                            }
                            (other_tag, _) => skip_nbt_payload(&mut cursor, other_tag)?,
                        }
                    }
                    if !ip.is_empty() {
                        servers.push(InstanceServerEntry {
                            name: if name.is_empty() { ip.clone() } else { name },
                            ip,
                            icon,
                            accept_textures,
                        });
                    }
                }
            } else {
                for _ in 0..count.max(0) {
                    skip_nbt_payload(&mut cursor, elem_type[0])?;
                }
            }
        } else {
            skip_nbt_payload(&mut cursor, tag_b[0])?;
        }
    }

    Ok(servers)
}

fn write_nbt_string(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
    out.extend_from_slice(bytes);
}

pub fn write_servers_dat_file(path: &Path, servers: &[InstanceServerEntry]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }

    let mut out = Vec::new();
    out.push(10);
    out.extend_from_slice(&0u16.to_be_bytes());

    out.push(9);
    write_nbt_string(&mut out, "servers");
    out.push(10);
    out.extend_from_slice(&(servers.len() as i32).to_be_bytes());

    for s in servers {
        out.push(8);
        write_nbt_string(&mut out, "name");
        write_nbt_string(&mut out, &s.name);

        out.push(8);
        write_nbt_string(&mut out, "ip");
        write_nbt_string(&mut out, &s.ip);

        if let Some(ref icon) = s.icon {
            let clean = icon.strip_prefix("data:image/png;base64,").unwrap_or(icon);
            if !clean.trim().is_empty() {
                out.push(8);
                write_nbt_string(&mut out, "icon");
                write_nbt_string(&mut out, clean);
            }
        }

        if let Some(accept) = s.accept_textures {
            out.push(1);
            write_nbt_string(&mut out, "acceptTextures");
            out.push(accept);
        }

        out.push(0);
    }
    out.push(0);

    fs::write(path, out).map_err(|e| format!("Failed to write servers.dat: {e}"))
}

pub fn list_instance_servers(
    data_dir: &Path,
    instance_id: &str,
) -> Result<Vec<InstanceServerEntry>, String> {
    let path = get_servers_dat_path(data_dir, instance_id)?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let bytes = fs::read(&path).map_err(|e| format!("Failed to read servers.dat: {e}"))?;
    parse_servers_dat_bytes(&bytes)
}

pub fn save_instance_servers(
    data_dir: &Path,
    instance_id: &str,
    servers: &[InstanceServerEntry],
) -> Result<(), String> {
    let path = get_servers_dat_path(data_dir, instance_id)?;
    write_servers_dat_file(&path, servers)
}

pub fn add_instance_server(
    data_dir: &Path,
    instance_id: &str,
    name: &str,
    ip: &str,
) -> Result<InstanceServerEntry, String> {
    let path = get_servers_dat_path(data_dir, instance_id)?;
    let mut servers = if path.exists() {
        let bytes = fs::read(&path).unwrap_or_default();
        parse_servers_dat_bytes(&bytes).unwrap_or_default()
    } else {
        Vec::new()
    };

    let clean_ip = ip.trim().to_string();
    let clean_name = if name.trim().is_empty() {
        clean_ip.clone()
    } else {
        name.trim().to_string()
    };

    let entry = InstanceServerEntry {
        name: clean_name,
        ip: clean_ip.clone(),
        icon: None,
        accept_textures: None,
    };

    if let Some(pos) = servers.iter().position(|s| s.ip.eq_ignore_ascii_case(&clean_ip)) {
        servers[pos].name = entry.name.clone();
    } else {
        servers.push(entry.clone());
    }

    write_servers_dat_file(&path, &servers)?;
    Ok(entry)
}

pub fn delete_instance_server(
    data_dir: &Path,
    instance_id: &str,
    ip: &str,
) -> Result<(), String> {
    let path = get_servers_dat_path(data_dir, instance_id)?;
    if !path.exists() {
        return Ok(());
    }
    let bytes = fs::read(&path).map_err(|e| format!("Failed to read servers.dat: {e}"))?;
    let mut servers = parse_servers_dat_bytes(&bytes).unwrap_or_default();
    servers.retain(|s| !s.ip.eq_ignore_ascii_case(ip.trim()));
    write_servers_dat_file(&path, &servers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_dat_roundtrip() {
        let entries = vec![
            InstanceServerEntry {
                name: "Hypixel".to_string(),
                ip: "mc.hypixel.net".to_string(),
                icon: None,
                accept_textures: Some(1),
            },
            InstanceServerEntry {
                name: "Local".to_string(),
                ip: "127.0.0.1:25565".to_string(),
                icon: Some("AAAA".to_string()),
                accept_textures: None,
            },
        ];
        let tmp = std::env::temp_dir().join(format!("omega_servers_{}.dat", std::process::id()));
        write_servers_dat_file(&tmp, &entries).unwrap();
        let bytes = fs::read(&tmp).unwrap();
        let parsed = parse_servers_dat_bytes(&bytes).unwrap();
        assert_eq!(parsed, entries);
        let _ = fs::remove_file(&tmp);
    }
}
