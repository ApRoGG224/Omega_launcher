// A lobby shares only a running local Minecraft Java server.
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4},
    process::{Child, Command, Stdio},
    sync::{mpsc, Mutex},
    thread,
    time::{Duration, Instant},
};

static SESSION: Mutex<Option<Lobby>> = Mutex::new(None);
const TTL: Duration = Duration::from_secs(3600);

enum Link {
    Lan,
    Router(u16, String, Duration),
    Relay(Child),
}
struct Lobby {
    address: String,
    link: Link,
    created: Instant,
    port: u16,
    host: String,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn close_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn mapping(text: &str, local: SocketAddrV4) -> Option<(SocketAddrV4, u32)> {
    let suffix = format!(" TCP is redirected to internal {local} (duration=");
    text.lines().find_map(|line| {
        let (address, duration) = line.trim().strip_prefix("external ")?.split_once(&suffix)?;
        let external: SocketAddrV4 = address.parse().ok()?;
        if external.port() < 1024 {
            return None;
        }
        Some((external, duration.strip_suffix(')')?.parse().ok()?))
    })
}

fn relay_address(line: &str) -> Option<String> {
    let msg: serde_json::Value = serde_json::from_str(line).ok()?;
    let address = msg["url"].as_str()?.strip_prefix("tcp://")?;
    let (domain, port) = address.split_once(':')?;
    if domain.split('.').any(|label| {
        label.is_empty()
            || !label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    }) || !domain.ends_with(".ngrok.io")
        || port.parse::<u16>().ok()? == 0
    {
        return None;
    }
    Some(address.into())
}

fn start_relay(port: u16) -> Result<(String, Link), String> {
    let mut child = Command::new("ngrok")
        .args([
            "tcp",
            &format!("127.0.0.1:{port}"),
            "--log=stdout",
            "--log-format=json",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("ngrok · {e}"))?;
    let output = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let mut sent = false;
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if !sent {
                if let Some(addr) = relay_address(&line) {
                    let _ = tx.send(addr);
                    sent = true;
                }
            }
        }
    });
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok(addr) => Ok((addr, Link::Relay(child))),
        Err(_) => {
            close_child(&mut child);
            Err("ngrok · TCP address unavailable".into())
        }
    }
}

fn router(args: &[&str]) -> Result<String, String> {
    let mut child = Command::new("upnpc")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("upnpc · {e}"))?;
    let reader = child.stdout.take().unwrap();
    let output = thread::spawn(move || {
        use std::io::Read;
        let mut bytes = Vec::new();
        reader
            .take(512 * 1024)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        Ok::<_, String>(String::from_utf8_lossy(&bytes).into_owned())
    });
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Some(status) = child.try_wait().map_err(err)? {
            if !status.success() {
                return Err("UPnP · router request failed".into());
            }
            return output.join().map_err(|_| "UPnP · read failed")?;
        }
        if Instant::now() >= deadline {
            close_child(&mut child);
            return Err("UPnP · timeout, check router".into());
        }
        thread::sleep(Duration::from_millis(80));
    }
}
fn owns_mapping(list: &str, port: u16, tag: &str) -> bool {
    list.lines().any(|line| {
        let mut fields = line.split_whitespace();
        let _index = fields.next();
        fields.next() == Some("TCP")
            && fields
                .next()
                .and_then(|s| s.split("->").next()?.parse::<u16>().ok())
                == Some(port)
            && line.contains(tag)
    })
}

fn unmap(port: u16, tag: &str) -> Result<(), String> {
    if !owns_mapping(&router(&["-l"])?, port, tag) {
        return Err(format!(
            "UPnP · could not verify TCP port {port}, check router"
        ));
    }
    let response = router(&["-d", &port.to_string(), "TCP"])?;
    if !response.contains("UPNP_DeletePortMapping() returned : 0") && !response.contains("714") {
        return Err(format!("UPnP · check TCP port {port} on router"));
    }
    Ok(())
}

fn open_router(local: SocketAddrV4) -> Result<(String, Link), String> {
    let tag = format!("Omega-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let text = router(&[
        "-e",
        &tag,
        "-n",
        &local.ip().to_string(),
        &local.port().to_string(),
        "0",
        "TCP",
        "3600",
    ])?;
    let (remote, lease) =
        mapping(&text, local).ok_or("UPnP · could not confirm mapping, check router")?;
    let ip = remote.ip();
    if lease == 0
        || lease > 3600
        || ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || (ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1]))
    {
        unmap(remote.port(), &tag)?;
        return Err("UPnP · no temporary public address".into());
    }
    Ok((
        remote.to_string(),
        Link::Router(remote.port(), tag, Duration::from_secs(lease.into())),
    ))
}

