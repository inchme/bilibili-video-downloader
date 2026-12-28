use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::Write,
    sync::{Arc, atomic::AtomicUsize},
};

use eyre::{OptionExt, WrapErr, eyre};
use fs4::fs_std::FileExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::AppHandle;
use tokio::task::JoinSet;
use tracing::{Instrument, instrument};

use crate::{
    bili_client::expand_with_healthy_upos_mirrors,
    config::FileExistAction,
    downloader::{
        download_chunk_task::{DownloadChunkResult, DownloadChunkTask},
        download_progress::DownloadProgress,
        download_task::DownloadTask,
        media_chunk::MediaChunk,
    },
    extensions::{AppHandleExt, EyreReportToMessage},
    types::{
        bangumi_media_url::BangumiMediaUrl, cheese_media_url::CheeseMediaUrl,
        codec_type::CodecType, normal_media_url::NormalMediaUrl, video_quality::VideoQuality,
    },
    utils,
};

const CHUNK_SIZE: u64 = 2 * 1024 * 1024; // 2MB
const MAX_CONSECUTIVE_CHUNK_FAILURES: usize = 5;

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct VideoTask {
    pub selected: bool,
    pub url: String,
    #[serde(skip)]
    #[specta(skip)]
    pub backup_urls: Vec<String>,
    pub video_quality: VideoQuality,
    pub codec_type: CodecType,
    pub content_length: u64,
    pub chunks: Vec<MediaChunk>,
    pub completed: bool,
    pub skipped: bool,
}

impl VideoTask {
    #[instrument(level = "error", skip_all)]
    pub async fn prepare_normal(
        &mut self,
        app: &AppHandle,
        media_url: &NormalMediaUrl,
    ) -> eyre::Result<()> {
        let mut candidates = Vec::new();

        for media in &media_url.dash.video {
            let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
            urls.push(media.base_url.clone());
            urls.extend_from_slice(&media.backup_url);
            candidates.push(MediaCandidate {
                id: media.id,
                codecid: media.codecid,
                urls: expand_with_healthy_upos_mirrors(urls),
            });
        }

        for durl in &media_url.durl {
            let mut urls = Vec::with_capacity(durl.backup_url.len() + 1);
            urls.push(durl.url.clone());
            urls.extend_from_slice(&durl.backup_url);
            candidates.push(MediaCandidate {
                id: media_url.quality,
                codecid: media_url.video_codecid,
                urls: expand_with_healthy_upos_mirrors(urls),
            });
        }

        self.prepare_candidates(app, candidates).await
    }

