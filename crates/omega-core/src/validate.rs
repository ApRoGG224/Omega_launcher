use std::path::{Component, Path, PathBuf};

/// Replace unsafe characters in an ID while keeping safe filename characters.
pub fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "instance".to_string()
    } else {
        cleaned
    }
}

/// Validate that an instance ID is a safe single path component (no slashes or `..`).
pub fn validate_instance_id(id: &str) -> Result<&str, String> {
    if id.is_empty() {
        return Err("Instance id cannot be empty".to_string());
    }
    if id.contains('/') || id.contains('\\') || id.contains('\0') {
        return Err(format!("Invalid instance id: {id}"));
    }
    let mut comps = Path::new(id).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(id),
        _ => Err(format!("Invalid instance id: {id}")),
    }
}

/// Resolve the `instances/<id>/minecraft` directory safely inside `data_dir`.
pub fn instance_minecraft_dir(data_dir: &Path, instance_id: &str) -> Result<PathBuf, String> {
    let id = validate_instance_id(instance_id)?;
    Ok(data_dir.join("instances").join(id).join("minecraft"))
}

/// Resolve the `instances/<id>` root directory safely inside `data_dir`.
pub fn instance_root_dir(data_dir: &Path, instance_id: &str) -> Result<PathBuf, String> {
    let id = validate_instance_id(instance_id)?;
    Ok(data_dir.join("instances").join(id))
}

/// Expand leading `~` or `~/` to the current user's home directory.
pub fn expand_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "~" {
        if let Some(home) = dirs::home_dir() {
            return home;
        }
    } else if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\")) {
        if let Some(home) = dirs::home_dir() {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

/// Validate that a world/pack/mod name is a single safe path segment without traversal.
pub fn validate_world_name(raw: &str) -> Result<&str, String> {
    let world = raw.trim();
    if world.is_empty() {
        return Err("World name cannot be empty".to_string());
    }
    if world.contains('/') || world.contains('\\') || world.contains('\0') {
        return Err(format!("Invalid world name: {world}"));
    }
    let mut comps = Path::new(world).components();
    match (comps.next(), comps.next()) {
        (Some(Component::Normal(_)), None) => Ok(world),
        _ => Err(format!("Invalid world name: {world}")),
    }
}

/// Validate that a relative file path inside an instance has no parent traversal (`..`) or root prefixes.
pub fn validate_safe_rel_path(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err("Empty or null path".to_string());
    }
    let p = Path::new(trimmed);
    for comp in p.components() {
        match comp {
            Component::Normal(_) | Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("Unsafe path component in: {trimmed}"));
            }
        }
    }
    Ok(p.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal() {
        assert!(validate_instance_id("../../etc").is_err());
        assert!(validate_instance_id("..").is_err());
        assert!(validate_instance_id("a/b").is_err());
        assert!(validate_instance_id("a\\b").is_err());
        assert!(validate_instance_id("").is_err());
        assert!(validate_instance_id("foo-instance_2").is_ok());
    }

    #[test]
    fn instance_dir_stays_under_root() {
        let root = Path::new("/data");
        let dir = instance_minecraft_dir(root, "safe-id").unwrap();
        assert!(dir.starts_with(root.join("instances")));
        assert!(instance_minecraft_dir(root, "..%2f..").is_ok()); // literal chars, no slash
        assert!(instance_minecraft_dir(root, "../escape").is_err());
    }

    #[test]
    fn tilde_expansion() {
        let path = expand_user_path("~/Downloads");
        assert!(path.is_absolute());
    }

    #[test]
    fn world_name_rejects_traversal() {
        assert!(validate_world_name("../../etc").is_err());
        assert!(validate_world_name("..").is_err());
        assert!(validate_world_name("a\\b").is_err());
        assert!(validate_world_name("").is_err());
        assert!(validate_world_name("My Survival World").is_ok());
    }

    #[test]
    fn rel_path_rejects_parent_dir() {
        assert!(validate_safe_rel_path("logs/latest.log").is_ok());
        assert!(validate_safe_rel_path("../secret.txt").is_err());
        assert!(validate_safe_rel_path("/etc/passwd").is_err());
    }
}
