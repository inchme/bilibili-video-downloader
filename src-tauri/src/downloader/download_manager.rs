use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use eyre::{WrapErr, eyre};
use parking_lot::{Mutex, RwLock};
use tauri::{AppHandle, Manager};
use tauri_specta::Event;
use tokio::sync::Notify;
use tracing::instrument;

use crate::{
    events::DownloadEvent,
    extensions::{AppHandleExt, EyreReportToMessage},
    types::{
        create_download_task_params::CreateDownloadTaskParams,
        restart_download_task_params::RestartDownloadTaskParams,
    },
};

use super::{
    download_progress::DownloadProgress, download_task::DownloadTask,
    download_task_state::DownloadTaskState, episode_type::EpisodeType,
};

struct LimiterState {
    limit: usize,
    in_use: usize,
}

pub struct DynamicLimiter {
    state: Mutex<LimiterState>,
    notify: Notify,
}

impl DynamicLimiter {
    pub fn new(limit: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(LimiterState {
                limit: limit.max(1),
                in_use: 0,
            }),
            notify: Notify::new(),
        })
    }

    pub async fn acquire(self: &Arc<Self>) -> DynamicPermit {
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut state = self.state.lock();
                if state.in_use < state.limit {
                    state.in_use += 1;
                    return DynamicPermit {
                        limiter: Arc::clone(self),
                    };
                }
            }
            notified.await;
        }
    }

    pub fn set_limit(&self, new_limit: usize) {
        {
            let mut state = self.state.lock();
            state.limit = new_limit.max(1);
        }
        self.notify.notify_waiters();
    }

    pub fn limit(&self) -> usize {
        self.state.lock().limit
    }

    pub fn in_use(&self) -> usize {
        self.state.lock().in_use
    }
}

pub struct DynamicPermit {
    limiter: Arc<DynamicLimiter>,
}

impl Drop for DynamicPermit {
    fn drop(&mut self) {
        {
            let mut state = self.limiter.state.lock();
            state.in_use = state.in_use.saturating_sub(1);
        }
        self.limiter.notify.notify_one();
    }
}

pub struct VideoStreamGuard {
    active_video_streams: Arc<AtomicUsize>,
}

