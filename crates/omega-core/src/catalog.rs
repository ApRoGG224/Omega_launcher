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
    Downloads,
    Followers,
    Published,
    Updated,
}

impl CatalogSort {
    pub fn from_str_lossy(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "r" | "n" | "relevance" => Self::Relevance,
            "downloads" => Self::Downloads,
            "followers" => Self::Followers,
            "published" => Self::Published,
            "u" | "new" | "updated" => Self::Updated,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogVersionItem {
    pub id: String,
    pub name: String,
    pub version_number: String,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub version_type: String,
    pub downloads_formatted: String,
    pub published_date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogProjectDetails {
    pub id: String,
    pub title: String,
    pub author: String,
    pub desc: String,
    pub body: String,
    pub downloads_formatted: String,
    pub icon_url: Option<String>,
    pub source: CatalogSource,
    pub project_type: CatalogTab,
    pub loaders: Vec<String>,
    pub versions: Vec<CatalogVersionItem>,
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
            sort: CatalogSort::Relevance,
            limit: 10,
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

#[derive(Debug, Default)]
pub struct CatalogPage {
    pub items: Vec<CatalogItem>,
    pub total: u32,
}

pub async fn search_catalog(params: &CatalogSearchParams) -> Result<Vec<CatalogItem>, String> {
    Ok(search_catalog_page(params).await?.items)
}

// CurseForge limits index + pageSize to 10,000, and each request to 50 items.
fn curseforge_ranges(offset: u32, limit: u32) -> impl Iterator<Item = (u32, u32)> {
    let end = offset.saturating_add(limit.clamp(1, 100)).min(10_000);
    (offset..end).step_by(50).map(move |start| (start, (end - start).min(50)))
}

pub async fn search_catalog_page(params: &CatalogSearchParams) -> Result<CatalogPage, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("OmegaLauncher/2.0 (Native Rust)")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    let mut page = match params.source {
        CatalogSource::Modrinth => search_modrinth(&client, params).await,
        CatalogSource::CurseForge => {
            let mut ranges = curseforge_ranges(params.offset, params.limit);
            let Some((offset, limit)) = ranges.next() else {
                return Ok(CatalogPage::default());
            };
            let first = CatalogSearchParams { offset, limit, ..params.clone() };
            if let Some((offset, limit)) = ranges.next() {
                let second = CatalogSearchParams { offset, limit, ..params.clone() };
                let (mut page, tail) = tokio::try_join!(
                    search_curseforge(&client, &first),
                    search_curseforge(&client, &second)
                )?;
                page.items.extend(tail.items);
                Ok(page)
            } else {
                search_curseforge(&client, &first).await
            }
        }
    }?;
    // Provider rankings can lag behind the counts displayed on individual projects.
    if params.sort == CatalogSort::Downloads {
        page.items.sort_by_key(|item| std::cmp::Reverse(item.downloads));
    }
    Ok(page)
}

async fn search_modrinth(
    client: &reqwest::Client,
    params: &CatalogSearchParams,
) -> Result<CatalogPage, String> {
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
        CatalogSort::Popular | CatalogSort::Downloads => "downloads",
        CatalogSort::Relevance => "relevance",
        CatalogSort::Followers => "follows",
        CatalogSort::Published => "newest",
        CatalogSort::Updated => "updated",
    };

    let facets_raw = format!("[{}]", facets.join(","));
    let url = format!(
        "{MODRINTH_API}/search?query={}&facets={}&index={index}&limit={}&offset={}",
        urlencoding::encode(params.query.trim()),
        urlencoding::encode(&facets_raw),
        params.limit.clamp(1, 100),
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

    let total = json["total_hits"].as_u64().ok_or("Missing Modrinth total_hits")?;
    Ok(CatalogPage { items, total: total.min(i32::MAX as u64) as u32 })
}

async fn search_curseforge(
    client: &reqwest::Client,
    params: &CatalogSearchParams,
) -> Result<CatalogPage, String> {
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

    // Leave the default ranking to the provider when searching by relevance.
    let field = match params.sort {
        CatalogSort::Relevance => None,
        CatalogSort::Popular | CatalogSort::Followers => Some(2),
        CatalogSort::Downloads => Some(6),
        CatalogSort::Published => Some(11),
        CatalogSort::Updated => Some(3),
    };
    if let Some(field) = field {
        query_parts.push(format!("sortField={field}"));
        query_parts.push("sortOrder=desc".into());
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

    let total = json["pagination"]["totalCount"].as_u64().ok_or("Missing CurseForge totalCount")?;
    Ok(CatalogPage { items, total: total.min(10_000) as u32 })
}

/// Fetches full project details (description/body) and up to 40 releases/files from Modrinth or CurseForge.
pub async fn fetch_catalog_project_details(
    source: CatalogSource,
    project_id: &str,
    project_type: CatalogTab,
) -> Result<CatalogProjectDetails, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("OmegaLauncher/2.0 (Native Rust)")
        .build()
        .map_err(|e| format!("HTTP client error: {e}"))?;

    match source {
        CatalogSource::Modrinth => {
            let proj_url = format!("{MODRINTH_API}/project/{}", urlencoding::encode(project_id));
            let vers_url = format!("{MODRINTH_API}/project/{}/version", urlencoding::encode(project_id));
            let (proj_res, vers_res) = tokio::join!(
                crate::util::get_json::<Value>(&client, &proj_url),
                crate::util::get_json::<Vec<Value>>(&client, &vers_url),
            );
            let proj = proj_res?;
            let vers_arr = vers_res.unwrap_or_default();

            let title = proj.get("title").and_then(|v| v.as_str()).unwrap_or(project_id).to_string();
            let desc = proj.get("description").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let body = format_project_markdown(proj.get("body").and_then(Value::as_str).unwrap_or(""));
            let downloads = proj.get("downloads").and_then(|v| v.as_u64()).unwrap_or(0);
            let icon_url = proj
                .get("icon_url")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let loaders = proj
                .get("loaders")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|x| x.as_str().map(str::to_string))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let versions = vers_arr
                .into_iter()
                .take(40)
                .filter_map(|v| {
                    let id = v.get("id").and_then(|x| x.as_str())?.to_string();
                    let name = v
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&id)
                        .to_string();
                    let version_number = v
                        .get("version_number")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&name)
                        .to_string();
                    let game_versions = v
                        .get("game_versions")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|g| g.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let v_loaders = v
                        .get("loaders")
                        .and_then(|x| x.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|l| l.as_str().map(str::to_string))
                                .collect()
                        })
                        .unwrap_or_default();
                    let version_type = v
                        .get("version_type")
                        .and_then(|x| x.as_str())
                        .unwrap_or("release")
                        .to_string();
                    let dl = v.get("downloads").and_then(|x| x.as_u64()).unwrap_or(0);
                    let published_date = v
                        .get("date_published")
                        .and_then(|x| x.as_str())
                        .map(|s| s.chars().take(10).collect::<String>())
                        .unwrap_or_default();
                    Some(CatalogVersionItem {
                        id,
                        name,
                        version_number,
                        game_versions,
                        loaders: v_loaders,
                        version_type,
                        downloads_formatted: format_downloads(dl),
                        published_date,
                    })
                })
                .collect();

