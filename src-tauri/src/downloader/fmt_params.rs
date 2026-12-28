use std::{collections::HashMap, path::PathBuf};

use eyre::{OptionExt, WrapErr};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tracing::instrument;

use crate::{
    config::Config,
    types::{audio_quality::AudioQuality, codec_type::CodecType, video_quality::VideoQuality},
    utils::filename_filter,
};

use super::episode_type::EpisodeType;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FmtParams {
    pub task_id: String,
    pub episode_type: EpisodeType,
    pub aid: i64,
    pub bvid: Option<String>,
    pub cid: i64,
    pub ep_id: Option<i64>,
    pub duration: u64,
    pub pub_ts: i64,
    pub collection_title: String,
    pub episode_title: String,
    pub episode_order: i64,
    pub part_title: Option<String>,
    pub part_order: Option<i64>,
    pub up_name: Option<String>,
    pub up_uid: Option<i64>,
    pub create_ts: u64,
    pub video_quality: VideoQuality,
    pub codec_type: CodecType,
    pub audio_quality: AudioQuality,
}

impl FmtParams {
    #[instrument(level = "error", skip_all)]
    pub fn get_episode_dir_and_filename(&self, config: &Config) -> eyre::Result<(PathBuf, String)> {
        use strfmt::strfmt;

        let mut json_value =
            serde_json::to_value(self).wrap_err("将FmtParams转为serde_json::Value失败")?;

        let json_map = json_value
            .as_object_mut()
            .ok_or_eyre("FmtParams不是JSON对象")?;
        // 格式化时间字段
        format_time_fields(json_map, &config.time_fmt);

        let vars: HashMap<String, String> = json_map
            .into_iter()
            .map(|(k, v)| {
                let key = k.clone();
                let value = match v {
                    Value::String(s) => s.clone(),

                    Value::Null => String::new(),
                    _ => v.to_string(),
                };
                (key, value)
            })
            .collect();

        let dir_fmt = if self.part_title.is_some() {
            &config.dir_fmt_for_part
        } else {
            &config.dir_fmt
        };

        let mut dir_fmt_parts: Vec<&str> = dir_fmt.split('/').collect();
        let filename_fmt = dir_fmt_parts.pop().ok_or_eyre("没有找到文件名部分")?;
        let mut episode_dir = config.download_dir.clone();
        for fmt in dir_fmt_parts {
            let dir_name = strfmt(fmt, &vars).wrap_err("格式化目录名失败")?;
            let dir_name = filename_filter(&dir_name);
            if !dir_name.is_empty() {
                episode_dir = episode_dir.join(dir_name);
            }
        }

        let raw_filename = strfmt(filename_fmt, &vars).wrap_err("格式化文件名失败")?;
        let filtered_filename = filename_filter(&raw_filename);
        let filename = if filtered_filename.is_empty() {
            format!("{}_{}", self.aid, self.cid)
        } else {
            filtered_filename
        };

        Ok((episode_dir, filename))
    }
}

#[allow(clippy::cast_possible_wrap)]
fn format_time_fields(json_map: &mut Map<String, Value>, time_fmt: &str) {
    if let Some(ts) = json_map.get("pub_ts").and_then(Value::as_i64)
        && let Some(ts_string) = ts_to_string(ts, time_fmt)
    {
        json_map.insert("pub_ts".to_string(), Value::String(ts_string));
    }

    if let Some(ts) = json_map.get("create_ts").and_then(Value::as_u64)
        && let Some(ts_string) = ts_to_string(ts as i64, time_fmt)
    {
        json_map.insert("create_ts".to_string(), Value::String(ts_string));
    }
}

pub fn ts_to_string(ts: i64, time_fmt: &str) -> Option<String> {
    let ts_string = chrono::DateTime::from_timestamp(ts, 0)?
        .with_timezone(&chrono::Local)
        .format(time_fmt)
        .to_string();
    Some(ts_string)
}
