use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use futures_util::future::{BoxFuture, FutureExt, Shared};
use omega_core::catalog::{search_catalog, CatalogItem, CatalogSearchParams};
use omega_core::instances_edit::InstalledInstanceContent;
use tokio::sync::Semaphore;

pub const ROW_ITEMS: u32 = 2;
const BLOCK_ITEMS: u32 = 16;
const RESERVE_ITEMS: u32 = 6;
pub const ICON_JOBS: usize = 4;

type Block = Arc<[CatalogItem]>;
type BlockRequest = Shared<BoxFuture<'static, Result<Block, String>>>;

#[derive(Default)]
struct Blocks {
    requests: HashMap<u32, BlockRequest>,
}

impl Blocks {
    fn retain_near(&mut self, centre: u32) {
        self.requests
            .retain(|offset, _| offset.abs_diff(centre) <= BLOCK_ITEMS);
    }
}

type Installed = (String, Option<Arc<InstalledInstanceContent>>);

pub struct CatalogFeed {
    blocks: Mutex<Blocks>,
    generation: AtomicU64,
    window: AtomicU64,
    installed: Mutex<Option<Installed>>,
    pub icon_slots: Semaphore,
}

impl Default for CatalogFeed {
    fn default() -> Self {
        Self {
            blocks: Mutex::new(Blocks::default()),
            generation: AtomicU64::new(0),
            window: AtomicU64::new(0),
            installed: Mutex::new(None),
            icon_slots: Semaphore::new(ICON_JOBS),
        }
    }
}

impl CatalogFeed {
    pub fn reset(&self) -> u64 {
        let mut blocks = self.blocks.lock().unwrap();
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        blocks.requests.clear();
        self.set_window(0, 0);
        generation
    }

    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub fn set_window(&self, start: u32, end: u32) {
        self.window
            .store((u64::from(start) << 32) | u64::from(end), Ordering::Relaxed);
    }

    pub fn wants_icon(&self, generation: u64, index: u32) -> bool {
        let window = self.window.load(Ordering::Relaxed);
        self.generation() == generation && ((window >> 32) as u32..window as u32).contains(&index)
    }

    pub fn set_installed(&self, id: String, files: Option<InstalledInstanceContent>) {
        *self.installed.lock().unwrap() = Some((id, files.map(Arc::new)));
    }

    pub fn installed(&self, id: &str) -> Option<Arc<InstalledInstanceContent>> {
        self.installed
            .lock()
            .unwrap()
            .as_ref()
            .filter(|(active, _)| active == id)
            .and_then(|(_, files)| files.clone())
    }

    async fn block(
        &self,
        generation: u64,
        params: &CatalogSearchParams,
        offset: u32,
        centre: u32,
    ) -> Result<Block, String> {
        let request = {
            let mut blocks = self.blocks.lock().unwrap();
            if self.generation() != generation {
                return Err("Catalog query changed".into());
            }
            blocks.retain_near(centre);
            blocks
                .requests
                .entry(offset)
                .or_insert_with(|| {
                    let mut params = params.clone();
                    params.offset = offset;
                    params.limit = BLOCK_ITEMS;
                    async move { search_catalog(&params).await.map(Arc::from) }
                        .boxed()
                        .shared()
                })
                .clone()
        };
        let result = request.clone().await;
        if result.is_err() {
            let mut blocks = self.blocks.lock().unwrap();
            if self.generation() == generation
                && blocks
                    .requests
                    .get(&offset)
                    .is_some_and(|cached| cached.ptr_eq(&request))
            {
                blocks.requests.remove(&offset);
            }
        }
        result
    }

    pub async fn slice(
        self: &Arc<Self>,
        generation: u64,
        params: &CatalogSearchParams,
        start: u32,
        count: u32,
        going_up: bool,
    ) -> Result<(Vec<CatalogItem>, bool), String> {
        let mut offset = start;
        let mut items = Vec::with_capacity(count as usize);
        let has_more = loop {
            let block_offset = offset / BLOCK_ITEMS * BLOCK_ITEMS;
            let block = self
                .block(generation, params, block_offset, block_offset)
                .await?;
            let local = (offset - block_offset) as usize;
            let take = (count as usize - items.len()).min(block.len().saturating_sub(local));
            if take > 0 {
                items.extend_from_slice(&block[local..local + take]);
                offset += take as u32;
            }
            let reached_end = block.len() < BLOCK_ITEMS as usize && local + take >= block.len();
            if reached_end || items.len() == count as usize || take == 0 {
                break !reached_end && take > 0;
            }
        };

        if let Some((next, centre)) = reserve_block(start, offset, going_up, has_more) {
            let feed = Arc::clone(self);
            let params = params.clone();
            tokio::spawn(async move {
                let _ = feed.block(generation, &params, next, centre).await;
            });
        }
        Ok((items, has_more))
    }
}