impl Drop for VideoStreamGuard {
    fn drop(&mut self) {
        self.active_video_streams.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct DownloadManager {
    pub app: AppHandle,
    pub task_limiter: Arc<DynamicLimiter>,
    pub media_chunk_limiter: Arc<DynamicLimiter>,
    pub active_video_streams: Arc<AtomicUsize>,
    pub byte_per_sec: Arc<AtomicU64>,
    pub download_tasks: RwLock<HashMap<String, Arc<DownloadTask>>>,
}

impl DownloadManager {
    pub fn new(app: AppHandle) -> Self {
        let (task_concurrency, chunk_concurrency) = {
            let config = app.get_config().inner().read();
            (config.task_concurrency, config.chunk_concurrency)
        };

        let manager = Self {
            app,
            task_limiter: DynamicLimiter::new(task_concurrency),
            media_chunk_limiter: DynamicLimiter::new(chunk_concurrency),
            active_video_streams: Arc::new(AtomicUsize::new(0)),
            byte_per_sec: Arc::new(AtomicU64::new(0)),
            download_tasks: RwLock::new(HashMap::new()),
        };

        tauri::async_runtime::spawn(Self::emit_download_speed_loop(
            manager.app.clone(),
            manager.byte_per_sec.clone(),
        ));

        manager
    }

    pub fn update_concurrency(&self, task_concurrency: usize, chunk_concurrency: usize) {
        self.task_limiter.set_limit(task_concurrency);
        self.media_chunk_limiter.set_limit(chunk_concurrency);
    }

    pub fn enter_video_stream(&self) -> VideoStreamGuard {
        self.active_video_streams.fetch_add(1, Ordering::Relaxed);
        VideoStreamGuard {
            active_video_streams: Arc::clone(&self.active_video_streams),
        }
    }

    pub fn fair_chunk_limit(&self, is_audio: bool) -> usize {
        let active_streams = self
            .active_video_streams
            .load(Ordering::Relaxed)
            .min(self.task_limiter.in_use());
        calc_fair_chunk_limit(self.media_chunk_limiter.limit(), active_streams, is_audio)
    }

    #[instrument(level = "error", skip_all)]
    pub fn restore_download_tasks(&self) -> eyre::Result<()> {
        let task_dir = self.get_task_dir()?;
        std::fs::create_dir_all(&task_dir)
            .wrap_err(format!("创建下载任务目录`{}`失败", task_dir.display()))?;

        let mut tasks = self.download_tasks.write();
        for entry in std::fs::read_dir(&task_dir)?.filter_map(Result::ok) {
            let path = entry.path();
            let extension = path.extension().and_then(|s| s.to_str());
            if extension != Some("json") {
                // 如果这个文件不是json则删除
                let _ = std::fs::remove_file(&path);
                continue;
            }

            let progress_json = match std::fs::read_to_string(&path) {
                Ok(content) => content,
                Err(err) => {
                    tracing::warn!(
                        path = %path.display(),
                        err = %err,
                        "读取下载进度文件失败，跳过并删除损坏文件"
                    );
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            };

            let progress: DownloadProgress =
                if let Ok(progress) = serde_json::from_str(&progress_json) {
                    progress
                } else {
                    // 如果这个json解析失败则删除
                    let _ = std::fs::remove_file(&path);
                    continue;
                };

            let new_task = DownloadTask::from_progress(self.app.clone(), progress);
            let old_task = tasks.insert(new_task.task_id.clone(), new_task);
            if let Some(old_task) = old_task {
                // 如果同一个ID的下载任务已经存在，则取消旧的任务
                let _ = old_task.cancel_sender.send(());
            }
        }

        Ok(())
    }

    pub fn create_download_tasks(&self, params: &CreateDownloadTaskParams) {
        let progresses = DownloadTask::build_progresses_from_params(&self.app, params);
        let mut to_start = Vec::new();
        {
            let mut tasks = self.download_tasks.write();
            let mut active_keys: HashSet<(EpisodeType, i64, i64)> = tasks
                .values()
                .filter(|t| *t.state_sender.borrow() != DownloadTaskState::Completed)
                .map(|t| {
                    let p = t.progress.read();
                    (p.episode_type, p.aid, p.cid)
                })
                .collect();

            for progress in progresses {
                let key = (progress.episode_type, progress.aid, progress.cid);
                if should_skip_duplicate_key(&mut active_keys, key) {
                    tracing::info!(
                        aid = progress.aid,
                        cid = progress.cid,
                        episode_title = progress.episode_title.as_str(),
                        "跳过已在队列中的重复未完成下载任务"
                    );
                    continue;
                }
                let task = DownloadTask::new_unspawned(self.app.clone(), progress);
                tasks.insert(task.task_id.clone(), task.clone());
                to_start.push(task);
            }
        }

        for task in to_start {
            let save_result = task.progress.read().save(&self.app, true);
            if let Err(err) = save_result {
                let err_title = "保存下载进度到文件失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
            }
            task.spawn_process();
        }
    }

    #[instrument(level = "error", skip_all)]
    pub fn pause_download_tasks(&self, task_ids: &Vec<String>) {
        let tasks = self.download_tasks.read();
        for task_id in task_ids {
            let span = tracing::error_span!("pause_download_task", task_id = task_id);
            let _enter = span.enter();

            let Some(task) = tasks.get(task_id) else {
                let err = eyre!("未找到ID对应的下载任务");
                let err_title = "暂停下载任务失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
                continue;
            };
            if !matches!(
                *task.state_sender.borrow(),
                DownloadTaskState::Pending | DownloadTaskState::Downloading
            ) {
                continue;
            }
            task.set_state(DownloadTaskState::Paused);
            tracing::debug!("已将ID对应的下载任务状态设置为`Paused`");
        }
    }

    #[instrument(level = "error", skip_all)]
    pub fn resume_download_tasks(&self, task_ids: &Vec<String>) {
        let tasks = self.download_tasks.read();
        for task_id in task_ids {
            let span = tracing::error_span!("resume_download_task", task_id = task_id);
            let _enter = span.enter();

            let Some(task) = tasks.get(task_id) else {
                let err = eyre!("未找到ID对应的下载任务");
                let err_title = "继续下载任务失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
                continue;
            };
            if !matches!(
                *task.state_sender.borrow(),
                DownloadTaskState::Paused | DownloadTaskState::Failed
            ) {
                continue;
            }
            task.set_state(DownloadTaskState::Pending);
            tracing::debug!("已将ID对应的下载任务状态设置为`Pending`");
        }
    }

    #[instrument(level = "error", skip_all)]
    pub fn delete_download_tasks(&self, task_ids: &Vec<String>) {
        let mut tasks = self.download_tasks.write();
        for task_id in task_ids {
            let span = tracing::error_span!("delete_download_task", task_id = task_id);
            let _enter = span.enter();

            let Some(task) = tasks.remove(task_id) else {
                let err = eyre!("未找到ID对应的下载任务");
                let err_title = "删除下载任务失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
                continue;
            };

            if let Err(err) = task.delete_sender.send(()).map_err(eyre::Report::from) {
                let err = err.wrap_err("通知ID对应的下载任务删除失败");
                let err_title = "删除下载任务失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
                tasks.insert(task_id.clone(), task);
                continue;
            }

            if let Err(err) = self.delete_progress_file(task_id) {
                let err_title = "删除下载进度文件失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
            }

            tracing::debug!("已通知ID对应的下载任务删除");
        }
    }

    #[instrument(level = "error", skip_all)]
    pub fn restart_download_tasks(&self, task_ids: &Vec<String>) {
        let tasks = self.download_tasks.read();
        for task_id in task_ids {
            let span = tracing::error_span!("restart_download_task", task_id = task_id);
            let _enter = span.enter();

            let Some(task) = tasks.get(task_id) else {
                let err = eyre!("未找到ID对应的下载任务");
                let err_title = "重来下载任务失败";
                let message = err.to_message();
                tracing::error!(err_title, message);
                continue;
            };

            if let Err(err) = task.restart_sender.send(()).map_err(eyre::Report::from) {
                let err_title = "重来下载任务失败";
                let err = err.wrap_err("通知ID对应的下载任务重来失败");
                let message = err.to_message();
                tracing::error!(err_title, message);
                continue;
            }

            tracing::debug!("已通知ID对应的下载任务重来");
        }
    }

    #[instrument(level = "error", skip_all, fields(task_id = params.task_id))]
    pub fn restart_download_task(&self, params: &RestartDownloadTaskParams) {
        let task_id = &params.task_id;

        let tasks = self.download_tasks.read();
        let Some(task) = tasks.get(task_id) else {
            let err = eyre!("未找到ID对应的下载任务");
            let err_title = "重来下载任务失败";
            let message = err.to_message();
            tracing::error!(err_title, message);
            return;
        };

        // TODO: 把这块代码变成DownloadProgress的mark_restart函数
        {
            let mut progress = task.progress.write();

            progress.video_task.selected = params.video_task_selected;
            progress.audio_task.selected = params.audio_task_selected;
            progress.video_process_task.merge_selected = params.merge_selected;
            progress.video_process_task.embed_chapter_selected = params.embed_chapter_selected;
            progress.video_process_task.embed_skip_selected = params.embed_skip_selected;
            progress.subtitle_task.selected = params.subtitle_task_selected;
            progress.danmaku_task.xml_selected = params.xml_danmaku_selected;
            progress.danmaku_task.ass_selected = params.ass_danmaku_selected;
            progress.danmaku_task.json_selected = params.json_danmaku_selected;
            progress.cover_task.selected = params.cover_task_selected;
            progress.nfo_task.selected = params.nfo_task_selected;
            progress.json_task.selected = params.json_task_selected;

            progress.video_task.video_quality = params.video_quality;
            progress.video_task.codec_type = params.codec_type;
            progress.audio_task.audio_quality = params.audio_quality;
        }

        if let Err(err) = task.restart_sender.send(()).map_err(eyre::Report::from) {
            let err_title = "重来下载任务失败";
            let err = err.wrap_err("通知ID对应的下载任务重来失败");
            let message = err.to_message();
            tracing::error!(err_title, message);
            return;
        }

        tracing::debug!("已通知ID对应的下载任务重来");
    }

    async fn emit_download_speed_loop(app: AppHandle, byte_per_sec: Arc<AtomicU64>) {
        let mut interval = tokio::time::interval(Duration::from_secs(1));

        loop {
            interval.tick().await;
            let byte_per_sec = byte_per_sec.swap(0, Ordering::Relaxed);
            #[allow(clippy::cast_precision_loss)]
            let mega_byte_per_sec = byte_per_sec as f64 / 1024.0 / 1024.0;
            let speed = format!("{mega_byte_per_sec:.2}MB/s");
            let _ = DownloadEvent::Speed { speed }.emit(&app);
        }
    }

    #[instrument(level = "error", skip_all)]
    fn get_task_dir(&self) -> eyre::Result<PathBuf> {
        let app_data_dir = self.app.path().app_data_dir()?;
        let task_dir = app_data_dir.join(".下载任务");
        Ok(task_dir)
    }

    #[instrument(level = "error", skip_all, fields(task_id = task_id))]
    fn delete_progress_file(&self, task_id: &str) -> eyre::Result<()> {
        let task_dir = self.get_task_dir()?;
        let task_file = task_dir.join(format!("{task_id}.json"));
        if task_file.exists() {
            std::fs::remove_file(task_file)?;
        }
        let tmp_file = task_dir.join(format!("{task_id}.json.tmp"));
        if tmp_file.exists() {
            let _ = std::fs::remove_file(tmp_file);
        }
        Ok(())
    }
}

fn should_skip_duplicate_key(
    active_keys: &mut HashSet<(EpisodeType, i64, i64)>,
    key: (EpisodeType, i64, i64),
) -> bool {
    !active_keys.insert(key)
}

fn calc_fair_chunk_limit(
    total_chunks: usize,
    active_video_streams: usize,
    is_audio: bool,
) -> usize {
    let total_chunks = total_chunks.max(1);
    if is_audio {
        return (total_chunks / 2).clamp(2, 4).min(total_chunks);
    }
    let active_video_streams = active_video_streams.max(1);
    if active_video_streams == 1 {
        total_chunks
    } else if active_video_streams == 2 {
        ((total_chunks * 3) / 4)
            .max(total_chunks.div_ceil(2))
            .min(total_chunks)
    } else {
        ((total_chunks * 2) / 3)
            .max(total_chunks.div_ceil(active_video_streams))
            .min(total_chunks)
    }
}

#[cfg(test)]
mod tests {
    use std::{
        collections::HashSet,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };

    use super::{
        DynamicLimiter, EpisodeType, VideoStreamGuard, calc_fair_chunk_limit,
        should_skip_duplicate_key,
    };

    #[tokio::test]
    async fn dynamic_limiter_respects_limit_and_live_increase() {
        let limiter = DynamicLimiter::new(1);
        let p1 = limiter.acquire().await;
        assert_eq!(limiter.in_use(), 1);

        let limiter_clone = limiter.clone();
        let waiter = tokio::spawn(async move { limiter_clone.acquire().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiter.is_finished());

        limiter.set_limit(2);
        let p2 = tokio::time::timeout(Duration::from_millis(200), waiter)
            .await
            .expect("waiter should acquire after limit increase")
            .expect("waiter task should succeed");
        assert_eq!(limiter.in_use(), 2);

        drop(p1);
        drop(p2);
        assert_eq!(limiter.in_use(), 0);
    }

    #[tokio::test]
    async fn dynamic_limiter_handles_live_decrease_and_cancel_safety() {
        let limiter = DynamicLimiter::new(2);
        let p1 = limiter.acquire().await;
        let p2 = limiter.acquire().await;
        limiter.set_limit(1);

        let cancelled = tokio::select! {
            _ = limiter.acquire() => false,
            () = tokio::time::sleep(Duration::from_millis(20)) => true,
        };
        assert!(cancelled);
        assert_eq!(limiter.in_use(), 2);

        // Dropping only one permit leaves in_use == 1 == limit, so acquiring must still wait.
        drop(p1);
        let still_blocked = tokio::select! {
            _ = limiter.acquire() => false,
            () = tokio::time::sleep(Duration::from_millis(20)) => true,
        };
        assert!(still_blocked);

        // Dropping the second permit frees the slot cleanly.
        drop(p2);
        let _p3 = tokio::time::timeout(Duration::from_millis(200), limiter.acquire())
            .await
            .expect("acquire should succeed once in_use drops below limit");
        assert_eq!(limiter.in_use(), 1);
    }

    #[test]
    fn fair_chunk_limit_balances_video_and_audio_streams() {
        assert_eq!(calc_fair_chunk_limit(16, 0, false), 16);
        assert_eq!(calc_fair_chunk_limit(16, 1, false), 16);
        assert_eq!(calc_fair_chunk_limit(16, 2, false), 12);
        assert_eq!(calc_fair_chunk_limit(16, 3, false), 10);
        assert_eq!(calc_fair_chunk_limit(6, 1, false), 6);
        assert_eq!(calc_fair_chunk_limit(6, 3, false), 4);
        assert_eq!(calc_fair_chunk_limit(16, 3, true), 4);
        assert_eq!(calc_fair_chunk_limit(6, 3, true), 3);
        assert_eq!(calc_fair_chunk_limit(1, 1, false), 1);
        assert_eq!(calc_fair_chunk_limit(1, 1, true), 1);
    }

    #[test]
    fn video_stream_guard_decrements_on_drop() {
        let counter = Arc::new(AtomicUsize::new(1));
        {
            let _guard = VideoStreamGuard {
                active_video_streams: Arc::clone(&counter),
            };
            assert_eq!(counter.load(Ordering::Relaxed), 1);
        }
        assert_eq!(counter.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn should_skip_duplicate_key_filters_active_duplicates_only() {
        let mut active = HashSet::new();
        assert!(!should_skip_duplicate_key(
            &mut active,
            (EpisodeType::Normal, 100, 200)
        ));
        assert!(should_skip_duplicate_key(
            &mut active,
            (EpisodeType::Normal, 100, 200)
        ));
        assert!(!should_skip_duplicate_key(
            &mut active,
            (EpisodeType::Normal, 100, 201)
        ));
        assert!(!should_skip_duplicate_key(
            &mut active,
            (EpisodeType::Bangumi, 100, 200)
        ));
    }
}