            Ok(CatalogProjectDetails {
                id: project_id.to_string(),
                title,
                author: String::new(),
                desc,
                body,
                downloads_formatted: format_downloads(downloads),
                icon_url,
                source,
                project_type,
                loaders,
                versions,
            })
        }
        CatalogSource::CurseForge => {
            let mod_url = format!("{CURSEFORGE_API}/mods/{}", urlencoding::encode(project_id));
            let files_url = format!("{CURSEFORGE_API}/mods/{}/files?pageSize=40", urlencoding::encode(project_id));
            let desc_url = format!("{CURSEFORGE_API}/mods/{}/description", urlencoding::encode(project_id));

            let (mod_res, files_res, desc_res) = tokio::join!(
                client.get(&mod_url).header("Accept", "application/json").header("x-api-key", CURSEFORGE_KEY).send(),
                client.get(&files_url).header("Accept", "application/json").header("x-api-key", CURSEFORGE_KEY).send(),
                client.get(&desc_url).header("Accept", "application/json").header("x-api-key", CURSEFORGE_KEY).send(),
            );

            let mod_json: Value = mod_res
                .map_err(|e| format!("CurseForge error: {e}"))?
                .json()
                .await
                .map_err(|e| format!("CurseForge JSON error: {e}"))?;
            let files_json: Value = match files_res {
                Ok(r) => r.json().await.unwrap_or(Value::Null),
                Err(_) => Value::Null,
            };
            let desc_json: Value = match desc_res {
                Ok(r) => r.json().await.unwrap_or(Value::Null),
                Err(_) => Value::Null,
            };

            let data = mod_json.get("data").unwrap_or(&mod_json);
            let title = data.get("name").and_then(|v| v.as_str()).unwrap_or(project_id).to_string();
            let desc = data.get("summary").and_then(|v| v.as_str()).unwrap_or("").to_string();
            let raw_body = desc_json.get("data").and_then(|v| v.as_str()).unwrap_or("");
            let mut text = String::new();
            append_html_text(&mut text, raw_body);
            let body = normalize_description(&text);
            let downloads = data.get("downloadCount").and_then(|v| v.as_u64()).unwrap_or(0);
            let author = data
                .pointer("/authors/0/name")
                .and_then(|v| v.as_str())
                .unwrap_or("Unknown")
                .to_string();
            let icon_url = data
                .pointer("/logo/thumbnailUrl")
                .or_else(|| data.pointer("/logo/url"))
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(str::to_string);

            let files_arr = files_json
                .get("data")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();

            let versions = files_arr
                .into_iter()
                .take(40)
                .filter_map(|f| {
                    let id = f.get("id").and_then(|x| x.as_u64())?.to_string();
                    let name = f
                        .get("displayName")
                        .or_else(|| f.get("fileName"))
                        .and_then(|x| x.as_str())
                        .unwrap_or(&id)
                        .to_string();
                    let version_number = f
                        .get("fileName")
                        .and_then(|x| x.as_str())
                        .unwrap_or(&name)
                        .to_string();
                    let mut game_versions = Vec::new();
                    let mut v_loaders = Vec::new();
                    if let Some(gvs) = f.get("gameVersions").and_then(|x| x.as_array()) {
                        for gv in gvs {
                            if let Some(s) = gv.as_str() {
                                if matches!(s.to_lowercase().as_str(), "fabric" | "forge" | "neoforge" | "quilt") {
                                    v_loaders.push(s.to_string());
                                } else {
                                    game_versions.push(s.to_string());
                                }
                            }
                        }
                    }
                    let version_type = match f.get("releaseType").and_then(|x| x.as_u64()).unwrap_or(1) {
                        2 => "beta",
                        3 => "alpha",
                        _ => "release",
                    }
                    .to_string();
                    let dl = f.get("downloadCount").and_then(|x| x.as_u64()).unwrap_or(0);
                    let published_date = f
                        .get("fileDate")
                        .and_then(|x| x.as_str())
                        .map(|s| s.chars().take(10).collect::<String>())
                        .unwrap_or_default();
                    Some(CatalogVersionItem {
                        id,
                        name,
                        version_number,
                        game_versions,
                        loaders: v_loaders,
                        version_type,
                        downloads_formatted: format_downloads(dl),
                        published_date,
                    })
                })
                .collect();

            Ok(CatalogProjectDetails {
                id: project_id.to_string(),
                title,
                author,
                desc,
                body,
                downloads_formatted: format_downloads(downloads),
                icon_url,
                source,
                project_type,
                loaders: Vec::new(),
                versions,
            })
        }
    }
}