fn reserve_block(start: u32, end: u32, going_up: bool, has_more: bool) -> Option<(u32, u32)> {
    if going_up {
        let centre = start / BLOCK_ITEMS * BLOCK_ITEMS;
        (centre >= BLOCK_ITEMS && start - centre <= RESERVE_ITEMS)
            .then(|| (centre - BLOCK_ITEMS, centre))
    } else if has_more && end > start {
        let centre = (end - 1) / BLOCK_ITEMS * BLOCK_ITEMS;
        let next = centre + BLOCK_ITEMS;
        (next - end <= RESERVE_ITEMS).then_some((next, centre))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reserves_only_the_near_edge_in_the_direction_of_travel() {
        assert_eq!(reserve_block(0, 8, false, true), None);
        assert_eq!(reserve_block(8, 10, false, true), Some((16, 0)));
        assert_eq!(reserve_block(14, 16, false, true), Some((16, 0)));
        assert_eq!(reserve_block(16, 18, true, true), Some((0, 16)));
        assert_eq!(reserve_block(24, 26, true, true), None);
        assert_eq!(reserve_block(8, 10, false, false), None);
    }

    #[tokio::test]
    async fn reads_cached_rows_in_both_directions_and_stops_at_a_partial_row() {
        use omega_core::catalog::{CatalogSort, CatalogSource, CatalogTab};

        fn items(range: std::ops::Range<u32>) -> Block {
            range
                .map(|index| CatalogItem {
                    id: index.to_string(),
                    title: index.to_string(),
                    author: String::new(),
                    desc: String::new(),
                    downloads: 0,
                    downloads_formatted: String::new(),
                    loaders: Vec::new(),
                    icon_url: None,
                    icon_fallback: String::new(),
                    source: CatalogSource::Modrinth,
                    project_type: CatalogTab::Mods,
                    slug: None,
                })
                .collect::<Vec<_>>()
                .into()
        }

        let feed = Arc::new(CatalogFeed::default());
        let generation = feed.reset();
        feed.blocks.lock().unwrap().requests.extend([
            (
                0,
                futures_util::future::ready(Ok(items(0..16)))
                    .boxed()
                    .shared(),
            ),
            (
                16,
                futures_util::future::ready(Ok(items(16..19)))
                    .boxed()
                    .shared(),
            ),
        ]);
        let params = CatalogSearchParams {
            source: CatalogSource::Modrinth,
            tab: CatalogTab::Mods,
            query: String::new(),
            loader: String::new(),
            sort: CatalogSort::Popular,
            limit: ROW_ITEMS,
            offset: 0,
        };
        for (offset, reverse, ids, more) in [
            (14, false, vec!["14", "15"], true),
            (16, true, vec!["16", "17"], true),
            (18, false, vec!["18"], false),
        ] {
            let (row, has_more) = feed
                .slice(generation, &params, offset, ROW_ITEMS, reverse)
                .await
                .unwrap();
            assert_eq!(
                row.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
                ids
            );
            assert_eq!(has_more, more);
        }
    }

    #[test]
    fn icon_work_expires_when_its_row_leaves_the_window_or_query_changes() {
        let feed = CatalogFeed::default();
        let generation = feed.reset();
        feed.set_window(0, 12);
        assert!(feed.wants_icon(generation, 1));
        feed.set_window(2, 14);
        assert!(!feed.wants_icon(generation, 1));
        assert!(feed.wants_icon(generation, 2));
        let next = feed.reset();
        feed.set_window(0, 12);
        assert!(!feed.wants_icon(generation, 2));
        assert!(feed.wants_icon(next, 2));
    }
}
