use crate::config::SharesConfig;
use crate::db::{CachedAudioMeta, Database, ShareCacheUpsert};
use crate::metrics::Metrics;
use anyhow::Result;
use chrono::{DateTime, Utc};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use soulseek_rs::shares::{SharedFile, Shares, probe_audio};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, UNIX_EPOCH};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const PART_SUFFIX: &str = ".part";

#[derive(Debug, Clone, Serialize)]
pub struct ShareSummary {
    pub roots: Vec<String>,
    pub files: u32,
    pub folders: u32,
    pub total_bytes: u64,
    pub last_sync: Option<String>,
    pub watching: bool,
    pub inotify_events: u64,
    pub resyncs: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareSearchPage {
    pub total: usize,
    pub page: usize,
    pub per_page: usize,
    pub files: Vec<ShareFileDto>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShareFileDto {
    pub virtual_path: String,
    pub size: u64,
    pub attributes: Vec<(u32, u32)>,
}

#[derive(Clone)]
struct RootSpec {
    path: PathBuf,
    virtual_name: String,
}

#[derive(Clone)]
struct IndexedEntry {
    file: SharedFile,
    mtime_secs: i64,
}

struct ShareState {
    roots: Vec<RootSpec>,
    entries: HashMap<PathBuf, IndexedEntry>,
    snapshot: Arc<Shares>,
    total_bytes: u64,
    last_sync: Option<DateTime<Utc>>,
    watching: bool,
}

/// Callback invoked whenever a fresh `Arc<Shares>` snapshot is built.
pub type ShareSink = Arc<dyn Fn(Arc<Shares>) + Send + Sync>;

#[derive(Clone)]
pub struct ShareIndexer {
    cfg: SharesConfig,
    db: Database,
    metrics: Arc<Metrics>,
    state: Arc<RwLock<ShareState>>,
    sink: Arc<RwLock<Option<ShareSink>>>,
    scan_in_progress: Arc<AtomicBool>,
}

impl ShareIndexer {
    pub fn new(cfg: SharesConfig, db: Database, metrics: Arc<Metrics>) -> Self {
        let roots = disambiguate_roots(&cfg.directories);
        Self {
            cfg,
            db,
            metrics,
            state: Arc::new(RwLock::new(ShareState {
                roots,
                entries: HashMap::new(),
                snapshot: Arc::new(Shares::empty()),
                total_bytes: 0,
                last_sync: None,
                watching: false,
            })),
            sink: Arc::new(RwLock::new(None)),
            scan_in_progress: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn set_sink(&self, sink: ShareSink) {
        *self.sink.write().unwrap() = Some(sink);
    }

    pub fn current_shares(&self) -> Arc<Shares> {
        self.state.read().unwrap().snapshot.clone()
    }

    pub fn summary(&self) -> ShareSummary {
        let st = self.state.read().unwrap();
        ShareSummary {
            roots: st
                .roots
                .iter()
                .map(|r| r.path.display().to_string())
                .collect(),
            files: st.snapshot.file_count(),
            folders: st.snapshot.folder_count(),
            total_bytes: st.total_bytes,
            last_sync: st.last_sync.map(|t| t.to_rfc3339()),
            watching: st.watching,
            inotify_events: self.metrics.share_inotify_events.load(Ordering::Relaxed),
            resyncs: self.metrics.share_resyncs.load(Ordering::Relaxed),
        }
    }

    pub fn search_local(&self, query: &str, page: usize, per_page: usize) -> ShareSearchPage {
        let per_page = per_page.clamp(1, 200);
        let page = page.max(1);
        let shares = self.current_shares();
        let all: Vec<&SharedFile> = if query.trim().is_empty() {
            shares.files().iter().collect()
        } else {
            shares.search(query)
        };
        let total = all.len();
        let offset = (page - 1).saturating_mul(per_page);
        let files = all
            .into_iter()
            .skip(offset)
            .take(per_page)
            .map(|f| ShareFileDto {
                virtual_path: f.virtual_path.clone(),
                size: f.size,
                attributes: f.attributes.clone(),
            })
            .collect();
        ShareSearchPage {
            total,
            page,
            per_page,
            files,
        }
    }

    /// Perform a full walk of all configured share roots, using the SQLite
    /// `(mtime, size)` cache so unchanged audio files are never re-probed.
    pub fn full_scan(&self) -> Result<()> {
        if self
            .scan_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            debug!("skipping concurrent share scan (already in progress)");
            return Ok(());
        }
        struct ResetGuard(Arc<AtomicBool>);
        impl Drop for ResetGuard {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = ResetGuard(self.scan_in_progress.clone());

        let roots = self.state.read().unwrap().roots.clone();
        let cache = self.db.load_share_cache().unwrap_or_default();

        let mut new_entries: HashMap<PathBuf, IndexedEntry> = HashMap::new();
        let mut to_upsert: Vec<ShareCacheUpsert> = Vec::new();
        let mut probed = 0usize;
        let mut cache_hits = 0usize;

        for root in &roots {
            if std::fs::read_dir(&root.path).is_err() {
                warn!(root = %root.path.display(), "skipping unreadable share directory");
                continue;
            }
            walk_dir_collect(
                root,
                &root.path,
                &cache,
                &mut new_entries,
                &mut to_upsert,
                &mut probed,
                &mut cache_hits,
            );
        }

        // Prune stale cache entries no longer on disk.
        let removed_paths: Vec<String> = cache
            .keys()
            .filter(|p| !new_entries.contains_key(Path::new(p.as_str())))
            .cloned()
            .collect();

        if let Err(e) = self.db.upsert_share_cache_batch(&to_upsert) {
            warn!(error = %e, "failed to persist share metadata cache");
        }
        if let Err(e) = self.db.delete_share_cache_paths(&removed_paths) {
            warn!(error = %e, "failed to prune stale share cache entries");
        }

        let (files, folders) = self.commit_entries(new_entries);
        info!(
            files,
            folders,
            probed,
            cache_hits,
            pruned = removed_paths.len(),
            "completed share scan"
        );
        self.db.log_event(
            "info",
            "shares",
            &format!(
                "scanned {files} files in {folders} folders ({cache_hits} cached, {probed} newly probed)"
            ),
        );
        Ok(())
    }

    /// Start the real-time inotify / filesystem watcher with debounced
    /// incremental updates.
    pub fn spawn_watcher(self: Arc<Self>) -> Result<()> {
        if !self.cfg.watch || self.cfg.directories.is_empty() {
            return Ok(());
        }

        let (tx, mut rx) = mpsc::unbounded_channel::<Vec<PathBuf>>();
        let metrics = self.metrics.clone();

        let mut watcher: RecommendedWatcher =
            notify::recommended_watcher(move |res: std::result::Result<Event, notify::Error>| {
                match res {
                    Ok(ev) => {
                        let is_mutation = matches!(
                            ev.kind,
                            EventKind::Create(_)
                                | EventKind::Modify(_)
                                | EventKind::Remove(_)
                                | EventKind::Any
                        );
                        if is_mutation && !ev.paths.is_empty() {
                            metrics
                                .share_inotify_events
                                .fetch_add(ev.paths.len() as u64, Ordering::Relaxed);
                            let _ = tx.send(ev.paths);
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "filesystem watcher error");
                    }
                }
            })?;

        let roots = self.state.read().unwrap().roots.clone();
        let mut watched_any = false;
        for root in &roots {
            if root.path.exists() {
                if let Err(e) = watcher.watch(&root.path, RecursiveMode::Recursive) {
                    warn!(
                        root = %root.path.display(),
                        error = %e,
                        "failed to watch share directory"
                    );
                } else {
                    info!(root = %root.path.display(), "watching share directory via inotify/fs events");
                    watched_any = true;
                }
            }
        }
        self.state.write().unwrap().watching = watched_any;

        let debounce = Duration::from_millis(self.cfg.watch_debounce_ms.max(250));
        tokio::spawn(async move {
            // Keep watcher alive for the lifetime of the daemon.
            let _watcher = watcher;
            let mut pending: HashSet<PathBuf> = HashSet::new();

            loop {
                if pending.is_empty() {
                    let Some(paths) = rx.recv().await else {
                        break;
                    };
                    pending.extend(paths);
                }

                // Coalesce bursts (e.g. Lidarr moving a whole album into /media/music).
                let deadline = tokio::time::sleep(debounce);
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        biased;
                        maybe = rx.recv() => {
                            match maybe {
                                Some(paths) => pending.extend(paths),
                                None => break,
                            }
                        }
                        () = &mut deadline => break,
                    }
                }

                let batch: Vec<PathBuf> = pending.drain().collect();
                if batch.is_empty() {
                    continue;
                }
                let indexer = self.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    indexer.apply_incremental_paths(&batch);
                })
                .await;
            }
        });

        Ok(())
    }

