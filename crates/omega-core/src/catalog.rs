use serde::{Deserialize, Serialize};
use serde_json::Value;

const MODRINTH_API: &str = "https://api.modrinth.com/v2";
const CURSEFORGE_API: &str = "https://api.curseforge.com/v1";
const CURSEFORGE_KEY: &str = "$2a$10$bL4bIL5pUWqfcO7KQtnMReakwtfHbNKh6v1uTpKlzhwoueEJQnPnm";
const MINECRAFT_GAME_ID: u32 = 432;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogSource {
    Modrinth,
    CurseForge,
}

impl CatalogSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Modrinth => "Modrinth",
            Self::CurseForge => "CurseForge",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        if s.eq_ignore_ascii_case("curseforge") {
            Self::CurseForge
        } else {
            Self::Modrinth
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogTab {
    Mods,
    Shaders,
    Textures,
    Modpacks,
}

impl CatalogTab {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mods => "mods",
            Self::Shaders => "shaders",
            Self::Textures => "tex",
            Self::Modpacks => "modpacks",
        }
    }

    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "shaders" | "shader" => Self::Shaders,
            "tex" | "textures" | "resourcepack" | "resourcepacks" => Self::Textures,
            "modpacks" | "modpack" => Self::Modpacks,
            _ => Self::Mods,
        }
    }

    pub fn icon_fallback(self) -> &'static str {
        match self {
            Self::Modpacks => "cube",
            Self::Mods => "layers",
            Self::Shaders => "sun",
            Self::Textures => "compass",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CatalogSort {
    Popular,
    Relevance,
    Updated,
}

impl CatalogSort {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "n" | "relevance" => Self::Relevance,
            "new" | "updated" => Self::Updated,
            _ => Self::Popular,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub id: String,
    pub title: String,
    pub author: String,
    pub desc: String,
    pub downloads: u64,
    pub downloads_formatted: String,
    pub loaders: Vec<String>,
    pub icon_url: Option<String>,
    pub icon_fallback: String,
    pub source: CatalogSource,
    pub project_type: CatalogTab,
    pub slug: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CatalogSearchParams {
    pub source: CatalogSource,
    pub tab: CatalogTab,
    pub query: String,
    pub loader: String,
    pub sort: CatalogSort,
    pub limit: u32,
    pub offset: u32,
}

impl Default for CatalogSearchParams {
    fn default() -> Self {
        Self {
            source: CatalogSource::Modrinth,
            tab: CatalogTab::Mods,
            query: String::new(),
            loader: String::new(),
            sort: CatalogSort::Popular,
            limit: 15,
            offset: 0,
        }
    }
}

pub fn format_downloads(num: u64) -> String {
    if num >= 1_000_000_000 {
        format!("{:.1}B", num as f64 / 1_000_000_000.0)
    } else if num >= 1_000_000 {
        format!("{:.1}M", num as f64 / 1_000_000.0)
    } else if num >= 1_000 {
        format!("{:.1}K", num as f64 / 1_000.0)
    } else {
        num.to_string()
    }
}

pub async fn search_catalog(params: &CatalogSearchParams) -> Result<Vec<CatalogItem>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("OmegaLauncher/2.0 (Native Rust)")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    match params.source {
        CatalogSource::Modrinth => search_modrinth(&client, params).await,
        CatalogSource::CurseForge => search_curseforge(&client, params).await,
    }
}

async fn search_modrinth(
    client: &reqwest::Client,
    params: &CatalogSearchParams,
) -> Result<Vec<CatalogItem>, String> {
    let project_type = match params.tab {
        CatalogTab::Modpacks => "modpack",
        CatalogTab::Mods => "mod",
        CatalogTab::Shaders => "shader",
        CatalogTab::Textures => "resourcepack",
    };

    let mut facets = vec![format!("[\"project_type:{project_type}\"]")];
    if !params.loader.trim().is_empty()
        && matches!(params.tab, CatalogTab::Mods | CatalogTab::Modpacks)
    {
        facets.push(format!("[\"categories:{}\"]", params.loader.trim().to_lowercase()));
    }

    let index = match params.sort {
        CatalogSort::Popular => "downloads",
        CatalogSort::Relevance => {
            if params.query.trim().is_empty() {
                "downloads"
            } else {
                "relevance"
            }
        }
        CatalogSort::Updated => "updated",
    };

    let facets_raw = format!("[{}]", facets.join(","));
    let url = format!(
        "{MODRINTH_API}/search?query={}&facets={}&index={index}&limit={}&offset={}",
        urlencoding::encode(params.query.trim()),
        urlencoding::encode(&facets_raw),
        params.limit.max(1),
        params.offset
    );

    let json: Value = crate::util::get_json(client, &url).await?;
    let hits = json.get("hits").and_then(|v| v.as_array()).cloned().unwrap_or_default();

    let items = hits
        .into_iter()
        .map(|hit| {
            let categories: Vec<String> = hit
                .get("categories")
                .and_then(|c| c.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();

            let mut loaders: Vec<String> = categories
                .iter()
                .filter(|c| matches!(c.to_lowercase().as_str(), "fabric" | "forge" | "neoforge" | "quilt"))
                .map(|c| {
                    if c.eq_ignore_ascii_case("neoforge") {
                        "NeoForge".to_string()
                    } else {
                        let mut chars = c.chars();
                        match chars.next() {
                            Some(first) => first.to_uppercase().to_string() + chars.as_str(),
                            None => String::new(),
                        }
                    }
                })
                .collect();

            if loaders.is_empty() {
                match params.tab {
                    CatalogTab::Shaders => loaders.push("Iris".to_string()),
                    CatalogTab::Textures => loaders.push("Vanilla".to_string()),
                    _ => loaders.push("Java".to_string()),
                }
            }

            let downloads = hit.get("downloads").and_then(|d| d.as_u64()).unwrap_or(0);
            let slug = hit.get("slug").and_then(|s| s.as_str()).map(str::to_string);
            let id = hit
                .get("project_id")
                .and_then(|s| s.as_str())
                .map(str::to_string)
                .or_else(|| slug.clone())
                .unwrap_or_default();

            CatalogItem {
                id,
                title: hit
                    .get("title")
                    .and_then(|s| s.as_str())
                    .map(str::to_string)
                    .or_else(|| slug.clone())
                    .unwrap_or_else(|| "Untitled".to_string()),
                author: hit
                    .get("author")
                    .and_then(|s| s.as_str())
                    .unwrap_or("Unknown")
                    .to_string(),
                desc: hit
                    .get("description")
                    .and_then(|s| s.as_str())
                    .unwrap_or("")
                    .to_string(),
                downloads,
                downloads_formatted: format_downloads(downloads),
                loaders,
                icon_url: hit
                    .get("icon_url")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
                icon_fallback: params.tab.icon_fallback().to_string(),
                source: CatalogSource::Modrinth,
                project_type: params.tab,
                slug,
            }
        })
        .collect();

    Ok(items)
}

async fn search_curseforge(
    client: &reqwest::Client,
    params: &CatalogSearchParams,
) -> Result<Vec<CatalogItem>, String> {
    let class_id = match params.tab {
        CatalogTab::Modpacks => 4471,
        CatalogTab::Mods => 6,
        CatalogTab::Shaders => 6552,
        CatalogTab::Textures => 12,
    };

    let mut query_parts = vec![
        format!("gameId={MINECRAFT_GAME_ID}"),
        format!("classId={class_id}"),
        format!("pageSize={}", params.limit.max(1)),
        format!("index={}", params.offset),
    ];

    let trimmed_q = params.query.trim();
    if !trimmed_q.is_empty() {
        query_parts.push(format!("searchFilter={}", urlencoding::encode(trimmed_q)));
    }

    if !params.loader.trim().is_empty()
        && matches!(params.tab, CatalogTab::Mods | CatalogTab::Modpacks)
    {
        let loader_id = match params.loader.trim().to_lowercase().as_str() {
            "forge" => Some(1),
            "fabric" => Some(4),
            "quilt" => Some(5),
            "neoforge" => Some(6),
            _ => None,
        };
        if let Some(lid) = loader_id {
            query_parts.push(format!("modLoaderType={lid}"));
        }
    }

    match params.sort {
        CatalogSort::Popular => {
            query_parts.push("sortField=2".to_string());
            query_parts.push("sortOrder=desc".to_string());
        }
        CatalogSort::Relevance => {
            let sf = if trimmed_q.is_empty() { "4" } else { "1" };
            query_parts.push(format!("sortField={sf}"));
            query_parts.push("sortOrder=asc".to_string());
        }
        CatalogSort::Updated => {
            query_parts.push("sortField=3".to_string());
            query_parts.push("sortOrder=desc".to_string());
        }
    }

    let url = format!("{CURSEFORGE_API}/mods/search?{}", query_parts.join("&"));
    let res = client
        .get(&url)
        .header("Accept", "application/json")
        .header("x-api-key", CURSEFORGE_KEY)
        .send()
        .await
        .map_err(|e| format!("CurseForge request failed: {e}"))?;

    if !res.status().is_success() {
        return Err(format!("CurseForge API error: {}", res.status()));
    }

    let json: Value = res.json().await.map_err(|e| format!("CurseForge JSON error: {e}"))?;
    let data = json.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();

    let items = data
        .into_iter()
        .map(|m| {
            let mut loaders: Vec<String> = Vec::new();
            if let Some(indexes) = m.get("latestFilesIndexes").and_then(|v| v.as_array()) {
                for item in indexes {
                    let lid = item.get("modLoader").and_then(|v| v.as_u64()).unwrap_or(0);
                    let name = match lid {
                        1 => Some("Forge"),
                        4 => Some("Fabric"),
                        5 => Some("Quilt"),
                        6 => Some("NeoForge"),
                        _ => None,
                    };
                    if let Some(n) = name {
                        if !loaders.iter().any(|x| x == n) {
                            loaders.push(n.to_string());
                        }
                    }
                }
            }
            if loaders.is_empty() {
                match params.tab {
                    CatalogTab::Shaders => {
                        loaders.push("Iris".to_string());
                        loaders.push("OptiFine".to_string());
                    }
                    CatalogTab::Textures => loaders.push("Vanilla".to_string()),
                    _ => loaders.push("Java".to_string()),
                }
            }

            let author = m
                .get("authors")
                .and_then(|a| a.as_array())
                .and_then(|a| a.first())
                .and_then(|a| a.get("name"))
                .and_then(|n| n.as_str())
                .unwrap_or("Unknown")
                .to_string();

            let icon_url = m
                .pointer("/logo/thumbnailUrl")
                .or_else(|| m.pointer("/logo/url"))
                .and_then(|u| u.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let downloads = m.get("downloadCount").and_then(|d| d.as_u64()).unwrap_or(0);

            CatalogItem {
                id: m.get("id").and_then(|v| v.as_u64()).unwrap_or(0).to_string(),
                title: m
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Untitled")
                    .to_string(),
                author,
                desc: m
                    .get("summary")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
                downloads,
                downloads_formatted: format_downloads(downloads),
                loaders,
                icon_url,
                icon_fallback: params.tab.icon_fallback().to_string(),
                source: CatalogSource::CurseForge,
                project_type: params.tab,
                slug: m.get("slug").and_then(|v| v.as_str()).map(str::to_string),
            }
        })
        .collect();

    Ok(items)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_download_counts() {
        assert_eq!(format_downloads(450), "450");
        assert_eq!(format_downloads(12_500), "12.5K");
        assert_eq!(format_downloads(3_400_000), "3.4M");
        assert_eq!(format_downloads(1_200_000_000), "1.2B");
    }
}