fn format_project_markdown(input: &str) -> String {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};

    let mut out = String::new();
    let mut html = String::new();
    let mut image_depth = 0;
    for event in Parser::new(input) {
        match event {
            Event::Start(Tag::Image { .. }) => image_depth += 1,
            Event::End(TagEnd::Image) => image_depth -= 1,
            _ if image_depth != 0 => {}
            Event::Text(text) | Event::Code(text) => out.push_str(&text),
            Event::Start(Tag::Item) => {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("• ");
            }
            Event::End(TagEnd::Item) if !out.ends_with('\n') => out.push('\n'),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::List(_))
            | Event::Rule => out.push_str("\n\n"),
            Event::SoftBreak => out.push(' '),
            Event::HardBreak => out.push('\n'),
            Event::InlineHtml(tag) => append_html_text(&mut out, &tag),
            Event::Html(line) => html.push_str(&line),
            Event::End(TagEnd::HtmlBlock) => {
                append_html_text(&mut out, &html);
                html.clear();
                out.push_str("\n\n");
            }
            _ => {}
        }
    }
    normalize_description(&out)
}

fn append_html_text(out: &mut String, mut input: &str) {
    let mut hidden_element = None;
    while let Some(start) = input.find('<') {
        if hidden_element.is_none() {
            append_html_entities(out, &input[..start]);
        }
        input = &input[start..];
        if let Some(comment) = input.strip_prefix("<!--") {
            input = comment.split_once("-->").map_or("", |(_, rest)| rest);
            continue;
        }

        let mut quote = None;
        let Some(end) = input.find(|ch| match (quote, ch) {
            (Some(mark), ch) if mark == ch => {
                quote = None;
                false
            }
            (None, '\'' | '"') => {
                quote = Some(ch);
                false
            }
            (None, '>') => true,
            _ => false,
        }) else {
            break;
        };
        let tag = input[1..end].trim();
        let name = tag
            .trim_start_matches('/')
            .split(|ch: char| ch.is_whitespace() || ch == '/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        input = &input[end + 1..];
        if let Some(hidden) = hidden_element {
            if tag.starts_with('/') && name == hidden {
                hidden_element = None;
            }
            continue;
        }
        match (tag.starts_with('/'), name.as_str()) {
            (false, "script" | "style") => hidden_element = Some(if name == "script" {
                "script"
            } else {
                "style"
            }),
            (false, "li") => out.push_str("\n• "),
            (_, "br") | (true, "li") => out.push('\n'),
            (_, "p" | "div" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "ul" | "ol") => {
                out.push_str("\n\n");
            }
            _ => {}
        }
    }
    if hidden_element.is_none() {
        append_html_entities(out, input);
    }
}

fn append_html_entities(out: &mut String, text: &str) {
    let text = text
        .replace(['\n', '\r'], " ")
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&amp;", "&");
    out.push_str(&text);
}

fn normalize_description(text: &str) -> String {
    let mut out = String::new();
    let mut paragraph_break = false;
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            paragraph_break = true;
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
            if paragraph_break {
                out.push('\n');
            }
        }
        paragraph_break = false;
        out.push_str(&line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_sort_codes_select_distinct_orders() {
        assert_eq!(CatalogSort::from_str_lossy("r"), CatalogSort::Relevance);
        assert_eq!(CatalogSort::from_str_lossy("u"), CatalogSort::Updated);
    }

    #[test]
    fn curseforge_pages_respect_both_api_limits() {
        let ranges = |offset, limit| curseforge_ranges(offset, limit).collect::<Vec<_>>();
        assert_eq!(ranges(0, 10), [(0, 10)]);
        assert_eq!(ranges(100, 100), [(100, 50), (150, 50)]);
        assert_eq!(ranges(9990, 15), [(9990, 10)]);
        assert!(ranges(10000, 10).is_empty());
    }

    #[test]
    fn formats_download_counts() {
        assert_eq!(format_downloads(450), "450");
        assert_eq!(format_downloads(12_500), "12.5K");
        assert_eq!(format_downloads(3_400_000), "3.4M");
        assert_eq!(format_downloads(1_200_000_000), "1.2B");
    }

    #[test]
    fn strips_basic_html_from_curseforge_descriptions() {
        let html = "<p>Hello&nbsp;<b>World</b> &amp; &quot;Craft&quot;</p><p>Next line<br>New line</p>";
        let mut text = String::new();
        append_html_text(&mut text, html);
        assert_eq!(normalize_description(&text), "Hello World & \"Craft\"\n\nNext line\nNew line");
    }

    #[test]
    fn formats_modrinth_descriptions_with_html_badges_and_markdown() {
        let body = "# Features\n\n<a href=\"https://example.org\"><img alt=\"Badge\" src=\"x\"></a>\n<br>\n\n\
            Change menus with **themes**. Read the [guide](https://example.org).\n\n\
            [![Badge](https://example.org/badge)](https://example.org/)\n\n\
            - First feature\n- Second feature\n\n\
            <p>HTML with <b>formatting</b> and <a title=\"1 > 0\">links</a>.</p>";
        assert_eq!(
            format_project_markdown(body),
            "Features\n\nChange menus with themes. Read the guide.\n\n• First feature\n• Second feature\n\nHTML with formatting and links.",
        );
    }
}