    fn apply_incremental_paths(&self, paths: &[PathBuf]) {
        let roots = self.state.read().unwrap().roots.clone();
        let mut entries = self.state.read().unwrap().entries.clone();
        let mut to_upsert: Vec<ShareCacheUpsert> = Vec::new();
        let mut to_delete: Vec<String> = Vec::new();
        let mut changed = false;

        for path in paths {
            let Some(root) = roots.iter().find(|r| path.starts_with(&r.path)) else {
                continue;
            };

            match std::fs::symlink_metadata(path) {
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_dir() => {
                    // A directory was created or moved in; walk it and upsert any new/changed files,
                    // and drop any previously indexed files under this dir that vanished.
                    let existing_under: Vec<PathBuf> = entries
                        .keys()
                        .filter(|p| p.starts_with(path))
                        .cloned()
                        .collect();
                    let mut seen_under: HashSet<PathBuf> = HashSet::new();
                    let mut stack = vec![path.clone()];
                    while let Some(dir) = stack.pop() {
                        let Ok(rd) = std::fs::read_dir(&dir) else {
                            continue;
                        };
                        for entry in rd.flatten() {
                            let Ok(m) = entry.metadata() else { continue };
                            if m.file_type().is_symlink() {
                                continue;
                            }
                            let p = entry.path();
                            if m.is_dir() {
                                stack.push(p);
                            } else if m.is_file() && !is_ignored_file(&p) {
                                seen_under.insert(p.clone());
                                if upsert_single_file(root, &p, &m, &mut entries, &mut to_upsert) {
                                    changed = true;
                                }
                            }
                        }
                    }
                    for old in existing_under {
                        if !seen_under.contains(&old) && entries.remove(&old).is_some() {
                            to_delete.push(old.display().to_string());
                            changed = true;
                        }
                    }
                }
                Ok(meta) if !meta.file_type().is_symlink() && meta.is_file() => {
                    if is_ignored_file(path) {
                        continue;
                    }
                    if upsert_single_file(root, path, &meta, &mut entries, &mut to_upsert) {
                        changed = true;
                    }
                }
                _ => {
                    // Path was deleted or moved away: remove exact file or any files under deleted dir.
                    if entries.remove(path).is_some() {
                        to_delete.push(path.display().to_string());
                        changed = true;
                    } else {
                        let under: Vec<PathBuf> = entries
                            .keys()
                            .filter(|p| p.starts_with(path))
                            .cloned()
                            .collect();
                        for p in under {
                            if entries.remove(&p).is_some() {
                                to_delete.push(p.display().to_string());
                                changed = true;
                            }
                        }
                    }
                }
            }
        }

        if !changed {
            return;
        }

        if let Err(e) = self.db.upsert_share_cache_batch(&to_upsert) {
            warn!(error = %e, "failed to persist incremental share cache");
        }
        if let Err(e) = self.db.delete_share_cache_paths(&to_delete) {
            warn!(error = %e, "failed to delete removed share cache paths");
        }

        let (files, folders) = self.commit_entries(entries);
        debug!(
            files,
            folders,
            added_or_updated = to_upsert.len(),
            removed = to_delete.len(),
            "applied incremental share update"
        );
    }

