use std::{path::Path, process::Command};

pub fn beta_command(
    home: &Path,
    game: &Path,
    username: &str,
    server: &str,
) -> Result<Command, String> {
    let binary = home.join(".omega-launcher/bin").join(if cfg!(windows) {
        "minecraft-rust.exe"
    } else {
        "minecraft-rust"
    });
    if !binary.symlink_metadata().is_ok_and(|m| m.is_file()) {
        return Err(format!(
            "Minecraft Rust Beta · отсутствует файл {}",
            binary.display()
        ));
    }
    if username.is_empty() || username.starts_with('-') || username.contains(char::is_control) {
        return Err("Invalid player name".into());
    }
    if !server.trim().is_empty() {
        return Err("Minecraft Rust Beta · прямое подключение пока недоступно".into());
    }
    std::fs::create_dir_all(game).map_err(|e| e.to_string())?;
    let mut cmd = Command::new(binary);
    cmd.current_dir(game)
        .arg("--username")
        .arg(username)
        .arg("--game-dir")
        .arg(game);
    Ok(cmd)
}

// Parse launcher options without invoking a shell. Keep Windows path separators.
pub fn jvm_options(text: &str) -> Result<Vec<String>, String> {
    let mut result = Vec::new();
    let mut word = String::new();
    let mut chars = text.chars().peekable();
    let mut quote = None;
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.peek() == Some(&'"') => {
                word.push('"');
                chars.next();
            }
            '"' | '\'' if quote.is_none() => quote = Some(ch),
            _ if quote == Some(ch) => quote = None,
            _ if ch.is_whitespace() && quote.is_none() => {
                if !word.is_empty() {
                    result.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(ch),
        }
    }
    if quote.is_some() {
        return Err("JVM · незакрытая кавычка в параметрах".into());
    }
    if !word.is_empty() {
        result.push(word);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keeps_quoted_properties_and_paths() {
        assert_eq!(
            jvm_options(r#"-Xmx2G -Dpath="C:\My Games\Minecraft" '-Dlabel=Мой мир'"#).unwrap(),
            ["-Xmx2G", r"-Dpath=C:\My Games\Minecraft", "-Dlabel=Мой мир"]
        );
        assert!(jvm_options("-Dname=\"test").is_err());
    }

    #[test]
    fn beta_requires_an_installed_binary_and_uses_separate_arguments() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let game = home.join("Мир 1");
        assert!(beta_command(home, &game, "Player", "").is_err());
        assert!(!game.exists());
        let dir = home.join(".omega-launcher/bin");
        std::fs::create_dir_all(&dir).unwrap();
        let binary = dir.join(if cfg!(windows) {
            "minecraft-rust.exe"
        } else {
            "minecraft-rust"
        });
        std::fs::write(&binary, b"test").unwrap();
        let command = beta_command(home, &game, "Player", "").unwrap();
        assert_eq!(command.get_program(), binary.as_os_str());
        assert_eq!(command.get_args().last(), Some(game.as_os_str()));
        assert_eq!(command.get_current_dir(), Some(game.as_path()));
    }
}
