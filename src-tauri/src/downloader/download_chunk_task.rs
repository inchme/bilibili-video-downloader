use std::{
    fs::File,
    io::{Seek, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use parking_lot::Mutex;
use reqwest::StatusCode;
use tokio::time::sleep;
use tracing::instrument;

use crate::{
    bili_client::MediaStatusError,
    downloader::{
        download_manager::DynamicPermit, download_task::DownloadTask,
        download_task_state::DownloadTaskState,
    },
    extensions::{AppHandleExt, EyreReportToMessage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadChunkResult {
    Downloaded(usize),
    Interrupted,
}

pub struct DownloadChunkTask {
    pub download_task: Arc<DownloadTask>,
    pub start: u64,
    pub end: u64,
    pub urls: Vec<String>,
    pub preferred_url_index: Arc<AtomicUsize>,
    pub file: Arc<Mutex<File>>,
    pub chunk_index: usize,
}

impl DownloadChunkTask {
    #[instrument(
        level = "error",
        skip_all,
        fields(
            url = self.urls.first().map(String::as_str).unwrap_or(""),
            chunk_index = ?self.chunk_index,
            start = self.start,
            end = self.end,
        )
    )]
    pub async fn process(self) -> eyre::Result<DownloadChunkResult> {
        let download_chunk_task = self.download_chunk();
        tokio::pin!(download_chunk_task);

        let mut state_receiver = self.download_task.state_sender.subscribe();
        state_receiver.mark_changed();

        let mut restart_receiver = self.download_task.restart_sender.subscribe();
        let mut delete_receiver = self.download_task.delete_sender.subscribe();

        let mut permit = None;

        loop {
            let state_is_downloading = *state_receiver.borrow() == DownloadTaskState::Downloading;
            tokio::select! {
                result = &mut download_chunk_task, if state_is_downloading && permit.is_some() => break result,

                () = self.acquire_chunk_permit(&mut permit), if state_is_downloading && permit.is_none() => {},

                _ = state_receiver.changed() => {
                    if *state_receiver.borrow() == DownloadTaskState::Paused {
                        // 稍微等一下再释放permit
                        sleep(Duration::from_millis(100)).await;
                        if *state_receiver.borrow() == DownloadTaskState::Paused
                            && let Some(permit) = permit.take()
                        {
                            drop(permit);
                        }
                    }
                },

                _ = restart_receiver.changed() => break Ok(DownloadChunkResult::Interrupted),

                _ = delete_receiver.changed() => break Ok(DownloadChunkResult::Interrupted),
            }
        }
    }

    #[instrument(level = "error", skip_all)]
    async fn download_chunk(&self) -> eyre::Result<DownloadChunkResult> {
        if self.urls.is_empty() {
            return Err(eyre::eyre!("分片下载失败：没有可用的下载地址"));
        }

        let bili_client = self.download_task.app.get_bili_client();
        let mut last_err = None;
        let url_count = self.urls.len();
        let max_attempts = url_count.clamp(4, 8);
        let start_idx = self.preferred_url_index.load(Ordering::Relaxed) % url_count;

        for attempt in 0..max_attempts {
            let url_idx = (start_idx + attempt) % url_count;
            let url = &self.urls[url_idx];
            match bili_client.get_media_chunk(url, self.start, self.end).await {
                Ok(chunk_data) => {
                    if attempt > 0 {
                        self.preferred_url_index.store(url_idx, Ordering::Relaxed);
                    }
                    let len = chunk_data.len() as u64;
                    self.download_task
                        .app
                        .get_download_manager()
                        .byte_per_sec
                        .fetch_add(len, Ordering::Relaxed);
                    // 将下载的内容写入文件，放到阻塞线程池避免卡住 Tokio 调度线程
                    let file = Arc::clone(&self.file);
                    let start = self.start;
                    tauri::async_runtime::spawn_blocking(move || -> std::io::Result<()> {
                        let mut file = file.lock();
                        file.seek(std::io::SeekFrom::Start(start))?;
                        file.write_all(&chunk_data)?;
                        Ok(())
                    })
                    .await??;

                    let chunk_download_interval_sec = self
                        .download_task
                        .app
                        .get_config()
                        .read()
                        .chunk_download_interval_sec;
                    if chunk_download_interval_sec > 0 {
                        sleep(Duration::from_secs(chunk_download_interval_sec)).await;
                    }

                    return Ok(DownloadChunkResult::Downloaded(self.chunk_index));
                }
                Err(err) => {
                    let is_status_failover =
                        err.downcast_ref::<MediaStatusError>().is_some_and(|e| {
                            matches!(e.0, StatusCode::FORBIDDEN | StatusCode::NOT_FOUND)
                        });
                    if is_status_failover && url_count > 1 {
                        let next_idx = (url_idx + 1) % url_count;
                        let _ = self.preferred_url_index.compare_exchange(
                            url_idx,
                            next_idx,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        );
                    }
                    if attempt + 1 < max_attempts {
                        let delay_ms = if is_status_failover && url_count > 1 {
                            100 + rand::random_range(0..=100u64)
                        } else {
                            let base_ms = (500u64 << attempt.min(3)).min(4000);
                            base_ms + rand::random_range(0..=250u64)
                        };
                        tracing::warn!(
                            err_title = "分片下载失败，将切换备用线路重试",
                            attempt = attempt + 1,
                            max_retries = max_attempts,
                            url = url.as_str(),
                            message = err.to_message()
                        );
                        sleep(Duration::from_millis(delay_ms)).await;
                    }
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| eyre::eyre!("分片下载失败：没有可用的下载地址")))
    }

    #[instrument(level = "error", skip_all)]
    async fn acquire_chunk_permit(&self, permit: &mut Option<DynamicPermit>) {
        if permit.is_none() {
            *permit = Some(
                self.download_task
                    .app
                    .get_download_manager()
                    .inner()
                    .media_chunk_limiter
                    .acquire()
                    .await,
            );
        }
    }
}