    #[instrument(level = "error", skip_all)]
    pub async fn prepare_bangumi(
        &mut self,
        app: &AppHandle,
        media_url: &BangumiMediaUrl,
    ) -> eyre::Result<()> {
        let mut candidates = Vec::new();

        if let Some(dash) = &media_url.dash {
            for media in &dash.video {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.base_url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: media.id,
                    codecid: media.codecid,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        for durl in &media_url.durls {
            for media in &durl.durl {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: durl.quality,
                    codecid: media_url.video_codecid,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        self.prepare_candidates(app, candidates).await
    }

    #[instrument(level = "error", skip_all)]
    pub async fn prepare_cheese(
        &mut self,
        app: &AppHandle,
        media_url: &CheeseMediaUrl,
    ) -> eyre::Result<()> {
        let mut candidates = Vec::new();

        if let Some(dash) = &media_url.dash {
            for media in &dash.video {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.base_url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: media.id,
                    codecid: media.codecid,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        for durl in &media_url.durls {
            for media in &durl.durl {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: durl.quality,
                    codecid: media_url.video_codecid,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        self.prepare_candidates(app, candidates).await
    }

    #[instrument(level = "error", skip_all)]
    async fn prepare_candidates(
        &mut self,
        app: &AppHandle,
        mut candidates: Vec<MediaCandidate>,
    ) -> eyre::Result<()> {
        candidates.retain(|c| !c.urls.is_empty());
        if candidates.is_empty() {
            return Err(eyre!("获取视频地址失败，medias为空"));
        }

        let video_quality_is_unknown = self.video_quality == VideoQuality::Unknown;
        let codec_type_is_unknown = self.codec_type == CodecType::Unknown;

        if video_quality_is_unknown != codec_type_is_unknown {
            return Err(eyre!(
                "`video_quality`和`codec_type`必须同时为`Unknown`或同时不为`Unknown`"
            ));
        }

        let prefer_exact = !video_quality_is_unknown;
        sort_candidates_by_priority(app, self, prefer_exact, &mut candidates);

        let bili_client = app.get_bili_client();
        // 按优先级逐个探测流，命中最高优先级且可用的流即停止，避免一次性并发探测数十个 URL 触发风控
        let mut selected = None;
        for candidate in candidates {
            if let Some(probed) = bili_client.probe_media_urls(candidate.urls).await {
                selected = Some((
                    candidate.id,
                    candidate.codecid,
                    probed.primary_url,
                    probed.backup_urls,
                    probed.content_length,
                ));
                break;
            }
        }

        let (id, codecid, primary_url, backup_urls, content_length) =
            selected.ok_or_eyre("获取视频地址失败，没有可用的视频流")?;

        self.video_quality = id.into();
        self.codec_type = codecid.into();
        self.url = primary_url;
        self.backup_urls = backup_urls;

        if self.content_length != content_length {
            let chunk_count = content_length.div_ceil(CHUNK_SIZE);

            #[allow(clippy::cast_possible_truncation)]
            let mut chunks = Vec::with_capacity(chunk_count as usize);
            for i in 0..chunk_count {
                let start = i * CHUNK_SIZE;
                let end = std::cmp::min(start + CHUNK_SIZE, content_length) - 1;
                chunks.push(MediaChunk {
                    start,
                    end,
                    completed: false,
                });
            }

            self.content_length = content_length;
            self.chunks = chunks;
        }

        Ok(())
    }

    pub fn mark_uncompleted(&mut self) {
        self.completed = false;
        self.chunks.iter_mut().for_each(|chunk| {
            chunk.completed = false;
        });
        self.skipped = false;
    }

    pub fn is_completed(&self) -> bool {
        !self.selected || self.completed
    }

    #[allow(clippy::too_many_lines)]
    #[instrument(level = "error", skip_all)]
    pub async fn process(
        &self,
        download_task: &Arc<DownloadTask>,
        progress: &DownloadProgress,
    ) -> eyre::Result<()> {
        let (episode_dir, filename) = (&progress.episode_dir, &progress.filename);
        let mut video_task = download_task.progress.read().video_task.clone();

        let mp4_path = episode_dir.join(format!("{filename}.mp4"));
        let file_exist_action = download_task.app.get_config().read().file_exist_action;
        if file_exist_action == FileExistAction::Skip && mp4_path.exists() {
            tracing::debug!("视频文件已存在，跳过下载");
            download_task.update_progress(|p| {
                p.video_task.skipped = true;
                p.video_task.completed = true;
            });
            return Ok(());
        }

        let temp_file_path = episode_dir.join(format!(
            "{filename}.mp4.com.lanyeeee.bilibili-video-downloader"
        ));

        let should_reuse_temp_file = temp_file_path
            .metadata()
            .map(|m| m.len() == video_task.content_length)
            .unwrap_or(false);

        let file = if should_reuse_temp_file {
            // 如果临时文件可以重用，则直接打开它
            OpenOptions::new()
                .read(true)
                .write(true)
                .open(&temp_file_path)?
        } else {
            // 如果临时文件不能重用，则创建个新的并重置分片完成状态
            let file = File::create(&temp_file_path)?;
            file.allocate(video_task.content_length)?;
            if video_task.chunks.iter().any(|c| c.completed) {
                video_task
                    .chunks
                    .iter_mut()
                    .for_each(|c| c.completed = false);
                download_task.update_progress(|p| {
                    p.video_task
                        .chunks
                        .iter_mut()
                        .for_each(|c| c.completed = false);
                });
            }
            file
        };
        let file = Arc::new(Mutex::new(file));

        let mut raw_urls = Vec::with_capacity(video_task.backup_urls.len() + 1);
        raw_urls.push(video_task.url.clone());
        raw_urls.extend(video_task.backup_urls.iter().cloned());
        let candidate_urls = expand_with_healthy_upos_mirrors(raw_urls);
        let preferred_url_index = Arc::new(AtomicUsize::new(0));

        let chunk_count = video_task.chunks.len();
        let mut pending_chunks = video_task
            .chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| !chunk.completed)
            .map(|(chunk_index, chunk)| (chunk_index, chunk.start, chunk.end));

        let mut join_set = JoinSet::new();
        let download_manager = download_task.app.get_download_manager();
        let stream_guard = download_manager.enter_video_stream();
        let mut consecutive_failures = 0usize;
        loop {
            let window = download_manager.fair_chunk_limit(false);
            while join_set.len() < window {
                let Some((chunk_index, start, end)) = pending_chunks.next() else {
                    break;
                };

                let download_chunk_task = DownloadChunkTask {
                    download_task: download_task.clone(),
                    start,
                    end,
                    urls: candidate_urls.clone(),
                    preferred_url_index: Arc::clone(&preferred_url_index),
                    file: file.clone(),
                    chunk_index,
                };

                let chunk_order = chunk_index + 1;
                let chunk_task = async move {
                    download_chunk_task.process().await.wrap_err(format!(
                        "分片`{chunk_order}/{chunk_count}`下载失败({start}-{end})"
                    ))
                };
                join_set.spawn(chunk_task.in_current_span());
            }

            let Some(join_result) = join_set.join_next().await else {
                break;
            };
            let Ok(download_video_result) = join_result else {
                continue;
            };

            match download_video_result {
                Ok(DownloadChunkResult::Downloaded(i)) => {
                    consecutive_failures = 0;
                    download_task
                        .update_chunk_progress(|p| p.video_task.chunks[i].completed = true);
                }
                Ok(DownloadChunkResult::Interrupted) => {
                    join_set.abort_all();
                    break;
                }
                Err(err) => {
                    let err_title = "视频的一个分片下载失败";
                    let message = err.to_message();
                    tracing::error!(err_title, message);
                    consecutive_failures += 1;
                    if consecutive_failures >= MAX_CONSECUTIVE_CHUNK_FAILURES {
                        tracing::error!(
                            err_title = "连续多个视频分片下载失败，提前中止当前流",
                            consecutive_failures
                        );
                        join_set.abort_all();
                        break;
                    }
                }
            }
        }

        while join_set.join_next().await.is_some() {}
        drop(stream_guard);

        download_task.flush_progress();

        // 确保写入已刷新并释放文件句柄后再做完整性校验与重命名
        {
            file.lock().flush()?;
        }
        drop(file);

        // 检查视频是否已下载完成
        let download_completed = download_task
            .progress
            .read()
            .video_task
            .chunks
            .iter()
            .all(|chunk| chunk.completed);
        if !download_completed {
            return Err(eyre!(
                "视频文件`{}`有分片未下载完成，[继续]可以跳过已下载分片断点续传",
                temp_file_path.display()
            ));
        }

        let is_video_file_complete = utils::is_mp4_complete(&temp_file_path).wrap_err(format!(
            "检查视频文件`{}`是否完整失败",
            temp_file_path.display()
        ))?;

        if !is_video_file_complete {
            download_task.update_progress(|p| p.video_task.mark_uncompleted());
            return Err(eyre!(
                "视频文件`{}`不完整，[继续]会重新下载所有分片",
                temp_file_path.display()
            ));
        }

        // 重命名临时文件
        if mp4_path.exists() {
            std::fs::remove_file(&mp4_path)
                .wrap_err(format!("删除已存在的视频文件`{}`失败", mp4_path.display()))?;
        }
        std::fs::rename(&temp_file_path, &mp4_path).wrap_err(format!(
            "将临时文件`{}`重命名为`{}`失败",
            temp_file_path.display(),
            mp4_path.display()
        ))?;

        download_task.update_progress(|p| p.video_task.completed = true);

        Ok(())
    }
}

#[derive(Clone)]
struct MediaCandidate {
    pub id: i64,
    pub codecid: i64,
    pub urls: Vec<String>,
}

fn sort_candidates_by_priority(
    app: &AppHandle,
    video_task: &VideoTask,
    prefer_exact: bool,
    candidates: &mut [MediaCandidate],
) {
    let (video_quality_priority, codec_type_priority) = {
        let config = app.get_config().inner().read();
        (
            config.video_quality_priority.clone(),
            config.codec_type_priority.clone(),
        )
    };

    // 构建索引表，索引越小优先级越高
    let video_priority_map: HashMap<&VideoQuality, usize> = video_quality_priority
        .iter()
        .enumerate()
        .map(|(index, quality)| (quality, index))
        .collect();
    let codec_priority_map: HashMap<&CodecType, usize> = codec_type_priority
        .iter()
        .enumerate()
        .map(|(index, codec_type)| (codec_type, index))
        .collect();

    candidates.sort_by_key(|media| {
        let quality: VideoQuality = media.id.into();
        let codec_type: CodecType = media.codecid.into();
        let exact_rank = u8::from(
            !(prefer_exact
                && quality == video_task.video_quality
                && codec_type == video_task.codec_type),
        );
        let quality_index = video_priority_map
            .get(&quality)
            .copied()
            .unwrap_or(usize::MAX);
        let codec_index = codec_priority_map
            .get(&codec_type)
            .copied()
            .unwrap_or(usize::MAX);
        (exact_rank, quality_index, codec_index)
    });
}