fn close(session: &mut Option<Lobby>) -> Result<(), String> {
    if let Some(lobby) = session {
        match &mut lobby.link {
            Link::Lan => {}
            Link::Router(port, tag, lease) if lobby.created.elapsed() < *lease => {
                unmap(*port, tag)?
            }
            Link::Router(..) => {}
            Link::Relay(child) => close_child(child),
        }
    }
    *session = None;
    Ok(())
}

pub fn shutdown() -> Result<(), String> {
    close(&mut *SESSION.lock().map_err(err)?)
}

fn monitor(created: Instant) {
    loop {
        thread::sleep(Duration::from_secs(10));
        let Ok(mut slot) = SESSION.lock() else { return };
        let Some(lobby) = slot.as_mut() else { return };
        if lobby.created != created {
            return;
        }
        let expired = created.elapsed()
            >= match &lobby.link {
                Link::Router(_, _, lease) => *lease,
                _ => TTL,
            };
        let stopped = match &mut lobby.link {
            Link::Relay(c) => c.try_wait().ok().flatten().is_some(),
            _ => false,
        };
        let host = lobby.host.clone();
        let port = lobby.port;
        drop(slot);
        if expired || stopped || crate::network::minecraft_local(&host, port).is_err() {
            if let Ok(mut slot) = SESSION.lock() {
                if slot.as_ref().is_some_and(|l| l.created == created) {
                    let _ = close(&mut slot);
                }
            }
            return;
        }
    }
}

fn start(port: u16, mode: &str, confirmed: bool) -> Result<String, String> {
    if port < 1024 || !matches!(mode, "lan" | "upnp" | "ngrok") || (mode != "lan" && !confirmed) {
        return Err("Invalid lobby settings".into());
    }
    let mut slot = SESSION.lock().map_err(err)?;
    if slot.is_some() {
        return Err("Lobby already open".into());
    }
    let ip = if mode == "ngrok" {
        Ipv4Addr::LOCALHOST
    } else {
        crate::get_local_ip()
            .and_then(|s| s.parse::<Ipv4Addr>().ok())
            .filter(|ip| ip.is_private())
            .ok_or("LAN IPv4 unavailable")?
    };
    let host = ip.to_string();
    crate::network::minecraft_local(&host, port)?;
    let local = SocketAddrV4::new(ip, port);
    let (address, link) = match mode {
        "ngrok" => start_relay(port)?,
        "upnp" => open_router(local)?,
        _ => (local.to_string(), Link::Lan),
    };
    let created = Instant::now();
    *slot = Some(Lobby {
        address: address.clone(),
        link,
        created,
        host,
        port,
    });
    thread::spawn(move || monitor(created));
    Ok(address)
}

#[tauri::command]
pub async fn open_game_lobby(port: u16, mode: String, confirmed: bool) -> Result<String, String> {
    tokio::task::spawn_blocking(move || start(port, &mode, confirmed))
        .await
        .map_err(err)?
}
#[tauri::command]
pub async fn close_game_lobby() -> Result<(), String> {
    tokio::task::spawn_blocking(shutdown).await.map_err(err)?
}
#[tauri::command]
pub async fn game_lobby() -> Result<Option<String>, String> {
    tokio::task::spawn_blocking(|| {
        SESSION
            .lock()
            .map(|s| s.as_ref().map(|l| l.address.clone()))
            .map_err(err)
    })
    .await
    .map_err(err)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_accepts_matching_mapping_and_tcp_relay() {
        let line="external 192.0.2.7:44555 TCP is redirected to internal 192.168.1.2:50234 (duration=3600)";
        assert_eq!(
            mapping(line, "192.168.1.2:50234".parse().unwrap())
                .unwrap()
                .0
                .port(),
            44555
        );
        assert!(mapping(line, "192.168.1.3:50234".parse().unwrap()).is_none());
        assert!(relay_address(r#"{"url":"tcp://2.tcp.eu.ngrok.io:12345"}"#).is_some());
        assert!(relay_address(r#"{"url":"tcp://127.0.0.1:2222"}"#).is_none());
    }
    #[test]
    fn closes_only_owned_router_mappings() {
        let line = " 1 TCP 42420->192.168.0.7:25565 'Omega-test' '' 3600";
        assert!(owns_mapping(line, 42420, "Omega-test"));
        assert!(!owns_mapping(line, 42421, "Omega-test"));
        assert!(!owns_mapping(line, 42420, "Omega-other"));
    }
    #[test]
    fn no_public_access_without_confirmation() {
        for mode in ["upnp", "ngrok", "unknown"] {
            assert!(start(25565, mode, false).is_err());
        }
        assert!(start(22, "lan", true).is_err());
    }
}
