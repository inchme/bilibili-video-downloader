use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    io::Write,
    sync::{Arc, atomic::AtomicUsize},
};

use eyre::{WrapErr, eyre};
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
        audio_quality::AudioQuality, bangumi_media_url::BangumiMediaUrl,
        cheese_media_url::CheeseMediaUrl, normal_media_url::NormalMediaUrl,
    },
    utils,
};

const CHUNK_SIZE: u64 = 4 * 1024 * 1024; // 4MB
const MAX_CONSECUTIVE_CHUNK_FAILURES: usize = 5;

#[derive(Default, Debug, Clone, PartialEq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct AudioTask {
    pub selected: bool,
    pub url: String,
    #[serde(skip)]
    #[specta(skip)]
    pub backup_urls: Vec<String>,
    pub audio_quality: AudioQuality,
    pub content_length: u64,
    pub chunks: Vec<MediaChunk>,
    pub completed: bool,
    pub skipped: bool,
}

impl AudioTask {
    pub async fn prepare_normal(
        &mut self,
        app: &AppHandle,
        media_url: &NormalMediaUrl,
    ) -> eyre::Result<()> {
        let mut candidates = Vec::new();

        if let Some(medias) = &media_url.dash.audio {
            for media in medias {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.base_url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: media.id,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        if let Some(medias) = &media_url.dash.dolby.audio {
            for media in medias {
                let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
                urls.push(media.base_url.clone());
                urls.extend_from_slice(&media.backup_url);
                candidates.push(MediaCandidate {
                    id: media.id,
                    urls: expand_with_healthy_upos_mirrors(urls),
                });
            }
        }

        let flac = media_url.dash.flac.as_ref();
        if let Some(media) = flac.and_then(|flac| flac.audio.as_ref()) {
            let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
            urls.push(media.base_url.clone());
            urls.extend_from_slice(&media.backup_url);
            candidates.push(MediaCandidate {
                id: media.id,
                urls: expand_with_healthy_upos_mirrors(urls),
            });
        }

        self.prepare_candidates(app, candidates).await
    }

    pub async fn prepare_bangumi(
        &mut self,
        app: &AppHandle,
        media_url: &BangumiMediaUrl,
    ) -> eyre::Result<()> {
        let Some(dash) = &media_url.dash else {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        };

        let Some(medias) = &dash.audio else {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        };

        if medias.is_empty() {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        }

        let mut candidates = Vec::new();
        for media in medias {
            let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
            urls.push(media.base_url.clone());
            urls.extend_from_slice(&media.backup_url);
            candidates.push(MediaCandidate {
                id: media.id,
                urls: expand_with_healthy_upos_mirrors(urls),
            });
        }

        self.prepare_candidates(app, candidates).await
    }

    pub async fn prepare_cheese(
        &mut self,
        app: &AppHandle,
        media_url: &CheeseMediaUrl,
    ) -> eyre::Result<()> {
        let Some(dash) = &media_url.dash else {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        };

        let Some(medias) = &dash.audio else {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        };

        if medias.is_empty() {
            // 如果没有音频，则直接返回
            self.completed = true;
            return Ok(());
        }

        let mut candidates = Vec::new();
        for media in medias {
            let mut urls = Vec::with_capacity(media.backup_url.len() + 1);
            urls.push(media.base_url.clone());
            urls.extend_from_slice(&media.backup_url);
            candidates.push(MediaCandidate {
                id: media.id,
                urls: expand_with_healthy_upos_mirrors(urls),
            });
        }

        self.prepare_candidates(app, candidates).await
    }

    async fn prepare_candidates(
        &mut self,
        app: &AppHandle,
        mut candidates: Vec<MediaCandidate>,
    ) -> eyre::Result<()> {
        candidates.retain(|c| !c.urls.is_empty());
        if candidates.is_empty() {
            self.completed = true;
            return Ok(());
        }

        let prefer_exact = self.audio_quality != AudioQuality::Unknown;
        sort_candidates_by_priority(app, self, prefer_exact, &mut candidates);

        let bili_client = app.get_bili_client();
        let mut selected = None;
        for candidate in candidates {
            if let Some(probed) = bili_client.probe_media_urls(candidate.urls).await {
                selected = Some((
                    candidate.id,
                    probed.primary_url,
                    probed.backup_urls,
                    probed.content_length,
                ));
                break;
            }
        }

        let Some((id, primary_url, backup_urls, content_length)) = selected else {
            return Err(eyre!("获取音频地址失败，没有可用的音频流"));
        };

        self.audio_quality = id.into();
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
        let mut audio_task = download_task.progress.read().audio_task.clone();

        let m4a_path = episode_dir.join(format!("{filename}.m4a"));
        let file_exist_action = download_task.app.get_config().read().file_exist_action;
        if file_exist_action == FileExistAction::Skip && m4a_path.exists() {
            tracing::debug!("音频文件已存在，跳过下载");
            download_task.update_progress(|p| {
                p.audio_task.skipped = true;
                p.audio_task.completed = true;
            });
            return Ok(());
        }

        let temp_file_path = episode_dir.join(format!(
            "{filename}.m4a.com.lanyeeee.bilibili-video-downloader"
        ));

        let should_reuse_temp_file = temp_file_path
            .metadata()
            .map(|m| m.len() == audio_task.content_length)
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
            file.allocate(audio_task.content_length)?;
            if audio_task.chunks.iter().any(|c| c.completed) {
                audio_task
                    .chunks
                    .iter_mut()
                    .for_each(|c| c.completed = false);
                download_task.update_progress(|p| {
                    p.audio_task
                        .chunks
                        .iter_mut()
                        .for_each(|c| c.completed = false);
                });
            }
            file
        };
        let file = Arc::new(Mutex::new(file));

        let mut raw_urls = Vec::with_capacity(audio_task.backup_urls.len() + 1);
        raw_urls.push(audio_task.url.clone());
        raw_urls.extend(audio_task.backup_urls.iter().cloned());
        let candidate_urls = expand_with_healthy_upos_mirrors(raw_urls);
        let preferred_url_index = Arc::new(AtomicUsize::new(0));

        let chunk_count = audio_task.chunks.len();
        let mut pending_chunks = audio_task
            .chunks
            .iter()
            .enumerate()
            .filter(|(_, chunk)| !chunk.completed)
            .map(|(chunk_index, chunk)| (chunk_index, chunk.start, chunk.end));

        let mut join_set = JoinSet::new();
        let download_manager = download_task.app.get_download_manager();
        let mut consecutive_failures = 0usize;
        loop {
            let window = download_manager.fair_chunk_limit(true);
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
            let Ok(download_audio_result) = join_result else {
                continue;
            };

            match download_audio_result {
                Ok(DownloadChunkResult::Downloaded(i)) => {
                    consecutive_failures = 0;
                    download_task
                        .update_chunk_progress(|p| p.audio_task.chunks[i].completed = true);
                }
                Ok(DownloadChunkResult::Interrupted) => {
                    join_set.abort_all();
                    break;
                }
                Err(err) => {
                    let err_title = "音频的一个分片下载失败";
                    let message = err.to_message();
                    tracing::error!(err_title, message);
                    consecutive_failures += 1;
                    if consecutive_failures >= MAX_CONSECUTIVE_CHUNK_FAILURES {
                        tracing::error!(
                            err_title = "连续多个音频分片下载失败，提前中止当前流",
                            consecutive_failures
                        );
                        join_set.abort_all();
                        break;
                    }
                }
            }
        }

        while join_set.join_next().await.is_some() {}

        download_task.flush_progress();

        // 确保写入已刷新并释放文件句柄后再做完整性校验与重命名
        {
            file.lock().flush()?;
        }
        drop(file);

        let download_completed = download_task
            .progress
            .read()
            .audio_task
            .chunks
            .iter()
            .all(|chunk| chunk.completed);
        if !download_completed {
            return Err(eyre!(
                "音频文件`{}`有分片未下载完成，[继续]可以跳过已下载分片断点续传",
                temp_file_path.display()
            ));
        }

        let is_audio_file_complete = utils::is_mp4_complete(&temp_file_path).wrap_err(format!(
            "检查音频文件`{}`是否完整失败",
            temp_file_path.display()
        ))?;

        if !is_audio_file_complete {
            download_task.update_progress(|p| p.audio_task.mark_uncompleted());
            return Err(eyre!(
                "音频文件`{}`不完整，[继续]会重新下载所有分片",
                temp_file_path.display()
            ));
        }

        // 重命名临时文件
        if m4a_path.exists() {
            std::fs::remove_file(&m4a_path)
                .wrap_err(format!("删除已存在的音频文件`{}`失败", m4a_path.display()))?;
        }
        std::fs::rename(&temp_file_path, &m4a_path).wrap_err(format!(
            "将临时文件`{}`重命名为`{}`失败",
            temp_file_path.display(),
            m4a_path.display()
        ))?;

        download_task.update_progress(|p| p.audio_task.completed = true);

        Ok(())
    }
}

#[derive(Debug, Clone)]
struct MediaCandidate {
    pub id: i64,
    pub urls: Vec<String>,
}

fn sort_candidates_by_priority(
    app: &AppHandle,
    audio_task: &AudioTask,
    prefer_exact: bool,
    candidates: &mut [MediaCandidate],
) {
    let quality_priority = app.get_config().read().audio_quality_priority.clone();

    let priority_map: HashMap<&AudioQuality, usize> = quality_priority
        .iter()
        .enumerate()
        .map(|(index, quality)| (quality, index))
        .collect();

    candidates.sort_by_key(|media| {
        let quality: AudioQuality = media.id.into();
        let exact_rank = u8::from(!(prefer_exact && quality == audio_task.audio_quality));
        let quality_index = priority_map.get(&quality).copied().unwrap_or(usize::MAX);
        (exact_rank, quality_index)
    });
}
