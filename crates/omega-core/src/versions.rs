use std::collections::HashMap;
use std::path::Path;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VersionType {
    Release,
    Snapshot,
    OldBeta,
    OldAlpha,
}

impl VersionType {
    pub fn from_mojang_str(s: &str) -> Self {
        match s {
            "release" => Self::Release,
            "snapshot" => Self::Snapshot,
            "old_beta" => Self::OldBeta,
            "old_alpha" => Self::OldAlpha,
            _ => Self::Release,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Release => "release",
            Self::Snapshot => "snapshot",
            Self::OldBeta => "old_beta",
            Self::OldAlpha => "old_alpha",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiVersionItem {
    pub version: String,
    pub tag: String,
    pub version_type: VersionType,
    pub is_snapshot: bool,
    pub release_time: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionCatalog {
    pub all_versions: Vec<UiVersionItem>,
    pub popular_versions: Vec<UiVersionItem>,
    pub latest_release: String,
    pub latest_snapshot: String,
    pub releases_count: usize,
    pub snapshots_count: usize,
    pub beta_alpha_count: usize,
}

pub const POPULAR_VERSION_IDS: &[&str] = &[
    "26.3",
    "1.21.4",
    "1.20.1",
    "1.19.4",
    "1.18.2",
    "1.16.5",
    "1.12.2",
    "1.8.9",
    "1.8",
    "1.7.10",
    "1.5.2",
    "26.4-snapshot-8",
];

pub const FALLBACK_RELEASES: &[&str] = &[
    "26.3", "26.2", "26.1.2", "26.1.1", "26.1",
    "1.21.11", "1.21.10", "1.21.9", "1.21.8", "1.21.7", "1.21.6", "1.21.5", "1.21.4", "1.21.3", "1.21.2", "1.21.1", "1.21",
    "1.20.6", "1.20.5", "1.20.4", "1.20.3", "1.20.2", "1.20.1", "1.20",
    "1.19.4", "1.19.3", "1.19.2", "1.19.1", "1.19",
    "1.18.2", "1.18.1", "1.18",
    "1.17.1", "1.17",
    "1.16.5", "1.16.4", "1.16.3", "1.16.2", "1.16.1", "1.16",
    "1.15.2", "1.15.1", "1.15",
    "1.14.4", "1.14.3", "1.14.2", "1.14.1", "1.14",
    "1.13.2", "1.13.1", "1.13",
    "1.12.2", "1.12.1", "1.12",
    "1.11.2", "1.11.1", "1.11",
    "1.10.2", "1.10.1", "1.10",
    "1.9.4", "1.9.3", "1.9.2", "1.9.1", "1.9",
    "1.8.9", "1.8.8", "1.8.7", "1.8.6", "1.8.5", "1.8.4", "1.8.3", "1.8.2", "1.8.1", "1.8",
    "1.7.10", "1.7.9", "1.7.8", "1.7.7", "1.7.6", "1.7.5", "1.7.4", "1.7.3", "1.7.2",
    "1.6.4", "1.6.2", "1.6.1",
    "1.5.2", "1.5.1",
    "1.4.7", "1.4.6", "1.4.5", "1.4.4", "1.4.2",
    "1.3.2", "1.3.1",
    "1.2.5", "1.2.4", "1.2.3", "1.2.2", "1.2.1",
    "1.1", "1.0",
];

pub const FALLBACK_SNAPSHOTS: &[&str] = &[
    "26.4-snapshot-8", "26.4-snapshot-7", "26.4-snapshot-6", "26.4-snapshot-5",
    "26.4-snapshot-4", "26.4-snapshot-3", "26.4-snapshot-2", "26.4-snapshot-1",
    "26.3-rc-3", "26.3-rc-2", "26.3-rc-1", "26.3-pre-3", "26.3-pre-2", "26.3-pre-1",
    "26.3-snapshot-10", "26.3-snapshot-9", "26.3-snapshot-8", "26.3-snapshot-7",
    "25w06a", "24w45a",
];

pub fn get_version_tag(
    id: &str,
    v_type: VersionType,
    latest_release: Option<&str>,
    latest_snapshot: Option<&str>,
    lang: &str,
) -> String {
    let tr = |uk: &str, ru: &str, en: &str| -> String {
        match lang {
            "uk" => uk.to_string(),
            "en" => en.to_string(),
            _ => ru.to_string(),
        }
    };

    if latest_release == Some(id) {
        return tr("ОСТАННІЙ РЕЛІЗ", "ПОСЛЕДНИЙ РЕЛИЗ", "LATEST RELEASE");
    }
    if latest_snapshot == Some(id) {
        return tr("НОВИЙ СНАПШОТ", "НОВЫЙ СНАПШОТ", "NEW SNAPSHOT");
    }

    match id {
        "1.21.4" => tr("СВІЖИЙ РЕЛІЗ", "СВЕЖИЙ РЕЛИЗ", "FRESH RELEASE"),
        "1.20.1" => tr("СТАБІЛЬНА", "СТАБИЛЬНАЯ", "STABLE"),
        "1.19.4" => tr("РЕЛІЗ", "РЕЛИЗ", "RELEASE"),
        "1.18.2" => "CAVES & CLIFFS".to_string(),
        "1.16.5" => tr("NETHER КЛАСИКА", "NETHER КЛАССИКА", "NETHER CLASSIC"),
        "1.12.2" => "FORGE LEGACY".to_string(),
        "1.8.9" => tr("PVP КЛАСИКА", "PVP КЛАССИКА", "PVP CLASSIC"),
        "1.8" => tr("PVP РЕЛІЗ", "PVP РЕЛИЗ", "PVP RELEASE"),
        "1.7.10" => tr("КЛАСИКА МОДІВ", "КЛАССИКА МОДОВ", "MODS CLASSIC"),
        "1.5.2" => "GOLDEN AGE".to_string(),
        "1.2.5" => tr("РЕТРО 1.2", "РЕТРО 1.2", "RETRO 1.2"),
        "1.0" => "RELEASE 1.0".to_string(),
        _ => match v_type {
            VersionType::Release => tr("РЕЛІЗ", "РЕЛИЗ", "RELEASE"),
            VersionType::Snapshot => tr("СНАПШОТ", "СНАПШОТ", "SNAPSHOT"),
            VersionType::OldBeta => "BETA".to_string(),
            VersionType::OldAlpha => "ALPHA".to_string(),
        },
    }
}

pub fn build_fallback_catalog(lang: &str) -> VersionCatalog {
    let latest_rel = "26.3";
    let latest_snap = "26.4-snapshot-8";
    let mut all = Vec::with_capacity(FALLBACK_RELEASES.len() + FALLBACK_SNAPSHOTS.len());
    for id in FALLBACK_RELEASES {
        all.push(UiVersionItem {
            version: (*id).to_string(),
            tag: get_version_tag(id, VersionType::Release, Some(latest_rel), Some(latest_snap), lang),
            version_type: VersionType::Release,
            is_snapshot: false,
            release_time: None,
        });
    }
    for id in FALLBACK_SNAPSHOTS {
        all.push(UiVersionItem {
            version: (*id).to_string(),
            tag: get_version_tag(id, VersionType::Snapshot, Some(latest_rel), Some(latest_snap), lang),
            version_type: VersionType::Snapshot,
            is_snapshot: true,
            release_time: None,
        });
    }
    finalize_catalog(all, latest_rel.to_string(), latest_snap.to_string(), lang)
}

fn finalize_catalog(
    mut all_versions: Vec<UiVersionItem>,
    latest_release: String,
    latest_snapshot: String,
    lang: &str,
) -> VersionCatalog {
    all_versions.sort_by_cached_key(|version| {
        std::cmp::Reverse(version.release_time.as_deref()
            .and_then(|time| chrono::DateTime::parse_from_rfc3339(time).ok()))
    });
    let mut seen = std::collections::HashSet::new();
    all_versions.retain(|item| seen.insert(item.version.clone()));
    let releases_count = all_versions
        .iter()
        .filter(|v| !v.is_snapshot && v.version_type == VersionType::Release)
        .count();
    let snapshots_count = all_versions
        .iter()
        .filter(|v| v.is_snapshot || v.version_type == VersionType::Snapshot)
        .count();
    let beta_alpha_count = all_versions
        .iter()
        .filter(|v| matches!(v.version_type, VersionType::OldBeta | VersionType::OldAlpha))
        .count();

    let by_id: HashMap<&str, &UiVersionItem> = all_versions
        .iter()
        .map(|v| (v.version.as_str(), v))
        .collect();

    let mut popular_versions = Vec::new();
    for id in POPULAR_VERSION_IDS {
        if let Some(found) = by_id.get(id) {
            popular_versions.push((*found).clone());
        } else {
            let v_type = if id.contains("snapshot") {
                VersionType::Snapshot
            } else {
                VersionType::Release
            };
            popular_versions.push(UiVersionItem {
                version: (*id).to_string(),
                tag: get_version_tag(id, v_type, Some(&latest_release), Some(&latest_snapshot), lang),
                version_type: v_type,
                is_snapshot: v_type == VersionType::Snapshot,
                release_time: None,
            });
        }
    }

    VersionCatalog {
        all_versions,
        popular_versions,
        latest_release,
        latest_snapshot,
        releases_count,
        snapshots_count,
        beta_alpha_count,
    }
}

impl VersionCatalog {
    /// Results retain the stable release-time order established by finalize_catalog.
    pub fn filtered(&self, query: &str, releases: bool, snapshots: bool, legacy: bool) -> Vec<&UiVersionItem> {
        let query = query.trim().to_lowercase();
        self.all_versions.iter()
            .filter(|item| match item.version_type {
                VersionType::Release => releases,
                VersionType::Snapshot => snapshots,
                VersionType::OldAlpha | VersionType::OldBeta => legacy,
            })
            .filter(|item| query.is_empty() || item.version.to_lowercase().contains(&query)
                || item.tag.to_lowercase().contains(&query))
            .collect()
    }
}

pub async fn fetch_version_catalog(cache_dir: &Path, lang: &str) -> VersionCatalog {
    let Ok(manifest) = crate::cache::get_cached_version_manifest(cache_dir).await else {
        return build_fallback_catalog(lang);
    };

    let latest_release = manifest
        .pointer("/latest/release")
        .and_then(|v| v.as_str())
        .unwrap_or("26.3")
        .to_string();
    let latest_snapshot = manifest
        .pointer("/latest/snapshot")
        .and_then(|v| v.as_str())
        .unwrap_or("26.4-snapshot-8")
        .to_string();

    let Some(arr) = manifest.get("versions").and_then(|v| v.as_array()) else {
        return build_fallback_catalog(lang);
    };
    if arr.is_empty() {
        return build_fallback_catalog(lang);
    }

    let mut all = Vec::with_capacity(arr.len());
    for entry in arr {
        let Some(id) = entry.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let raw_type = entry.get("type").and_then(|v| v.as_str()).unwrap_or("release");
        let v_type = VersionType::from_mojang_str(raw_type);
        let release_time = entry.get("releaseTime").and_then(|v| v.as_str()).map(str::to_string);
        all.push(UiVersionItem {
            version: id.to_string(),
            tag: get_version_tag(id, v_type, Some(&latest_release), Some(&latest_snapshot), lang),
            version_type: v_type,
            is_snapshot: v_type == VersionType::Snapshot,
            release_time,
        });
    }

    finalize_catalog(all, latest_release, latest_snapshot, lang)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_filter_combinations_use_utc_and_keep_undated_order() {
        use VersionType::*;
        let item = |id: &str, kind, time: &str| UiVersionItem {
            version: id.into(),
            version_type: kind,
            tag: if kind == OldAlpha { "Alpha".into() } else { "".into() },
            is_snapshot: kind == Snapshot,
            release_time: (!time.is_empty()).then(|| time.to_owned()),
        };
        let cat = finalize_catalog(vec![
            item("b", OldBeta, ""),
            item("s", Snapshot, "2026-05-01T01:00:00+03:00"),
            item("a", OldAlpha, "unknown"),
            item("r", Release, "2026-04-30T23:00:00Z"),
            item("r", Release, ""),
        ], "r".into(), "s".into(), "en");
        for (mask, ids) in (1..=7).zip(["r", "s", "rs", "ba", "rba", "sba", "rsba"]) {
            let actual: String = cat.filtered("", mask & 1 > 0, mask & 2 > 0, mask & 4 > 0)
                .iter().map(|v| v.version.as_str()).collect();
            assert_eq!(actual, ids);
        }
        assert_eq!(cat.filtered(" ALPHA ", false, false, true)[0].version, "a");
    }

    #[test]
    fn fallback_has_103_releases_and_popular() {
        let cat = build_fallback_catalog("ru");
        assert_eq!(cat.releases_count, 103);
        assert_eq!(cat.snapshots_count, 20);
        assert_eq!(cat.popular_versions.len(), POPULAR_VERSION_IDS.len());
        assert_eq!(cat.popular_versions[0].tag, "ПОСЛЕДНИЙ РЕЛИЗ");
        assert_eq!(
            get_version_tag("1.12.2", VersionType::Release, None, None, "en"),
            "FORGE LEGACY"
        );
    }
}
