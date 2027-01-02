use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use omega_core::instances_edit::InstalledInstanceContent;
use tokio::sync::Semaphore;

pub const ICON_JOBS: usize = 4;

type Installed = (String, Option<Arc<InstalledInstanceContent>>);

pub struct CatalogFeed {
    generation: AtomicU64,
    window: AtomicU64,
    installed: Mutex<Option<Installed>>,
    pub icon_slots: Semaphore,
}

impl Default for CatalogFeed {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            window: AtomicU64::new(0),
            installed: Mutex::new(None),
            icon_slots: Semaphore::new(ICON_JOBS),
        }
    }
}

impl CatalogFeed {
    pub fn reset(&self) -> u64 {
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