    fn commit_entries(&self, entries: HashMap<PathBuf, IndexedEntry>) -> (u32, u32) {
        let mut total_bytes: u64 = 0;
        let mut shared_files: Vec<SharedFile> = Vec::with_capacity(entries.len());
        for entry in entries.values() {
            total_bytes = total_bytes.saturating_add(entry.file.size);
            shared_files.push(entry.file.clone());
        }
        shared_files.sort_by(|a, b| a.virtual_path.cmp(&b.virtual_path));

        let snapshot = Arc::new(Shares::from_shared_files(shared_files));
        let files = snapshot.file_count();
        let folders = snapshot.folder_count();

        {
            let mut st = self.state.write().unwrap();
            st.entries = entries;
            st.snapshot = snapshot.clone();
            st.total_bytes = total_bytes;
            st.last_sync = Some(Utc::now());
        }

        self.metrics
            .shares_files
            .store(u64::from(files), Ordering::Relaxed);
        self.metrics
            .shares_folders
            .store(u64::from(folders), Ordering::Relaxed);
        self.metrics.share_resyncs.fetch_add(1, Ordering::Relaxed);

        if let Some(sink) = self.sink.read().unwrap().as_ref() {
            sink(snapshot);
        }

        (files, folders)
    }
}

fn upsert_single_file(
    root: &RootSpec,
    path: &Path,
    meta: &std::fs::Metadata,
    entries: &mut HashMap<PathBuf, IndexedEntry>,
    to_upsert: &mut Vec<ShareCacheUpsert>,
) -> bool {
    let mtime = file_mtime_secs(meta);
    let size = meta.len();
    if let Some(prev) = entries.get(path)
        && prev.mtime_secs == mtime
        && prev.file.size == size
    {
        return false;
    }
    let attrs = probe_audio(path);
    let vpath = virtual_path_for(&root.virtual_name, &root.path, path);
    to_upsert.push((path.display().to_string(), mtime, size, attrs.clone()));
    entries.insert(
        path.to_path_buf(),
        IndexedEntry {
            file: SharedFile::new(vpath, path.to_path_buf(), size, attrs),
            mtime_secs: mtime,
        },
    );
    true
}

fn walk_dir_collect(
    root: &RootSpec,
    start: &Path,
    cache: &HashMap<String, CachedAudioMeta>,
    out: &mut HashMap<PathBuf, IndexedEntry>,
    to_upsert: &mut Vec<ShareCacheUpsert>,
    probed: &mut usize,
    cache_hits: &mut usize,
) {
    let mut stack = vec![start.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let path = entry.path();
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() && !is_ignored_file(&path) {
                let mtime = file_mtime_secs(&meta);
                let size = meta.len();
                let key = path.display().to_string();
                let attrs = if let Some(hit) = cache.get(&key)
                    && hit.mtime_secs == mtime
                    && hit.size == size
                {
                    *cache_hits += 1;
                    hit.attributes.clone()
                } else {
                    *probed += 1;
                    let a = probe_audio(&path);
                    to_upsert.push((key, mtime, size, a.clone()));
                    a
                };
                let vpath = virtual_path_for(&root.virtual_name, &root.path, &path);
                out.insert(
                    path.clone(),
                    IndexedEntry {
                        file: SharedFile::new(vpath, path, size, attrs),
                        mtime_secs: mtime,
                    },
                );
            }
        }
    }
}

fn is_ignored_file(path: &Path) -> bool {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    name.starts_with('.') || name.ends_with(PART_SUFFIX)
}

fn file_mtime_secs(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

fn disambiguate_roots(dirs: &[PathBuf]) -> Vec<RootSpec> {
    let mut uses: HashMap<String, u32> = HashMap::new();
    let mut out = Vec::with_capacity(dirs.len());
    for dir in dirs {
        let base = dir.file_name().map_or_else(
            || "shared".to_string(),
            |n| n.to_string_lossy().into_owned(),
        );
        let count = uses.entry(base.clone()).or_insert(0);
        *count += 1;
        let virtual_name = if *count == 1 {
            base
        } else {
            format!("{base} ({count})")
        };
        out.push(RootSpec {
            path: dir.clone(),
            virtual_name,
        });
    }
    out
}

fn virtual_path_for(root_name: &str, root: &Path, path: &Path) -> String {
    let rel = path.strip_prefix(root).unwrap_or(path);
    let mut parts = vec![root_name.to_string()];
    for component in rel.components() {
        parts.push(component.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("\\")
}
